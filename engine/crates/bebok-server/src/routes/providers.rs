//! Provider routes: the static catalog and the GitHub Copilot web-OAuth login.
//!
//! `GET /providers/catalog` serves the machine-readable descriptor of every
//! built-in provider (`ProviderUiSpec`): what it is called, which protocol and
//! credential style it uses, which environment variable holds its key, its
//! default base URL and its provider-specific extra fields. The Settings ->
//! Providers screen renders its form from this instead of hard-coding one flat
//! `kind/endpoint/api_key` row per provider — in particular it can hide the
//! API-key field entirely when `auth` is `none` (Ollama).
//!
//! The catalog is static (no directory/session context, no credentials): it
//! describes the *shape* of a provider's configuration, never its values.
//!
//! Copilot login (`/providers/copilot/*`) is the GitHub web OAuth flow:
//! 1. `POST /authorize` builds the GitHub authorize URL from the global
//!    `oauth_client_id` / `oauth_redirect_uri` and remembers a single-use CSRF
//!    `state`. When the redirect is a free loopback port the engine listens on
//!    it itself (`copilot_server.rs`); otherwise the user pastes the redirect URL.
//! 2. GitHub redirects to `GET /callback?code=&state=` (or `POST /exchange` with
//!    the pasted URL/code). Either path claims the login once, exchanges the
//!    code with the global `oauth_client_secret` and stores the `gho_…` token as
//!    `providers[copilot].api_key` in the global scope.
//! 3. Clients poll `GET /login/{id}` until `done` or `failed`.
//!
//! Tokens, codes, secrets and the full client id never appear in a response,
//! a log line or the login state; clients only see a login id and the GitHub
//! login name.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as AxPath, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use bebok_core::config;
use bebok_core::event::Event;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::copilot_server;
use crate::error::ApiError;
use crate::state::{AppState, CopilotLoginState};

const COPILOT: &str = "copilot";
const CLIENT_ID_EXTRA: &str = "oauth_client_id";
const CLIENT_SECRET_EXTRA: &str = "oauth_client_secret";
const REDIRECT_URI_EXTRA: &str = "oauth_redirect_uri";
const CALLBACK_PATH: &str = "/providers/copilot/callback";
/// Fallback used only before the engine knows its own address (unit tests).
const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8787/providers/copilot/callback";
/// The engine's own base URL (`http://host:port`), set once in `serve()` after
/// the listener is bound. The desktop sidecar runs with `--port 0`, so the
/// port is random per launch and a hardcoded `8787` would name a port we are
/// not listening on — the callback URL must follow the real bind address.
static ENGINE_BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Records the engine's own base URL for building the default callback URL.
pub fn set_engine_base_url(url: impl Into<String>) {
    let _ = ENGINE_BASE.set(url.into().trim_end_matches('/').to_string());
}

/// The engine's own origin, e.g. `http://127.0.0.1:38737`.
fn engine_base() -> Option<&'static str> {
    ENGINE_BASE.get().map(String::as_str)
}

/// True when `redirect_uri` points at this engine's own listener, which serves
/// the callback route already — the port cannot be bound again, but the
/// redirect still lands here.
fn redirect_is_engine_own(redirect_uri: &str) -> bool {
    match engine_base() {
        Some(base) => redirect_uri == format!("{base}{CALLBACK_PATH}"),
        None => false,
    }
}
/// Lifetime of a started login (also the loopback listener's lifetime).
const LOGIN_TTL_SECS: u64 = 600;
const CANCELLED: &str = "the login was cancelled";

/// `GET /providers/catalog` -> `{ "providers": [ProviderUiSpec, ...] }`.
///
/// Each entry: `{id, label, kind, auth, envVar, baseUrlDefault, extraFields[]}`.
pub async fn provider_catalog() -> Json<serde_json::Value> {
    let providers = bebok_llm::provider_catalog();
    Json(serde_json::json!({ "providers": providers }))
}

// ── GitHub Copilot web-OAuth login ──────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizeBody {
    #[serde(default)]
    redirect_uri: Option<String>,
}

/// `POST /providers/copilot/authorize` (body optional `{redirectUri?}`) ->
/// `{loginId, authorizeUrl, redirectUri, mode: "loopback"|"paste", expiresIn}`.
pub async fn copilot_authorize(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let body: AuthorizeBody = if body.iter().all(u8::is_ascii_whitespace) {
        AuthorizeBody::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("invalid authorize body: {e}")))?
    };
    let db = state.store.config_db_path();
    let client_id = copilot_client_id(&db)?;
    // Presence check only: the secret is read again at exchange time.
    copilot_client_secret(&db)?;
    let redirect_uri = body
        .redirect_uri
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| copilot_redirect_uri(&db));

    let login_id = uuid::Uuid::new_v4().to_string();
    let oauth_state = new_oauth_state();
    let expires_at = now_secs() + LOGIN_TTL_SECS;
    let authorize_url = bebok_llm::authorize_url(&client_id, &redirect_uri, &oauth_state);
    {
        let mut logins = state.copilot_logins.lock().await;
        // Only finished logins are dropped; logins in flight are left alone.
        logins.retain(|_, s| {
            matches!(
                s,
                CopilotLoginState::AwaitingCode { .. }
                    | CopilotLoginState::AwaitingDevice { .. }
                    | CopilotLoginState::Exchanging
            )
        });
        logins.insert(
            login_id.clone(),
            CopilotLoginState::AwaitingCode {
                oauth_state,
                redirect_uri: redirect_uri.clone(),
                expires_at,
            },
        );
    }

    let ttl = Duration::from_secs(LOGIN_TTL_SECS);
    let mode = match copilot_server::loopback_bind_addr(&redirect_uri) {
        Some(addr) if copilot_server::spawn_callback_listener(state.clone(), addr, ttl).await => {
            "loopback"
        }
        // The redirect names this engine's own port: the bind above fails by
        // design, but the main listener already serves the callback route, so
        // the browser still lands here. Poll instead of asking for a paste.
        Some(_) if redirect_is_engine_own(&redirect_uri) => "loopback",
        _ => "paste",
    };
    tokio::spawn(expire_login_later(state.clone(), login_id.clone(), ttl));
    Ok(Json(json!({
        "loginId": login_id,
        "authorizeUrl": authorize_url,
        "redirectUri": redirect_uri,
        "mode": mode,
        "expiresIn": LOGIN_TTL_SECS,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeBody {
    login_id: String,
    /// A bare authorisation code, or the full redirect URL the browser ended on.
    code: String,
}

/// `POST /providers/copilot/exchange` `{loginId, code}` -> `{ok: true, login}`.
/// 400 for an unknown, expired or already-used login; 502 when GitHub rejects.
pub async fn copilot_exchange(
    State(state): State<AppState>,
    Json(body): Json<ExchangeBody>,
) -> Result<Json<Value>, ApiError> {
    let (code, presented_state) = parse_pasted_code(&body.code).map_err(ApiError::bad_request)?;
    let db = state.store.config_db_path();
    let (client_id, client_secret) = copilot_credentials(&db)?;
    let claimed = {
        let mut logins = state.copilot_logins.lock().await;
        claim_in(
            &mut logins,
            &body.login_id,
            now_secs(),
            presented_state.as_deref(),
        )
    }
    .map_err(|e| ApiError::bad_request(e.message()))?;

    match complete_login(
        &state,
        &body.login_id,
        &client_id,
        &client_secret,
        &claimed.redirect_uri,
        &code,
    )
    .await
    {
        Ok(login) => Ok(Json(json!({ "ok": true, "login": login }))),
        Err(error) => Err(ApiError::bad_gateway(error)),
    }
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// `GET /providers/copilot/callback?code=&state=` — the browser redirect target.
/// Answers with a small HTML page. Served by the loopback listener and by the
/// main listener; exempt from the capability token for this method and path.
pub async fn copilot_callback(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    if !copilot_server::is_loopback_peer(&peer) {
        return callback_page(
            StatusCode::FORBIDDEN,
            "Bebok: the Copilot callback only accepts requests from this machine.",
        );
    }
    let Some(oauth_state) = q.state.as_deref().filter(|s| !s.is_empty()) else {
        return callback_page(
            StatusCode::BAD_REQUEST,
            "Bebok: the GitHub redirect is missing its state. Start the login again in Bebok.",
        );
    };
    let db = state.store.config_db_path();
    let (client_id, client_secret) = match copilot_credentials(&db) {
        Ok(creds) => creds,
        Err(_) => {
            return callback_page(
                StatusCode::BAD_REQUEST,
                "Bebok: set the GitHub OAuth client ID and secret in global settings, then start the login again.",
            );
        }
    };
    let (login_id, claimed) = {
        let mut logins = state.copilot_logins.lock().await;
        match claim_by_state(&mut logins, oauth_state, now_secs()) {
            Ok(found) => found,
            Err(e) => {
                return callback_page(
                    StatusCode::BAD_REQUEST,
                    &format!("Bebok: {}. Start a new login in Bebok.", e.message()),
                );
            }
        }
    };

    if let Some(error) = q.error.as_deref() {
        let detail = q
            .error_description
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(error);
        set_login(
            &state,
            &login_id,
            failed(&format!("GitHub authorisation failed: {detail}")),
        )
        .await;
        return callback_page(
            StatusCode::BAD_REQUEST,
            &format!("Bebok: GitHub login failed: {detail}. You can close this tab."),
        );
    }
    let Some(code) = q.code.as_deref().filter(|c| !c.is_empty()) else {
        set_login(&state, &login_id, failed("GitHub redirect had no code")).await;
        return callback_page(
            StatusCode::BAD_REQUEST,
            "Bebok: the GitHub redirect had no code. Start a new login in Bebok.",
        );
    };

    match complete_login(
        &state,
        &login_id,
        &client_id,
        &client_secret,
        &claimed.redirect_uri,
        code,
    )
    .await
    {
        Ok(login) => callback_page(
            StatusCode::OK,
            &format!("Bebok: logged in as {login}. You can close this tab."),
        ),
        Err(error) => callback_page(
            StatusCode::BAD_GATEWAY,
            &format!("Bebok: login failed: {error}. You can close this tab."),
        ),
    }
}

/// `GET /providers/copilot/login/{id}` -> `{status: pending|done|failed, …}`.
/// `done` carries the GitHub `login`, `failed` carries an `error` message.
pub async fn copilot_login_status(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Result<Json<Value>, ApiError> {
    let snapshot = login_snapshot(&state, &id)
        .await
        .ok_or_else(|| ApiError::not_found("unknown Copilot login"))?;
    Ok(Json(match snapshot {
        CopilotLoginState::AwaitingCode { .. }
        | CopilotLoginState::AwaitingDevice { .. }
        | CopilotLoginState::Exchanging => {
            json!({ "status": "pending" })
        }
        CopilotLoginState::Done { login } => json!({ "status": "done", "login": login }),
        CopilotLoginState::Failed { error } => json!({ "status": "failed", "error": error }),
    }))
}

/// `POST /providers/copilot/logout` -> removes the stored token, cancels any
/// login in flight and reloads every instance.
pub async fn copilot_logout(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.store.config_db_path();
    {
        // Held across the write so a login finishing concurrently cannot store
        // a token after the logout.
        let mut logins = state.copilot_logins.lock().await;
        write_copilot_key(&db, None).map_err(ApiError::Internal)?;
        logins.clear();
    }
    state.store.reload_all_instances().await;
    publish_config_changed(&state);
    Ok(Json(
        json!({ "ok": true, "configured": false, "login": null }),
    ))
}

/// `GET /providers/copilot/status` -> `{configured, login}`. `configured` says
/// whether a token is stored; `login` is the account of the most recent login
/// finished by this engine process (it is not persisted across restarts).
pub async fn copilot_status(State(state): State<AppState>) -> Json<Value> {
    let db = state.store.config_db_path();
    let login = state
        .copilot_logins
        .lock()
        .await
        .values()
        .find_map(|s| match s {
            CopilotLoginState::Done { login } => Some(login.clone()),
            _ => None,
        });
    Json(json!({
        "configured": copilot_has_key(&db),
        "login": login,
        // The exact URL to register on GitHub, so the form can show it
        // verbatim before a login is started.
        "redirectUri": copilot_redirect_uri(&db),
    }))
}

// ── GitHub Copilot device flow ──────────────────────────────────────────
//
// Same account linking as the web flow, but for machines without a browser
// redirect: GitHub shows a `user_code` the user types at `verification_uri`,
// while a background task polls until approval. No secret is required; the
// protocol lives in `bebok_llm` (`device_start` / `device_poll_once`).

use bebok_llm::{DEFAULT_DEVICE_CLIENT_ID, DevicePoll, device_poll_once, device_start};

/// `POST /providers/copilot/device/start` -> `{loginId, userCode,
/// verificationUri, verificationUriComplete, expiresIn, interval, mode:
/// "device"}`. No secret required.
pub async fn copilot_device_start(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.store.config_db_path();
    let client_id = copilot_device_client_id(&db);
    let started = device_start(&client_id)
        .await
        .map_err(|e| ApiError::bad_gateway(e.to_string()))?;
    let login_id = uuid::Uuid::new_v4().to_string();
    let expires_at = now_secs().saturating_add(started.expires_in);
    {
        let mut logins = state.copilot_logins.lock().await;
        logins.retain(|_, s| {
            matches!(
                s,
                CopilotLoginState::AwaitingCode { .. }
                    | CopilotLoginState::AwaitingDevice { .. }
                    | CopilotLoginState::Exchanging
            )
        });
        logins.insert(
            login_id.clone(),
            CopilotLoginState::AwaitingDevice {
                device_code: started.device_code.clone(),
                expires_at,
                interval_secs: started.interval_secs,
            },
        );
    }
    tokio::spawn(device_poll_loop(
        state.clone(),
        login_id.clone(),
        client_id,
        started.device_code.clone(),
        started.interval_secs,
    ));
    tokio::spawn(expire_login_later(
        state.clone(),
        login_id.clone(),
        Duration::from_secs(started.expires_in),
    ));
    Ok(Json(json!({
        "loginId": login_id,
        "userCode": started.user_code,
        "verificationUri": started.verification_uri,
        "verificationUriComplete": started.verification_uri_complete,
        "expiresIn": started.expires_in,
        "interval": started.interval_secs,
        "mode": "device",
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCancelBody {
    login_id: String,
}

/// `POST /providers/copilot/device/cancel` `{loginId}` -> `{ok: true}`.
/// Removes a pending device login; the poll loop notices the missing entry
/// and stops. 404 for an unknown or already-settled login.
pub async fn copilot_device_cancel(
    State(state): State<AppState>,
    Json(body): Json<DeviceCancelBody>,
) -> Result<Json<Value>, ApiError> {
    let mut logins = state.copilot_logins.lock().await;
    match logins.get(&body.login_id) {
        Some(CopilotLoginState::AwaitingDevice { .. }) => {
            logins.remove(&body.login_id);
            Ok(Json(json!({ "ok": true })))
        }
        _ => Err(ApiError::not_found("unknown Copilot device login")),
    }
}

/// Device-flow client id: user-configured `oauth_client_id` if set, else the
/// public fallback (no secret needed for device flow).
fn copilot_device_client_id(db: &Path) -> String {
    copilot_extra(db, CLIENT_ID_EXTRA).unwrap_or_else(|| DEFAULT_DEVICE_CLIENT_ID.to_string())
}

/// Background poll loop for one device login. Honours `interval_secs` (+5s on
/// `slow_down`), stops when the entry is gone (cancel/logout/expiry), claims
/// the login once (`AwaitingDevice` -> `Exchanging`) and finishes through the
/// shared [`finish_login`] helper so token storage is identical to web flow.
async fn device_poll_loop(
    state: AppState,
    login_id: String,
    client_id: String,
    device_code: String,
    mut interval_secs: u64,
) {
    loop {
        tokio::time::sleep(Duration::from_secs(interval_secs.max(1))).await;
        // Bail when the login was cancelled, expired or settled elsewhere.
        let active = matches!(
            state.copilot_logins.lock().await.get(&login_id),
            Some(CopilotLoginState::AwaitingDevice { .. })
        );
        if !active {
            return;
        }
        match device_poll_once(&client_id, &device_code).await {
            Ok(DevicePoll::Granted(token)) => {
                let claimed = {
                    let mut logins = state.copilot_logins.lock().await;
                    match logins.get(&login_id) {
                        Some(CopilotLoginState::AwaitingDevice { .. }) => {
                            logins.insert(login_id.clone(), CopilotLoginState::Exchanging);
                            true
                        }
                        _ => false,
                    }
                };
                if claimed {
                    let _ = finish_login(&state, &login_id, &token).await;
                }
                return;
            }
            Ok(DevicePoll::Pending) => {}
            Ok(DevicePoll::SlowDown) => {
                interval_secs = interval_secs.saturating_add(5);
                set_device_interval(&state, &login_id, interval_secs).await;
            }
            Ok(DevicePoll::Denied(detail)) => {
                set_login(
                    &state,
                    &login_id,
                    failed(&format!("GitHub device authorisation denied: {detail}")),
                )
                .await;
                return;
            }
            Ok(DevicePoll::Expired) => {
                set_login(
                    &state,
                    &login_id,
                    failed("this device login expired, start a new one"),
                )
                .await;
                return;
            }
            Err(error) => {
                // Transient network/parse failure: keep polling; the TTL expiry
                // still bounds the loop. Log at debug for diagnostics.
                eprintln!("copilot device poll: {error}");
            }
        }
    }
}

async fn set_device_interval(state: &AppState, id: &str, interval_secs: u64) {
    if let Some(CopilotLoginState::AwaitingDevice {
        interval_secs: slot,
        ..
    }) = state.copilot_logins.lock().await.get_mut(id)
    {
        *slot = interval_secs;
    }
}

/// Why a login cannot be claimed. Messages are safe to show to clients.
#[derive(Debug, PartialEq, Eq)]
enum ClaimError {
    Unknown,
    Expired,
    StateMismatch,
}

impl ClaimError {
    fn message(&self) -> &'static str {
        match self {
            ClaimError::Unknown => "this login is unknown or was already used",
            ClaimError::Expired => "this login expired, start a new one",
            ClaimError::StateMismatch => "the pasted URL belongs to a different login",
        }
    }
}

/// What a successful claim hands to the token exchange.
struct Claimed {
    redirect_uri: String,
}

/// Single-use claim: moves an `AwaitingCode` login to `Exchanging`, so a second
/// callback or exchange with the same id is refused. An expired login is
/// dropped. A presented `state` that does not match leaves the login intact.
fn claim_in(
    logins: &mut HashMap<String, CopilotLoginState>,
    login_id: &str,
    now: u64,
    presented_state: Option<&str>,
) -> Result<Claimed, ClaimError> {
    let (oauth_state, redirect_uri, expires_at) = match logins.get(login_id) {
        Some(CopilotLoginState::AwaitingCode {
            oauth_state,
            redirect_uri,
            expires_at,
        }) => (oauth_state.clone(), redirect_uri.clone(), *expires_at),
        _ => return Err(ClaimError::Unknown),
    };
    if now >= expires_at {
        logins.remove(login_id);
        return Err(ClaimError::Expired);
    }
    if presented_state.is_some_and(|s| s != oauth_state) {
        return Err(ClaimError::StateMismatch);
    }
    logins.insert(login_id.to_string(), CopilotLoginState::Exchanging);
    Ok(Claimed { redirect_uri })
}

/// Browser-callback variant of [`claim_in`]: finds the login by its CSRF state.
fn claim_by_state(
    logins: &mut HashMap<String, CopilotLoginState>,
    oauth_state: &str,
    now: u64,
) -> Result<(String, Claimed), ClaimError> {
    let login_id = logins
        .iter()
        .find_map(|(id, s)| match s {
            CopilotLoginState::AwaitingCode {
                oauth_state: stored,
                ..
            } if stored.as_str() == oauth_state => Some(id.clone()),
            _ => None,
        })
        .ok_or(ClaimError::Unknown)?;
    let claimed = claim_in(logins, &login_id, now, Some(oauth_state))?;
    Ok((login_id, claimed))
}

/// Accepts a bare authorisation code or a pasted redirect URL. Returns the code
/// and, for a URL, the echoed `state`. Errors never echo the pasted input.
fn parse_pasted_code(input: &str) -> Result<(String, Option<String>), String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("missing authorisation code".to_string());
    }
    if !(input.starts_with("http://") || input.starts_with("https://")) {
        return Ok((input.to_string(), None));
    }
    let query = input
        .split_once('?')
        .map(|(_, q)| q.split('#').next().unwrap_or(""))
        .unwrap_or("");
    let (mut code, mut state, mut error) = (None, None, None);
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "code" => code = Some(value.to_string()),
            "state" => state = Some(value.to_string()),
            "error" => error = Some(value.to_string()),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(format!("GitHub reported an error: {error}"));
    }
    let code = code
        .filter(|c| !c.is_empty())
        .ok_or_else(|| "the pasted URL has no code parameter".to_string())?;
    Ok((code, state.filter(|s| !s.is_empty())))
}

/// Exchanges the code and stores the token. Records `Failed` on error and
/// returns the GitHub login on success.
async fn complete_login(
    state: &AppState,
    login_id: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
) -> Result<String, String> {
    let token = match bebok_llm::exchange_code(client_id, client_secret, code, redirect_uri).await {
        Ok(token) => token,
        Err(e) => {
            let msg = format!("GitHub token exchange: {e}");
            set_login(state, login_id, failed(&msg)).await;
            return Err(msg);
        }
    };
    finish_login(state, login_id, &token).await
}

/// Stores the token and marks the login `done`. The lock is held across the
/// config write, so a concurrent logout either wins (the login entry is gone,
/// no token saved) or runs after (the saved token is removed).
async fn finish_login(state: &AppState, login_id: &str, token: &str) -> Result<String, String> {
    let login = match fetch_login(token).await {
        Ok(login) => login,
        Err(error) => {
            set_login(state, login_id, failed(&error)).await;
            return Err(error);
        }
    };
    let db = state.store.config_db_path();
    {
        let mut logins = state.copilot_logins.lock().await;
        if !matches!(logins.get(login_id), Some(CopilotLoginState::Exchanging)) {
            // A logout ran while the token was in flight: drop it.
            return Err(CANCELLED.to_string());
        }
        if let Err(error) = write_copilot_key(&db, Some(token)) {
            let msg = format!("failed to save the token: {error}");
            logins.insert(login_id.to_string(), failed(&msg));
            return Err(msg);
        }
        logins.insert(
            login_id.to_string(),
            CopilotLoginState::Done {
                login: login.clone(),
            },
        );
    }
    state.store.reload_all_instances().await;
    publish_config_changed(state);
    Ok(login)
}

/// `GET https://api.github.com/user` -> the account's `login`.
async fn fetch_login(token: &str) -> Result<String, String> {
    let resp = reqwest::Client::new()
        .get("https://api.github.com/user")
        .bearer_auth(token)
        .header("accept", "application/vnd.github+json")
        .header("user-agent", format!("bebok/{}", env!("CARGO_PKG_VERSION")))
        .send()
        .await
        .map_err(|e| format!("GitHub user lookup failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub user lookup returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("GitHub user lookup: {e}"))?;
    v["login"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "GitHub user lookup: missing login".to_string())
}

/// Removes an unfinished login once its TTL has passed. Logins in `Exchanging`
/// are left alone; the exchange in flight settles them.
async fn expire_login_later(state: AppState, login_id: String, after: Duration) {
    tokio::time::sleep(after).await;
    let mut logins = state.copilot_logins.lock().await;
    if matches!(
        logins.get(&login_id),
        Some(CopilotLoginState::AwaitingCode { .. })
            | Some(CopilotLoginState::AwaitingDevice { .. })
    ) {
        logins.remove(&login_id);
    }
}

/// Small self-contained HTML answer for the browser. Every interpolated value
/// is escaped, so GitHub-supplied text cannot inject markup.
fn callback_page(status: StatusCode, message: &str) -> Response {
    let body = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>Bebok</title>\n</head>\n<body>\n<p>{}</p>\n</body>\n</html>\n",
        html_escape(message)
    );
    (status, Html(body)).into_response()
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// 32 random bytes as hex (two v4 UUIDs), used as the CSRF `state`.
fn new_oauth_state() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn failed(error: &str) -> CopilotLoginState {
    CopilotLoginState::Failed {
        error: error.to_string(),
    }
}

async fn login_snapshot(state: &AppState, id: &str) -> Option<CopilotLoginState> {
    state.copilot_logins.lock().await.get(id).cloned()
}

async fn set_login(state: &AppState, id: &str, next: CopilotLoginState) {
    if let Some(slot) = state.copilot_logins.lock().await.get_mut(id) {
        *slot = next;
    }
}

fn publish_config_changed(state: &AppState) {
    state
        .store
        .bus()
        .publish(Event::new("config.changed", "", ""));
}

/// The `copilot` entry of the global `providers` list, if any.
fn copilot_entry(db: &Path) -> Option<Value> {
    config::store::read_scope_at(db, config::GLOBAL_SCOPE)?
        .get("providers")?
        .as_array()?
        .iter()
        .find(|p| p["name"].as_str() == Some(COPILOT))
        .cloned()
}

/// A non-empty string under `providers[copilot].extra.<key>`, if set.
fn copilot_extra(db: &Path, key: &str) -> Option<String> {
    copilot_entry(db).and_then(|e| {
        e["extra"][key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// The GitHub OAuth App client id (user-configured).
fn copilot_client_id(db: &Path) -> Result<String, ApiError> {
    copilot_extra(db, CLIENT_ID_EXTRA).ok_or_else(|| {
        ApiError::bad_request(
            "GitHub Copilot: set providers[copilot].extra.oauth_client_id (GitHub OAuth App client ID) in global settings first",
        )
    })
}

/// The GitHub OAuth App client secret (user-configured, global scope only).
fn copilot_client_secret(db: &Path) -> Result<String, ApiError> {
    copilot_extra(db, CLIENT_SECRET_EXTRA).ok_or_else(|| {
        ApiError::bad_request(
            "GitHub Copilot: set providers[copilot].extra.oauth_client_secret (GitHub OAuth App client secret) in global settings first",
        )
    })
}

/// Client id and secret together.
fn copilot_credentials(db: &Path) -> Result<(String, String), ApiError> {
    Ok((copilot_client_id(db)?, copilot_client_secret(db)?))
}

/// The configured redirect URI, else this engine's own callback URL.
fn copilot_redirect_uri(db: &Path) -> String {
    copilot_extra(db, REDIRECT_URI_EXTRA).unwrap_or_else(|| match engine_base() {
        Some(base) => format!("{base}{CALLBACK_PATH}"),
        None => DEFAULT_REDIRECT_URI.to_string(),
    })
}

fn copilot_has_key(db: &Path) -> bool {
    copilot_entry(db)
        .and_then(|e| e["api_key"].as_str().map(|s| !s.trim().is_empty()))
        .unwrap_or(false)
}

/// Sets (`Some`) or removes (`None`) `api_key` on the copilot entry, keeping
/// every other provider and every other field of that entry. The whole
/// `providers` array is rewritten, since the config writer replaces top-level keys.
fn write_copilot_key(db: &Path, token: Option<&str>) -> Result<(), String> {
    let existing = config::store::read_scope_at(db, config::GLOBAL_SCOPE).unwrap_or_default();
    let mut providers: Vec<Value> = existing
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    match providers
        .iter_mut()
        .find(|p| p["name"].as_str() == Some(COPILOT))
    {
        Some(entry) => {
            if let Some(obj) = entry.as_object_mut() {
                match token {
                    Some(t) => {
                        obj.insert("api_key".to_string(), json!(t));
                    }
                    None => {
                        obj.remove("api_key");
                    }
                }
            }
        }
        None => {
            if let Some(t) = token {
                providers.push(json!({ "name": COPILOT, "api_key": t }));
            }
        }
    }
    config::write_global_delta_at(db, &json!({ "providers": providers }))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The payload must never leak credentials: it is a form descriptor.
    #[tokio::test]
    async fn catalog_endpoint_carries_no_secrets() {
        let Json(body) = provider_catalog().await;
        let raw = body.to_string();
        assert!(!raw.contains("api_key"));
        assert!(!raw.contains("apiKey"));
    }

    fn awaiting(oauth_state: &str, expires_at: u64) -> CopilotLoginState {
        CopilotLoginState::AwaitingCode {
            oauth_state: oauth_state.to_string(),
            redirect_uri: DEFAULT_REDIRECT_URI.to_string(),
            expires_at,
        }
    }

    #[test]
    fn claim_is_single_use() {
        let mut logins = HashMap::from([("l1".to_string(), awaiting("st", 1_000))]);
        assert!(claim_in(&mut logins, "l1", 10, Some("st")).is_ok());
        assert!(matches!(
            logins.get("l1"),
            Some(CopilotLoginState::Exchanging)
        ));
        assert_eq!(
            claim_in(&mut logins, "l1", 10, Some("st")).err(),
            Some(ClaimError::Unknown)
        );
    }

    #[test]
    fn unknown_login_is_refused() {
        let mut logins = HashMap::new();
        assert_eq!(
            claim_in(&mut logins, "nope", 10, None).err(),
            Some(ClaimError::Unknown)
        );
    }

    #[test]
    fn expired_login_is_refused_and_dropped() {
        let mut logins = HashMap::from([("l1".to_string(), awaiting("st", 100))]);
        assert_eq!(
            claim_in(&mut logins, "l1", 100, None).err(),
            Some(ClaimError::Expired)
        );
        assert!(!logins.contains_key("l1"));
    }

    #[test]
    fn mismatched_state_does_not_consume_the_login() {
        let mut logins = HashMap::from([("l1".to_string(), awaiting("st", 1_000))]);
        assert_eq!(
            claim_in(&mut logins, "l1", 10, Some("other")).err(),
            Some(ClaimError::StateMismatch)
        );
        assert!(claim_in(&mut logins, "l1", 10, Some("st")).is_ok());
    }

    #[test]
    fn callback_state_is_single_use() {
        let mut logins = HashMap::from([("l1".to_string(), awaiting("st", 1_000))]);
        let (id, _) = claim_by_state(&mut logins, "st", 10).unwrap();
        assert_eq!(id, "l1");
        assert_eq!(
            claim_by_state(&mut logins, "st", 10).err(),
            Some(ClaimError::Unknown)
        );
        assert_eq!(
            claim_by_state(&mut logins, "forged", 10).err(),
            Some(ClaimError::Unknown)
        );
    }

    #[test]
    fn pasted_input_yields_code_and_state() {
        assert_eq!(
            parse_pasted_code("  abc123 ").unwrap(),
            ("abc123".into(), None)
        );
        assert_eq!(
            parse_pasted_code(
                "http://127.0.0.1:8787/providers/copilot/callback?code=abc&state=st#x"
            )
            .unwrap(),
            ("abc".into(), Some("st".into()))
        );
        assert!(parse_pasted_code("   ").is_err());
        assert!(parse_pasted_code("http://127.0.0.1/cb?state=st").is_err());
    }

    #[test]
    fn pasted_github_error_is_surfaced() {
        let err =
            parse_pasted_code("http://127.0.0.1/cb?error=access_denied&state=st").unwrap_err();
        assert!(err.contains("access_denied"));
    }

    #[test]
    fn callback_page_escapes_interpolated_text() {
        let escaped = html_escape("<script>alert('x')</script> & \"q\"");
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('"'));
        assert!(escaped.contains("&lt;script&gt;"));
    }

    /// The token-store and logout round trip must keep other providers and the
    /// copilot entry's own fields (the client id) intact.
    #[test]
    fn token_store_and_logout_keep_other_config() {
        let base =
            std::env::temp_dir().join(format!("bebok-copilot-login-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let db = base.join("bebok.db");
        config::write_global_delta_at(
            &db,
            &json!({ "providers": [
                { "name": COPILOT, "extra": { CLIENT_ID_EXTRA: "Iv1.test" } },
                { "name": "openai", "api_key": "other-provider-key" }
            ] }),
        )
        .unwrap();

        write_copilot_key(&db, Some("gho_test-token")).unwrap();
        assert!(copilot_has_key(&db));
        let entry = copilot_entry(&db).unwrap();
        assert_eq!(entry["api_key"], "gho_test-token");
        assert_eq!(entry["extra"][CLIENT_ID_EXTRA], "Iv1.test");
        let providers = config::store::read_scope_at(&db, config::GLOBAL_SCOPE)
            .unwrap()
            .get("providers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap();
        assert_eq!(providers.len(), 2);
        assert_eq!(providers[1]["api_key"], "other-provider-key");

        write_copilot_key(&db, None).unwrap();
        assert!(!copilot_has_key(&db));
        let entry = copilot_entry(&db).unwrap();
        assert!(entry.get("api_key").is_none());
        assert_eq!(entry["extra"][CLIENT_ID_EXTRA], "Iv1.test");

        std::fs::remove_dir_all(&base).ok();
    }
}
