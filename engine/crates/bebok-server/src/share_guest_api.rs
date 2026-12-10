//! Guest collaboration endpoints (session sharing cz. 2), merged into the
//! guest router of [`crate::share_server`]:
//!
//! - `GET /s/api/presence` — host, guests, who runs the turn, the locks
//! - `GET /s/api/locks`, `POST /s/api/locks` `{path, reason?}`,
//!   `DELETE /s/api/locks?path=` — file locks (`guest_can_lock`)
//! - `GET /s/api/chat?after=`, `POST /s/api/chat` `{text, to_model?}`
//! - `GET /s/api/questions` — conflicts addressed to this guest;
//!   `POST /s/api/question/{rid}/answer` `{answers}`
//! - `GET /s/api/changes`, `GET /s/api/changes/diff?path=` (`expose_changes`)
//! - `GET /s/api/files?path=`, `GET /s/api/file?path=` (`expose_files`)
//!
//! Every handler checks the master switch first
//! (`share.guest_policy.enabled`): when it is off, each route answers 404,
//! exactly like a route that does not exist. Paths a guest names are checked
//! against `collab::is_forbidden_path`; everything returned is scrubbed with
//! `scrub_secrets_strict`.

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use bebok_core::agent::{AnswerError, Audience, answer_question_as, pending_conflicts};
use bebok_core::change_tracking::Tracker;
use bebok_core::config::ShareConfig;
use bebok_core::share::collab;
use bebok_core::util::scrub_secrets_strict;

use crate::error::ApiError;
use crate::share_server::{GuestCtx, guest_ctx, guest_party};
use crate::state::AppState;

/// Largest file a guest may read through `GET /s/api/file`.
pub const MAX_GUEST_FILE_BYTES: u64 = 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/s/api/presence", get(presence))
        .route(
            "/s/api/locks",
            get(list_locks).post(take_lock).delete(drop_lock),
        )
        .route("/s/api/chat", get(chat_list).post(chat_post))
        .route("/s/api/questions", get(questions))
        .route("/s/api/question/{rid}/answer", post(answer))
        .route("/s/api/changes", get(changes))
        .route("/s/api/changes/diff", get(change_diff))
        .route("/s/api/files", get(files))
        .route("/s/api/file", get(file))
}

// ---- shared helpers (also used by the host routes) -----------------------

/// 404 that looks like a missing route (collaboration off / view not exposed).
pub(crate) fn off() -> Response {
    ApiError::not_found("not found").into_response()
}

/// Map a collaboration tool answer to HTTP: `ok: true` -> 200, a lock held by
/// someone else -> 409, anything else -> 400. The body is the answer itself.
pub(crate) fn tool_answer(value: Value) -> Response {
    let status = if value["ok"] == true {
        StatusCode::OK
    } else if value["locked"] == true {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, Json(value)).into_response()
}

/// The guest plus the live `share` config, or 404 with collaboration off.
async fn collab_ctx(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(GuestCtx, ShareConfig), Response> {
    let ctx = guest_ctx(state, headers).await?;
    let cfg = ctx.session.share_config();
    if !collab::enabled(&cfg) {
        return Err(off());
    }
    Ok((ctx, cfg))
}

fn require_collaborator(ctx: &GuestCtx) -> Result<(), Response> {
    if ctx.guest.role == bebok_core::share::Role::Collaborator {
        Ok(())
    } else {
        Err(ApiError::forbidden("viewers cannot change shared state").into_response())
    }
}

/// A guest-supplied relative path, normalised; protected paths -> 403.
fn guest_path(raw: &str) -> Result<String, Response> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "." {
        return Ok(String::new());
    }
    let rel = bebok_core::change_tracking::normalize_rel(raw)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    if collab::is_forbidden_path(&rel) {
        return Err(ApiError::forbidden(format!("path {rel} is not shared")).into_response());
    }
    Ok(rel)
}

#[derive(Debug, Default, Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct AfterQuery {
    #[serde(default)]
    pub after: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct LockBody {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub reason: String,
    /// Host only: drop someone else's lock.
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ChatBody {
    #[serde(default)]
    pub text: String,
    /// Defaults to `guest_policy.chat.to_model_default`.
    #[serde(default)]
    pub to_model: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct AnswerBody {
    pub answers: Value,
}

// ---- presence / locks -----------------------------------------------------

/// `GET /s/api/presence`.
pub async fn presence(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match collab_ctx(&state, &headers).await {
        Ok((ctx, _)) => Json(collab::presence(&ctx.session)).into_response(),
        Err(r) => r,
    }
}

/// `GET /s/api/locks` -> `{ locks }` (the whole project's locks).
pub async fn list_locks(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match collab_ctx(&state, &headers).await {
        Ok((ctx, _)) => Json(json!({
            "locks": bebok_core::share::locks::for_directory(ctx.session.directory()).list(),
        }))
        .into_response(),
        Err(r) => r,
    }
}

/// `POST /s/api/locks` `{path, reason?}`.
pub async fn take_lock(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LockBody>,
) -> Response {
    let (ctx, _) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = require_collaborator(&ctx) {
        return r;
    }
    tool_answer(collab::file_lock(
        &state.store.bus(),
        &ctx.session,
        &guest_party(&ctx.guest),
        &json!({ "path": body.path, "reason": body.reason }),
    ))
}

/// `DELETE /s/api/locks?path=` — a guest drops its own lock.
pub async fn drop_lock(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
) -> Response {
    let (ctx, _) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = require_collaborator(&ctx) {
        return r;
    }
    tool_answer(collab::file_unlock(
        &state.store.bus(),
        &ctx.session,
        &guest_party(&ctx.guest),
        &json!({ "path": q.path }),
        false,
    ))
}

// ---- chat -------------------------------------------------------------------

/// `GET /s/api/chat?after=` -> `{ messages }`.
pub async fn chat_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AfterQuery>,
) -> Response {
    let (ctx, cfg) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !cfg.guest_policy.chat.enabled {
        return off();
    }
    let messages = bebok_core::share::chat::list(&ctx.invite.session_id, q.after.as_deref());
    Json(json!({ "messages": messages })).into_response()
}

/// `POST /s/api/chat` `{text, to_model?}`. Viewers may talk too.
pub async fn chat_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ChatBody>,
) -> Response {
    let (ctx, cfg) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !cfg.guest_policy.chat.enabled {
        return off();
    }
    let to_model = body
        .to_model
        .unwrap_or(cfg.guest_policy.chat.to_model_default);
    tool_answer(collab::post_chat(
        &state.store.bus(),
        &ctx.session,
        &guest_party(&ctx.guest),
        &body.text,
        to_model,
        false,
    ))
}

// ---- conflicts ------------------------------------------------------------------

/// `GET /s/api/questions` -> `{ questions }`: open conflicts this guest may answer.
pub async fn questions(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (ctx, _) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let who = Audience::Guest(Some(ctx.guest.id.clone()));
    let questions: Vec<Value> = pending_conflicts(&ctx.invite.session_id, &who)
        .into_iter()
        .map(|q| scrub_value(&q))
        .collect();
    Json(json!({ "questions": questions })).into_response()
}

/// `POST /s/api/question/{rid}/answer` `{answers}`.
pub async fn answer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(rid): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Response {
    let (ctx, _) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let who = Audience::Guest(Some(ctx.guest.id.clone()));
    match answer_question_as(&ctx.invite.session_id, &rid, &body.answers, &who) {
        Ok(()) => Json(json!({ "requestID": rid, "delivered": true })).into_response(),
        Err(AnswerError::NotFound) => {
            ApiError::not_found(format!("no pending question {rid}")).into_response()
        }
        Err(AnswerError::Invalid(m)) => ApiError::bad_request(m).into_response(),
    }
}

/// Scrub every string inside a JSON value (question previews carry file text).
fn scrub_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(scrub_secrets_strict(s)),
        Value::Array(items) => Value::Array(items.iter().map(scrub_value).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), scrub_value(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

// ---- changes / files ------------------------------------------------------------

fn tracker(ctx: &GuestCtx) -> Tracker {
    Tracker::new(ctx.session.directory(), ctx.session.disk_dir())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Response> + Send + 'static,
) -> Result<T, Response> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")).into_response())?
}

/// `GET /s/api/changes` -> `{ changes }` (the shared session's own tracker).
pub async fn changes(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (ctx, cfg) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !cfg.guest_policy.expose_changes {
        return off();
    }
    let tracker = tracker(&ctx);
    let sid = ctx.invite.session_id.clone();
    let result = blocking(move || {
        Ok(tracker
            .list()
            .into_iter()
            .filter(|c| !collab::is_forbidden_path(&c.path))
            .map(|c| c.tagged(&sid, "main", false))
            .collect::<Vec<_>>())
    })
    .await;
    match result {
        Ok(changes) => Json(json!({ "changes": changes })).into_response(),
        Err(r) => r,
    }
}

/// `GET /s/api/changes/diff?path=`.
pub async fn change_diff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
) -> Response {
    let (ctx, cfg) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !cfg.guest_policy.expose_changes {
        return off();
    }
    let rel = match guest_path(&q.path) {
        Ok(r) if !r.is_empty() => r,
        Ok(_) => return ApiError::bad_request("missing path").into_response(),
        Err(r) => return r,
    };
    let tracker = tracker(&ctx);
    let result = blocking(move || {
        tracker
            .diff(&rel)
            .map_err(|e| ApiError::bad_request(e).into_response())
    })
    .await;
    match result {
        Ok(mut diff) => {
            diff.diff = scrub_secrets_strict(&diff.diff);
            Json(diff).into_response()
        }
        Err(r) => r,
    }
}

/// `GET /s/api/files?path=` -> `{ path, entries }` (gitignore-aware, protected
/// entries hidden).
pub async fn files(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
) -> Response {
    let (ctx, cfg) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !cfg.guest_policy.expose_files {
        return off();
    }
    let rel = match guest_path(&q.path) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let root = std::path::PathBuf::from(ctx.session.directory());
    let listed = rel.clone();
    let result = blocking(move || {
        Ok(bebok_tools::explorer::list_children(&root, &listed)
            .into_iter()
            .filter(|e| !collab::is_forbidden_path(&e.path))
            .collect::<Vec<_>>())
    })
    .await;
    match result {
        Ok(entries) => Json(json!({ "path": rel, "entries": entries })).into_response(),
        Err(r) => r,
    }
}

/// `GET /s/api/file?path=` -> `{ path, content }` (UTF-8, at most
/// [`MAX_GUEST_FILE_BYTES`], scrubbed).
pub async fn file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
) -> Response {
    let (ctx, cfg) = match collab_ctx(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !cfg.guest_policy.expose_files {
        return off();
    }
    let rel = match guest_path(&q.path) {
        Ok(r) if !r.is_empty() => r,
        Ok(_) => return ApiError::bad_request("missing path").into_response(),
        Err(r) => return r,
    };
    let root = std::path::PathBuf::from(ctx.session.directory());
    let shown = rel.clone();
    let result = blocking(move || {
        let path = bebok_tools::resolve_in_root(&root, &rel)
            .map_err(|e| ApiError::forbidden(e).into_response())?;
        let meta = std::fs::metadata(&path)
            .map_err(|_| ApiError::not_found("file not found").into_response())?;
        if !meta.is_file() {
            return Err(ApiError::bad_request("not a file").into_response());
        }
        if meta.len() > MAX_GUEST_FILE_BYTES {
            return Err(ApiError::bad_request("file is too large to share").into_response());
        }
        let bytes =
            std::fs::read(&path).map_err(|e| ApiError::internal(e.to_string()).into_response())?;
        String::from_utf8(bytes)
            .map_err(|_| ApiError::bad_request("not a text file").into_response())
    })
    .await;
    match result {
        Ok(text) => Json(json!({
            "path": shown,
            "content": scrub_secrets_strict(&text),
        }))
        .into_response(),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;
    use bebok_core::share::{Role, ShareManager};

    struct Fixture {
        base: std::path::PathBuf,
        dir: String,
        session_id: String,
        guest: Router,
        host: Router,
        token: String,
        viewer_token: String,
        invites: Vec<String>,
        store: Arc<bebok_core::InstanceStore>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            for id in &self.invites {
                ShareManager::global().registry.revoke_invite(id);
            }
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    async fn fixture() -> Fixture {
        let base = std::env::temp_dir().join(format!("bebok-collab-api-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join(".env"), "API_KEY=abc\n").unwrap();
        let store = bebok_core::InstanceStore::with_data_dir(base.join("data"));
        let state = AppState {
            store: store.clone(),
            #[cfg(not(target_os = "android"))]
            ptys: Arc::new(bebok_pty::PtyManager::new()),
            debug: Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
            llm_trace: Arc::new(bebok_core::LlmTrace::new(2)),
            remote_extensions: Arc::new(tokio::sync::Mutex::new(Default::default())),
            command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: Arc::new(bebok_core::BatchStore::new()),
        };
        let dir = root.to_string_lossy().into_owned();
        let session = store.create_session(&dir, "code", None).await.unwrap();
        let session_id = session.id().to_string();
        let registry = &ShareManager::global().registry;
        let mut invites = Vec::new();
        let mut join = |role: Role, nick: &str| {
            let invite = registry.create_invite(
                &session_id,
                session.directory(),
                role,
                chrono::Utc::now() + chrono::Duration::hours(1),
                2,
                false,
            );
            invites.push(invite.id.clone());
            registry.add_guest(&invite.token, nick).unwrap().token
        };
        let token = join(Role::Collaborator, "Ala");
        let viewer_token = join(Role::Viewer, "Ola");
        Fixture {
            base,
            dir,
            session_id,
            guest: crate::share_server::build_share_router(state.clone()),
            host: crate::routes::build_api_router().with_state(state),
            token,
            viewer_token,
            invites,
            store,
        }
    }

    impl Fixture {
        async fn switch(&self, on: bool) {
            bebok_core::config::store::write_delta_at(
                &self.store.config_db_path(),
                bebok_core::config::GLOBAL_SCOPE,
                &json!({ "share": { "enabled": true, "guest_policy": {
                    "enabled": on, "expose_files": true, "expose_changes": true,
                    "chat": { "enabled": true }
                } } }),
            )
            .unwrap();
            self.store.reload_instance(&self.dir).await.unwrap();
        }

        async fn call(
            &self,
            host: bool,
            token: &str,
            method: &str,
            uri: &str,
            body: Option<Value>,
        ) -> (StatusCode, Value) {
            let mut req = Request::builder().method(method).uri(uri);
            if !token.is_empty() {
                req = req.header("authorization", format!("Bearer {token}"));
            }
            let req = match body {
                Some(b) => req
                    .header("content-type", "application/json")
                    .body(Body::from(b.to_string())),
                None => req.body(Body::empty()),
            }
            .unwrap();
            let app = if host { &self.host } else { &self.guest };
            let res = app.clone().oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        }

        async fn guest(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
            self.call(false, &self.token.clone(), method, uri, body)
                .await
        }

        async fn host(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
            self.call(true, crate::auth::token(), method, uri, body)
                .await
        }
    }

    const GUEST_ROUTES: &[(&str, &str)] = &[
        ("GET", "/s/api/presence"),
        ("GET", "/s/api/locks"),
        ("GET", "/s/api/chat"),
        ("GET", "/s/api/questions"),
        ("GET", "/s/api/changes"),
        ("GET", "/s/api/changes/diff?path=src/main.rs"),
        ("GET", "/s/api/files?path=."),
        ("GET", "/s/api/file?path=src/main.rs"),
    ];

    /// The guest-side engine proxies `/share/remote/{id}/collab/*` to a real
    /// host listener, passing its status through.
    #[tokio::test]
    async fn remote_collab_proxy_reaches_the_host() {
        let f = fixture().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = f.guest.clone();
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        let id = crate::routes::share_remote::insert_for_test(
            &format!("http://{addr}"),
            &f.token,
            &f.session_id,
        );
        let uri = format!("/share/remote/{id}/collab/locks");
        let (status, _) = f.host("GET", &uri, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "collaboration off on the host"
        );

        f.switch(true).await;
        let (status, body) = f
            .host("POST", &uri, Some(json!({ "path": "src/main.rs" })))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = f.host("GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["locks"].as_array().unwrap().len(), 1, "{body}");
        let (status, _) = f
            .host(
                "GET",
                &format!("/share/remote/{id}/collab/files?path=src"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        // Not a collaboration path: refused locally.
        let (status, _) = f
            .host(
                "POST",
                &format!("/share/remote/{id}/collab/mcp"),
                Some(json!({})),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // `collab` refreshes on GET /share/remote/{id}.
        let (_, one) = f.host("GET", &format!("/share/remote/{id}"), None).await;
        assert_eq!(one["collab"], true, "{one}");
        let _ = f.host("DELETE", &format!("/share/remote/{id}"), None).await;
    }

    #[tokio::test]
    async fn every_route_is_404_while_the_switch_is_off() {
        let f = fixture().await;
        for (method, uri) in GUEST_ROUTES {
            let (status, _) = f.guest(method, uri, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        }
        let sid = f.session_id.clone();
        for uri in [
            format!("/session/{sid}/locks"),
            format!("/session/{sid}/share/chat"),
            format!("/session/{sid}/share/presence"),
            format!("/session/{sid}/share/conflicts"),
        ] {
            let (status, _) = f.host("GET", &uri, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        // Still authenticated: no token is 401, not a leak of the 404.
        let (status, _) = f.call(false, "", "GET", "/s/api/presence", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn guest_and_host_collaborate_when_switched_on() {
        let f = fixture().await;
        f.switch(true).await;
        for (method, uri) in GUEST_ROUTES {
            let (status, body) = f.guest(method, uri, None).await;
            // An untracked file has no diff: 400, but the route exists.
            let want = if uri.contains("/diff") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            };
            assert_eq!(status, want, "{method} {uri}: {body}");
        }
        let sid = f.session_id.clone();

        // Presence lists both guests.
        let (_, p) = f.guest("GET", "/s/api/presence", None).await;
        assert_eq!(p["guests"].as_array().unwrap().len(), 2, "{p}");

        // Guest lock -> host sees it, host's own lock attempt conflicts.
        let (status, body) = f
            .guest(
                "POST",
                "/s/api/locks",
                Some(json!({ "path": "src/main.rs" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, locks) = f.host("GET", &format!("/session/{sid}/locks"), None).await;
        assert_eq!(locks["locks"].as_array().unwrap().len(), 1, "{locks}");
        let (status, _) = f
            .host(
                "POST",
                &format!("/session/{sid}/locks"),
                Some(json!({ "path": "src/main.rs" })),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        // Without force the host cannot drop it; with force it can.
        let (status, _) = f
            .host(
                "DELETE",
                &format!("/session/{sid}/locks"),
                Some(json!({ "path": "src/main.rs" })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = f
            .host(
                "DELETE",
                &format!("/session/{sid}/locks"),
                Some(json!({ "path": "src/main.rs", "force": true })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);

        // A viewer cannot lock.
        let (status, _) = f
            .call(
                false,
                &f.viewer_token.clone(),
                "POST",
                "/s/api/locks",
                Some(json!({ "path": "src/main.rs" })),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Chat both ways, secrets scrubbed.
        let (status, _) = f
            .guest(
                "POST",
                "/s/api/chat",
                Some(json!({ "text": "token=abcdef1234567890" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = f
            .host(
                "POST",
                &format!("/session/{sid}/share/chat"),
                Some(json!({ "text": "hi Ala" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let (_, chat) = f.guest("GET", "/s/api/chat", None).await;
        let messages = chat["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(!chat.to_string().contains("abcdef1234567890"));
        let first = messages[0]["id"].as_str().unwrap();
        let (_, newer) = f
            .host(
                "GET",
                &format!("/session/{sid}/share/chat?after={first}"),
                None,
            )
            .await;
        assert_eq!(newer["messages"].as_array().unwrap().len(), 1);

        // Files: .env hidden from listings and refused when named.
        let (_, listing) = f.guest("GET", "/s/api/files?path=.", None).await;
        assert!(!listing.to_string().contains(".env"), "{listing}");
        assert!(listing.to_string().contains("src"), "{listing}");
        let (status, _) = f.guest("GET", "/s/api/file?path=.env", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = f.guest("GET", "/s/api/file?path=../x", None).await;
        assert_ne!(status, StatusCode::OK);
        let (_, file) = f.guest("GET", "/s/api/file?path=src/main.rs", None).await;
        assert_eq!(file["content"], "fn main() {}\n");

        // Switching off again: back to 404.
        f.switch(false).await;
        let (status, _) = f.guest("GET", "/s/api/locks", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
