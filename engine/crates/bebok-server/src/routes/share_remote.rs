//! Guest side of session sharing: this engine joins a session shared by
//! ANOTHER Bebok (over its ngrok tunnel) and answers in it with the guest's
//! own model.
//!
//! - `POST   /share/remote/join` `{ link, nick }` — redeem a join link
//!   (`https://<tunnel>/j/<id>#<token>`, optionally prefixed `bebok-join:`)
//! - `GET    /share/remote` — joined sessions
//! - `GET    /share/remote/{id}` — one joined session (+ remote metadata)
//! - `GET    /share/remote/{id}/messages` — remote transcript (proxied)
//! - `GET    /share/remote/{id}/event` — remote SSE (proxied byte-for-byte)
//! - `POST   /share/remote/{id}/prompt` `{ text, model?, directory? }` — post
//!   the prompt and stream a reply from the local model into the remote
//!   session; the model may call the host's guest tools via `/s/api/mcp`
//! - `DELETE /share/remote/{id}` — forget the session (the host still lists
//!   the guest until it revokes the invite)
//!
//! The engine is a proxy here so the Angular client never talks to the
//! foreign tunnel directly (no CORS on the host's guest router, and the guest
//! token stays inside the engine). Joined sessions live in memory only.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use bebok_core::config::provider_from_model;
use bebok_llm::ProviderKind;

use crate::error::ApiError;
use crate::share_server::DEFAULT_GUEST_TOOLS;
use crate::state::AppState;

/// How many model <-> tool round trips one guest reply may take.
const MAX_TOOL_ROUNDS: usize = 16;
/// Flush streamed text to the host at least this often.
const PART_FLUSH: Duration = Duration::from_millis(300);
/// A host permission popup may hold a guest tool call this long.
const TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(330);

/// One session this engine joined as a guest.
#[derive(Debug, Clone, Serialize)]
pub struct RemoteShare {
    pub id: String,
    /// Tunnel base, e.g. `https://abcd.ngrok-free.app`.
    pub base: String,
    pub invite_id: String,
    pub nick: String,
    pub role: String,
    pub session_id: String,
    /// The host has session sharing cz. 2 on (`policy.enabled` of
    /// `/s/api/session`); the client shows the collaboration UI only then.
    #[serde(default)]
    pub collab: bool,
    /// The host session's project directory (sent to collaborators only).
    /// When it exists on this machine too, a CLI agent answers from inside it.
    #[serde(default)]
    pub host_directory: Option<String>,
    /// The host's tool allowlist in force for this guest (from `/s/api/session`).
    /// Collaborators get it so their agent knows which host tools it may call.
    #[serde(default)]
    pub host_tools: Vec<String>,
    /// Local session (in `host_directory`) that owns the CLI hook token and
    /// change tracking of guest CLI replies; created on the first such reply.
    #[serde(skip)]
    local_session: Option<uuid::Uuid>,
    #[serde(skip)]
    token: String,
}

/// The host's directory from `/s/api/session`, when non-empty.
fn host_directory_of(session: &Value) -> Option<String> {
    session["directory"]
        .as_str()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string)
}

/// The host's tool allowlist from `/s/api/session` (collaborators only).
fn host_tools_of(session: &Value) -> Vec<String> {
    session["guest_tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Host guest-API paths (under `/s/api/`) the collaboration proxy forwards.
/// Anything else answers 404 without touching the host.
pub fn collab_path_allowed(path: &str) -> bool {
    const EXACT: &[&str] = &[
        "presence",
        "locks",
        "chat",
        "questions",
        "changes",
        "changes/diff",
        "files",
        "file",
    ];
    if EXACT.contains(&path) {
        return true;
    }
    // `question/{rid}/answer`, one plain id segment.
    let mut parts = path.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("question"), Some(rid), Some("answer"), None)
            if !rid.is_empty() && rid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    )
}

fn registry() -> &'static Mutex<HashMap<String, RemoteShare>> {
    static REG: OnceLock<Mutex<HashMap<String, RemoteShare>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

fn find(id: &str) -> Result<RemoteShare, Response> {
    registry()
        .lock()
        .expect("remote share lock poisoned")
        .get(id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("not joined to this shared session").into_response())
}

/// A parsed join link.
#[derive(Debug, PartialEq, Eq)]
pub struct JoinLink {
    pub base: String,
    pub invite_id: String,
    pub token: String,
}

/// Parse `[bebok-join:]<base>/j/<invite_id>#<token>`. Whitespace around the
/// link is ignored; a missing token is an error (the id alone cannot join).
pub fn parse_join_link(raw: &str) -> Result<JoinLink, String> {
    let s = raw.trim();
    let s = s.strip_prefix("bebok-join:").unwrap_or(s).trim();
    let (url, token) = s
        .split_once('#')
        .ok_or("the link has no invite token (the part after '#') - copy the full link")?;
    let token = token.trim();
    if token.is_empty() {
        return Err("the link has no invite token (the part after '#')".into());
    }
    let idx = url
        .rfind("/j/")
        .ok_or("not a Bebok join link (expected .../j/<invite>#<token>)")?;
    let base = url[..idx].trim_end_matches('/').to_string();
    let invite_id = url[idx + 3..].trim_matches('/').to_string();
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return Err("the join link must start with http:// or https://".into());
    }
    if invite_id.is_empty() {
        return Err("the join link has no invite id".into());
    }
    Ok(JoinLink {
        base,
        invite_id,
        token: token.to_string(),
    })
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default()
}

/// Read a remote JSON answer; a non-2xx status becomes the same status here
/// (with the host's message), a transport error becomes 502.
async fn remote_json(resp: Result<reqwest::Response, reqwest::Error>) -> Result<Value, Response> {
    let resp = resp.map_err(|e| {
        ApiError::bad_gateway(format!("shared session unreachable: {e}")).into_response()
    })?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let msg = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| {
                        e.as_str().map(str::to_string).or_else(|| {
                            e.get("message").and_then(Value::as_str).map(str::to_string)
                        })
                    })
                    .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
            })
            .unwrap_or_else(|| body.chars().take(300).collect());
        let msg = format!("host answered {}: {msg}", status.as_u16());
        return Err(match status.as_u16() {
            401 | 403 => ApiError::forbidden(msg),
            404 => ApiError::not_found(msg),
            409 => ApiError::conflict(msg),
            400 => ApiError::bad_request(msg),
            _ => ApiError::bad_gateway(msg),
        }
        .into_response());
    }
    serde_json::from_str(&body)
        .map_err(|e| ApiError::bad_gateway(format!("bad answer from host: {e}")).into_response())
}

#[derive(Debug, Deserialize)]
pub struct JoinBody {
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub nick: String,
}

/// `POST /share/remote/join` — redeem a join link on the host.
pub async fn join(Json(body): Json<JoinBody>) -> Result<Json<Value>, Response> {
    let link = parse_join_link(&body.link).map_err(|e| ApiError::bad_request(e).into_response())?;
    let nick = body.nick.trim();
    let nick = if nick.is_empty() { "guest" } else { nick };
    // `require_approval` makes the host hold this request up to 120 s.
    let answer = remote_json(
        http()
            .post(format!("{}/s/api/join", link.base))
            .timeout(Duration::from_secs(150))
            .json(&json!({ "invite": link.token, "nick": nick }))
            .send()
            .await,
    )
    .await?;
    let token = answer["token"].as_str().unwrap_or_default().to_string();
    if token.is_empty() {
        return Err(ApiError::bad_gateway("host returned no guest token").into_response());
    }
    let session = remote_json(
        http()
            .get(format!("{}/s/api/session", link.base))
            .bearer_auth(&token)
            .timeout(Duration::from_secs(30))
            .send()
            .await,
    )
    .await
    .unwrap_or(Value::Null);
    let share = RemoteShare {
        id: uuid::Uuid::new_v4().to_string(),
        base: link.base,
        invite_id: link.invite_id,
        nick: answer["nick"].as_str().unwrap_or(nick).to_string(),
        role: answer["role"].as_str().unwrap_or("viewer").to_string(),
        session_id: session["session_id"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        collab: session["policy"]["enabled"] == true,
        host_directory: host_directory_of(&session),
        host_tools: host_tools_of(&session),
        local_session: None,
        token,
    };
    registry()
        .lock()
        .expect("remote share lock poisoned")
        .insert(share.id.clone(), share.clone());
    Ok(Json(json!(share)))
}

/// Register a joined session without a real join (tests only).
#[cfg(test)]
pub(crate) fn insert_for_test(base: &str, token: &str, session_id: &str) -> String {
    let share = RemoteShare {
        id: uuid::Uuid::new_v4().to_string(),
        base: base.to_string(),
        invite_id: String::new(),
        nick: "Ala".into(),
        role: "collaborator".into(),
        session_id: session_id.to_string(),
        collab: false,
        host_directory: None,
        host_tools: Vec::new(),
        local_session: None,
        token: token.to_string(),
    };
    let id = share.id.clone();
    registry()
        .lock()
        .expect("remote share lock poisoned")
        .insert(id.clone(), share);
    id
}

/// `GET /share/remote` — sessions joined as a guest.
pub async fn list() -> Json<Value> {
    let all: Vec<RemoteShare> = registry()
        .lock()
        .expect("remote share lock poisoned")
        .values()
        .cloned()
        .collect();
    Json(json!({ "sessions": all }))
}

/// `GET /share/remote/{id}` — refreshes `collab` from the host (the host may
/// have switched collaboration on or off since the join) and adds the
/// host's session metadata as `remote` when reachable.
pub async fn get_one(Path(id): Path<String>) -> Result<Json<Value>, Response> {
    let mut share = find(&id)?;
    let remote = remote_json(
        http()
            .get(format!("{}/s/api/session", share.base))
            .bearer_auth(&share.token)
            .timeout(Duration::from_secs(15))
            .send()
            .await,
    )
    .await
    .ok();
    if let Some(session) = &remote {
        share.collab = session["policy"]["enabled"] == true;
        share.host_directory = host_directory_of(session);
        share.host_tools = host_tools_of(session);
        if let Some(entry) = registry()
            .lock()
            .expect("remote share lock poisoned")
            .get_mut(&id)
        {
            entry.collab = share.collab;
            entry.host_directory = share.host_directory.clone();
            entry.host_tools = share.host_tools.clone();
        }
    }
    let mut out = json!(share);
    out["remote"] = remote.unwrap_or(Value::Null);
    Ok(Json(out))
}

/// `GET|POST|DELETE /share/remote/{id}/collab/{*path}` — forward one
/// collaboration call (locks, chat, presence, conflicts, changes, files) to
/// the host's `/s/api/{path}` with the guest token, query and JSON body
/// unchanged. The host's status code is passed through (404 = collaboration
/// off there); only [`collab_path_allowed`] paths are forwarded.
pub async fn collab_proxy(
    Path((id, path)): Path<(String, String)>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> Result<Response, Response> {
    let share = find(&id)?;
    if !collab_path_allowed(&path) {
        return Err(ApiError::not_found("not found").into_response());
    }
    let mut url = format!("{}/s/api/{path}", share.base);
    if let Some(q) = uri.query() {
        url.push('?');
        url.push_str(q);
    }
    let method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .map_err(|_| ApiError::bad_request("bad method").into_response())?;
    let mut req = http()
        .request(method, url)
        .bearer_auth(&share.token)
        .timeout(Duration::from_secs(30));
    if !body.is_empty() {
        req = req
            .header("content-type", "application/json")
            .body(body.to_vec());
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::bad_gateway(format!("shared session unreachable: {e}")).into_response()
    })?;
    let status = axum::http::StatusCode::from_u16(resp.status().as_u16())
        .unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
    let bytes = resp.bytes().await.unwrap_or_default();
    Ok((
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        bytes,
    )
        .into_response())
}

/// `DELETE /share/remote/{id}` — leave a joined session: tell the host
/// (`POST /s/api/leave`, best effort — an unreachable host or an already
/// revoked guest must not keep the entry alive) and forget it locally.
pub async fn leave(Path(id): Path<String>) -> Json<Value> {
    let share = registry()
        .lock()
        .expect("remote share lock poisoned")
        .remove(&id);
    let Some(share) = share else {
        return Json(json!({ "ok": false }));
    };
    let host_notified = matches!(
        http()
            .post(format!("{}/s/api/leave", share.base))
            .bearer_auth(&share.token)
            .timeout(Duration::from_secs(10))
            .send()
            .await,
        Ok(r) if r.status().is_success()
    );
    if !host_notified {
        tracing::debug!(share = %share.id, "host did not acknowledge the guest leave");
    }
    Json(json!({ "ok": true, "host_notified": host_notified }))
}

/// `GET /share/remote/{id}/messages` — the host's transcript.
pub async fn messages(Path(id): Path<String>) -> Result<Json<Value>, Response> {
    let share = find(&id)?;
    remote_json(
        http()
            .get(format!("{}/s/api/messages", share.base))
            .bearer_auth(&share.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await,
    )
    .await
    .map(Json)
}

/// `GET /share/remote/{id}/event` — the host's session SSE, passed through.
pub async fn event(Path(id): Path<String>) -> Result<Response, Response> {
    let share = find(&id)?;
    let resp = http()
        .get(format!("{}/s/api/event", share.base))
        .bearer_auth(&share.token)
        .header("accept", "text/event-stream")
        .send()
        .await
        .map_err(|e| {
            ApiError::bad_gateway(format!("shared session unreachable: {e}")).into_response()
        })?;
    if !resp.status().is_success() {
        return Err(remote_json(Ok(resp)).await.err().unwrap_or_else(|| {
            ApiError::bad_gateway("host refused the event stream").into_response()
        }));
    }
    let body = axum::body::Body::from_stream(resp.bytes_stream());
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "text/event-stream"),
            (axum::http::header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
pub struct PromptBody {
    #[serde(default)]
    pub text: String,
    /// `provider/model`; empty = the local default model.
    #[serde(default)]
    pub model: String,
    /// Local project whose config (providers, default model) answers.
    #[serde(default)]
    pub directory: String,
}

/// `POST /share/remote/{id}/prompt` — claim the host's turn, post the prompt,
/// then stream the local model's reply into the host session in the
/// background. Answers once the prompt is posted (busy host -> 409).
pub async fn prompt(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PromptBody>,
) -> Result<Json<Value>, Response> {
    let share = find(&id)?;
    let text = body.text.trim().to_string();
    if text.is_empty() {
        return Err(ApiError::bad_request("prompt text must not be empty").into_response());
    }
    if share.role != "collaborator" {
        return Err(ApiError::forbidden("viewers cannot send prompts").into_response());
    }
    // Resolve the local model before touching the host, so a misconfigured
    // provider does not leave a dangling prompt over there.
    let directory = if body.directory.trim().is_empty() {
        std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".into())
    } else {
        body.directory.clone()
    };
    let instance = state
        .store
        .get_or_create_instance(&directory)
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    let cfg = instance.config_snapshot();
    let model = if body.model.trim().is_empty() {
        cfg.model_for("code")
    } else {
        body.model.trim().to_string()
    };
    if model.trim().is_empty() {
        return Err(ApiError::bad_request("no model configured for guest replies").into_response());
    }
    let is_cli = matches!(
        cfg.provider_spec(&provider_from_model(&model))
            .map(|spec| spec.kind),
        Some(ProviderKind::Cli)
    );
    // An agentic CLI works on a real tree. The host's project is the one being
    // discussed, so when its directory exists here too (same machine or a
    // shared mount) the CLI runs there; otherwise it falls back to the local
    // project. Its tool calls go through this engine's hooks, owned by a local
    // session in that directory (permission gate + change tracking).
    let mut hook_guard = HookTokenGuard(None);
    let mut in_host_tree = false;
    let provider = if is_cli {
        let host_dir = share
            .host_directory
            .clone()
            .filter(|d| std::path::Path::new(d).is_dir());
        in_host_tree = host_dir.is_some();
        let run_dir = host_dir.unwrap_or_else(|| directory.clone());
        let session = local_cli_session(&state, &share, &run_dir, &model).await?;
        let run_instance = state
            .store
            .get_or_create_instance(session.directory())
            .await
            .map_err(|e| crate::error::err_response(&e))?;
        let agent = run_instance.resolve_agent("code");
        let mut ctx = bebok_core::provider::ProviderCtx::root(&run_instance.root)
            .with_cli_allow_write(agent.cli_allow_write());
        if let Some((token, env)) =
            crate::routes::cli_hook::issue_hook_env(&session.id().to_string())
        {
            hook_guard.0 = Some(token);
            ctx = ctx.with_hook_env(env);
        }
        bebok_core::provider::build_provider_for(&cfg, &model, &ctx)
    } else {
        bebok_core::provider::build_provider_for(
            &cfg,
            &model,
            &bebok_core::provider::ProviderCtx::root(&directory),
        )
    }
    .map_err(|e| crate::error::err_response(&e))?;
    // HTTP providers get the host's guest tools; an agentic CLI brings its own
    // (local!) tools, so it gets none and answers from the transcript only.
    // Both learn the host's allowlist from the system prompt (see `run`).
    let tools: Vec<bebok_llm::ToolDef> = if provider.transport() == bebok_llm::Transport::Http {
        DEFAULT_GUEST_TOOLS
            .iter()
            .filter_map(|name| instance.tools.get(name))
            .map(|t| bebok_llm::ToolDef {
                name: t.name().to_string(),
                description: t.description().to_string(),
                input_schema: t.parameters_schema(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let host_tools = share.host_tools.clone();

    let client = http();
    let begun = remote_json(
        client
            .post(format!("{}/s/api/turn/begin", share.base))
            .bearer_auth(&share.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await,
    )
    .await?;
    let lease = begun["lease_id"].as_str().unwrap_or_default().to_string();
    let posted = remote_json(
        client
            .post(format!("{}/s/api/turn/{lease}/message", share.base))
            .bearer_auth(&share.token)
            .timeout(Duration::from_secs(30))
            .json(&json!({ "text": text }))
            .send()
            .await,
    )
    .await;
    if let Err(e) = posted {
        let _ = client
            .post(format!("{}/s/api/turn/{lease}/abort", share.base))
            .bearer_auth(&share.token)
            .send()
            .await;
        return Err(e);
    }

    let max_tokens = cfg.max_tokens;
    let lease_bg = lease.clone();
    tokio::spawn(async move {
        // Revokes the CLI hook token once the reply is over.
        let _hook_guard = hook_guard;
        let turn = GuestTurn {
            client,
            share,
            lease: lease_bg,
            in_host_tree,
            host_tools,
        };
        let outcome = turn.run(provider, model, tools, max_tokens).await;
        turn.finish(outcome).await;
    });
    Ok(Json(json!({ "ok": true, "lease_id": lease })))
}

/// Revokes a CLI hook token when dropped (end of the guest reply, or an early
/// error before the reply started).
struct HookTokenGuard(Option<String>);

impl Drop for HookTokenGuard {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            crate::routes::cli_hook::revoke_hook_token(&token);
        }
    }
}

/// The local session that owns guest CLI replies in `dir`: reused while it
/// still exists and sits in the same directory, created otherwise.
async fn local_cli_session(
    state: &AppState,
    share: &RemoteShare,
    dir: &str,
    model: &str,
) -> Result<std::sync::Arc<bebok_core::SessionState>, Response> {
    let instance = state
        .store
        .get_or_create_instance(dir)
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    if let Some(id) = share.local_session
        && let Ok(session) = state.store.open_session(id).await
        && session.directory() == instance.directory
    {
        return Ok(session);
    }
    let session = state
        .store
        .create_session(&instance.directory, "code", Some(model))
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    if let Some(entry) = registry()
        .lock()
        .expect("remote share lock poisoned")
        .get_mut(&share.id)
    {
        entry.local_session = Some(session.id());
    }
    Ok(session)
}

/// One reply being produced locally and streamed into the host session.
struct GuestTurn {
    client: reqwest::Client,
    share: RemoteShare,
    lease: String,
    /// A CLI agent answers from inside the host's project directory.
    in_host_tree: bool,
    /// The host's tool allowlist, told to the agent so it knows what it may call.
    host_tools: Vec<String>,
}

impl GuestTurn {
    fn url(&self, tail: &str) -> String {
        format!("{}/s/api/turn/{}/{tail}", self.share.base, self.lease)
    }

    async fn post_part(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let res = self
            .client
            .post(self.url("parts"))
            .bearer_auth(&self.share.token)
            .timeout(Duration::from_secs(30))
            .json(&json!({ "text": text }))
            .send()
            .await;
        if let Err(e) = res {
            tracing::warn!("share remote: posting a reply chunk failed: {e}");
        }
    }

    /// The host transcript as model messages (text only; the guest's prompt
    /// is already its last user message).
    async fn history(&self) -> Result<Vec<bebok_llm::ChatMessage>, String> {
        let v = self
            .client
            .get(format!("{}/s/api/messages", self.share.base))
            .bearer_auth(&self.share.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json::<Value>()
            .await
            .map_err(|e| e.to_string())?;
        Ok(transcript_to_chat(&v["messages"]))
    }

    async fn call_tool(&self, call: &bebok_llm::ToolCall) -> (String, bool) {
        let res = self
            .client
            .post(format!("{}/s/api/mcp", self.share.base))
            .bearer_auth(&self.share.token)
            .timeout(TOOL_CALL_TIMEOUT)
            .json(&json!({ "lease": self.lease, "name": call.name, "arguments": call.input }))
            .send()
            .await;
        match remote_json(res).await {
            Ok(v) => {
                let text = v["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                (text, v["isError"].as_bool().unwrap_or(false))
            }
            Err(resp) => {
                let status = resp.status();
                let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                    .await
                    .unwrap_or_default();
                (
                    format!(
                        "tool refused ({status}): {}",
                        String::from_utf8_lossy(&body)
                    ),
                    true,
                )
            }
        }
    }

    async fn run(
        &self,
        provider: std::sync::Arc<dyn bebok_llm::Provider>,
        model: String,
        tools: Vec<bebok_llm::ToolDef>,
        max_tokens: u32,
    ) -> Result<(), String> {
        let mut messages = self.history().await?;
        // The host's tool allowlist, so the agent knows which host tools it
        // may call (HTTP providers get them as real tools; a CLI agent calls
        // them through its own local tools or asks the host in prose).
        let host_tools = if self.host_tools.is_empty() {
            String::new()
        } else {
            format!(
                " The host shares these tools with you: {}.",
                self.host_tools.join(", ")
            )
        };
        let system = format!(
            "You are an AI coding assistant taking part in a shared Bebok session as the \
             guest \"{}\". The conversation so far belongs to the host's session; answer \
             the last user message.{host_tools} {}",
            self.share.nick,
            if self.in_host_tree {
                "You are working directly in the HOST's project directory; your file \
                 changes land in the host's tree."
            } else if tools.is_empty() {
                "You have no access to the host's files in this reply."
            } else {
                "The tools operate on the HOST's project (paths relative to its root); \
                 some calls may need the host's approval or be refused."
            }
        );
        for _ in 0..MAX_TOOL_ROUNDS {
            let request = bebok_llm::ChatRequest {
                model: model.clone(),
                system: system.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                max_tokens,
                thinking: bebok_llm::Thinking::Off,
                sampling: bebok_llm::Sampling::default(),
            };
            let mut stream = provider.stream(request).await.map_err(|e| e.to_string())?;
            let mut text = String::new();
            let mut pending = String::new();
            let mut last_flush = Instant::now();
            let mut calls: Vec<bebok_llm::ToolCall> = Vec::new();
            while let Some(ev) = stream.next().await {
                match ev.map_err(|e| e.to_string())? {
                    bebok_llm::StreamEvent::Text(t) => {
                        text.push_str(&t);
                        pending.push_str(&t);
                        if last_flush.elapsed() >= PART_FLUSH {
                            self.post_part(&std::mem::take(&mut pending)).await;
                            last_flush = Instant::now();
                        }
                    }
                    bebok_llm::StreamEvent::ToolCall(c) => calls.push(c),
                    bebok_llm::StreamEvent::Done(_) => break,
                    _ => {}
                }
            }
            self.post_part(&pending).await;
            if calls.is_empty() {
                return Ok(());
            }
            let mut results = Vec::new();
            for call in &calls {
                self.post_part(&format!("\n\n`{}` …\n\n", call.name)).await;
                let (content, is_error) = self.call_tool(call).await;
                results.push(bebok_llm::ToolResult {
                    tool_use_id: call.id.clone(),
                    content,
                    is_error,
                });
            }
            messages.push(bebok_llm::ChatMessage {
                role: bebok_llm::ChatRole::Assistant,
                content: text,
                tool_calls: calls,
                tool_results: Vec::new(),
                content_parts: Vec::new(),
            });
            messages.push(bebok_llm::ChatMessage {
                role: bebok_llm::ChatRole::User,
                content: String::new(),
                tool_calls: Vec::new(),
                tool_results: results,
                content_parts: Vec::new(),
            });
        }
        Err(format!("stopped after {MAX_TOOL_ROUNDS} tool rounds"))
    }

    /// Close the reply on the host; an error is written into the reply so
    /// everybody in the session sees why it stopped.
    async fn finish(&self, outcome: Result<(), String>) {
        let tail = match &outcome {
            Ok(()) => String::new(),
            Err(e) => {
                tracing::warn!("share remote: guest reply failed: {e}");
                format!("\n\n[guest reply failed: {e}]")
            }
        };
        let res = self
            .client
            .post(self.url("end"))
            .bearer_auth(&self.share.token)
            .timeout(Duration::from_secs(30))
            .json(&json!({ "text": tail }))
            .send()
            .await;
        if let Err(e) = res {
            tracing::warn!("share remote: closing the guest turn failed: {e}");
        }
    }
}

/// Host `messages` JSON -> model messages: text of user/assistant messages,
/// guest-authored user messages prefixed with the nick; empty ones skipped.
pub fn transcript_to_chat(messages: &Value) -> Vec<bebok_llm::ChatMessage> {
    let mut out = Vec::new();
    for m in messages.as_array().into_iter().flatten() {
        let role = match m["role"].as_str() {
            Some("user") => bebok_llm::ChatRole::User,
            Some("assistant") => bebok_llm::ChatRole::Assistant,
            _ => continue,
        };
        let text = m["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if text.trim().is_empty() {
            continue;
        }
        let content = match (&role, m["meta"]["author"]["nick"].as_str()) {
            (bebok_llm::ChatRole::User, Some(nick)) => format!("[{nick}] {text}"),
            _ => text,
        };
        out.push(bebok_llm::ChatMessage {
            role,
            content,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            content_parts: Vec::new(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collab_proxy_forwards_only_collaboration_paths() {
        for ok in [
            "presence",
            "locks",
            "chat",
            "questions",
            "changes",
            "changes/diff",
            "files",
            "file",
            "question/abc-123/answer",
        ] {
            assert!(collab_path_allowed(ok), "{ok}");
        }
        for bad in [
            "mcp",
            "join",
            "turn/begin",
            "session",
            "question//answer",
            "question/../answer",
            "question/a/answer/x",
            "../config",
            "locks/../mcp",
        ] {
            assert!(!collab_path_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn parses_full_join_link() {
        let l = parse_join_link(" bebok-join:https://ab.ngrok-free.app/j/inv1#tok ").unwrap();
        assert_eq!(
            l,
            JoinLink {
                base: "https://ab.ngrok-free.app".into(),
                invite_id: "inv1".into(),
                token: "tok".into(),
            }
        );
    }

    #[test]
    fn link_without_token_is_rejected() {
        assert!(parse_join_link("https://ab.ngrok-free.app/j/inv1").is_err());
        assert!(parse_join_link("https://ab.ngrok-free.app/j/inv1#").is_err());
        assert!(parse_join_link("ftp://x/j/a#b").is_err());
        assert!(parse_join_link("https://x/other#b").is_err());
    }

    #[test]
    fn transcript_keeps_text_and_tags_guest_prompts() {
        let v = json!([
            {"role":"user","parts":[{"type":"text","text":"hi"}],"meta":{}},
            {"role":"assistant","parts":[{"type":"tool","name":"x"}],"meta":{}},
            {"role":"user","parts":[{"type":"text","text":"fix it"}],
             "meta":{"author":{"kind":"guest","nick":"Ala"}}},
        ]);
        let chat = transcript_to_chat(&v);
        assert_eq!(chat.len(), 2);
        assert_eq!(chat[1].content, "[Ala] fix it");
    }
}
