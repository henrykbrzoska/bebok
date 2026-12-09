//! GitHub Copilot as an OpenAI-compatible chat provider.
//!
//! The stored credential is a GitHub OAuth token (`gho_…`) obtained through the
//! classic web OAuth flow ([`authorize_url`] → browser → [`exchange_code`]).
//! Every chat or
//! model request first exchanges it for a short-lived Copilot token; the same
//! response names the account's API host, so the chat endpoint is resolved
//! per account instead of being hard-coded (the `spec.rs` endpoint is only the
//! fallback). Chat itself is delegated to [`OpenAiProvider`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde_json::Value;

use crate::{
    ChatRequest, LlmError, OpenAiProvider, Provider, ProviderSpec, StreamEvent, StreamResult,
    resolve_api_key,
};

const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
/// GitHub's OAuth authorize endpoint (web flow).
pub const AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";
/// Scopes: read the user's profile (to show "logged in as X") and Copilot itself.
pub const COPILOT_SCOPE: &str = "read:user copilot";
const TOKEN_EXCHANGE_URL: &str = "https://api.github.com/copilot_internal/v2/token";
const DEFAULT_API_BASE: &str = "https://api.githubcopilot.com";
/// Account info incl. `endpoints.api`; works for any token with Copilot access.
const USER_INFO_URL: &str = "https://api.github.com/copilot_internal/user";
/// How long a direct-mode entry (GitHub token + resolved host) stays cached.
const DIRECT_TTL_SECS: u64 = 1800;
/// Refresh a Copilot token this many seconds before it expires.
const REFRESH_MARGIN_SECS: u64 = 120;
const RELOGIN: &str = "GitHub Copilot: zaloguj się ponownie (token GitHub został odrzucony)";
const DEFAULT_EDITOR_VERSION: &str = "vscode/1.99.3";
const DEFAULT_INTEGRATION_ID: &str = "vscode-chat";

/// Builds the URL the user opens in their own browser. No secrets in it.
pub fn authorize_url(client_id: &str, redirect_uri: &str, state: &str) -> String {
    format!(
        "{AUTHORIZE_URL}?{}",
        form_encode(&[
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("scope", COPILOT_SCOPE),
            ("state", state),
        ])
    )
}

/// Exchanges an authorization `code` for a GitHub OAuth token (`gho_…`).
pub async fn exchange_code(
    client_id: &str,
    client_secret: &str,
    code: &str,
    redirect_uri: &str,
) -> Result<String, LlmError> {
    let resp = reqwest::Client::new()
        .post(ACCESS_TOKEN_URL)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("user-agent", bebok_version())
        .body(token_form(client_id, client_secret, code, redirect_uri))
        .send()
        .await
        .map_err(LlmError::Request)?;
    let v = read_json(resp).await?;
    if let Some(token) = v["access_token"].as_str() {
        return Ok(token.to_string());
    }
    tracing::warn!(
        client_id_prefix = %client_id.chars().take(4).collect::<String>(),
        error = %v["error"].as_str().unwrap_or(""),
        error_description = %v["error_description"].as_str().unwrap_or(""),
        error_uri = %v["error_uri"].as_str().unwrap_or(""),
        "GitHub OAuth code exchange failed",
    );
    Err(map_oauth_error(&v))
}

/// Form body for the authorization-code exchange. Kept separate so the
/// encoding can be tested without network access.
fn token_form(client_id: &str, client_secret: &str, code: &str, redirect_uri: &str) -> String {
    form_encode(&[
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("code", code),
        ("redirect_uri", redirect_uri),
    ])
}

/// Maps a GitHub OAuth error body (HTTP 200 with an `error` field) to a
/// user-facing error. Pure, so it is unit-tested without calling GitHub.
fn map_oauth_error(v: &Value) -> LlmError {
    let error = v["error"].as_str().unwrap_or("");
    let desc = v["error_description"].as_str().unwrap_or("");
    let hint = match error {
        "bad_verification_code" => {
            "the authorization code is invalid, already used or expired; start the login again"
        }
        "redirect_uri_mismatch" => {
            "the redirect URI does not match the callback URL of the GitHub OAuth App"
        }
        "incorrect_client_credentials" => "the OAuth client ID or client secret is wrong",
        "access_denied" => "the authorisation was refused",
        _ => "",
    };
    let detail = if !hint.is_empty() {
        format!("{error}: {hint}")
    } else if desc.is_empty() {
        if error.is_empty() {
            "unknown error".to_string()
        } else {
            error.to_string()
        }
    } else if error.is_empty() {
        desc.to_string()
    } else {
        format!("{error}: {desc}")
    };
    LlmError::Provider(format!("GitHub OAuth: {detail}"))
}

// Device-flow helpers: no route calls them yet, so each is allowed to be unused
// until the login route is wired up.
/// GitHub's device-code endpoint (device flow: no client secret, no redirect).
#[allow(dead_code)]
pub const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
/// VS Code's public OAuth App client id. Device flow needs no secret, so this
/// works out of the box; a config value (`oauth_client_id`) overrides it.
#[allow(dead_code)]
pub const DEFAULT_DEVICE_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
#[allow(dead_code)]
const DEFAULT_DEVICE_EXPIRES_IN: u64 = 900;
#[allow(dead_code)]
const DEFAULT_DEVICE_INTERVAL_SECS: u64 = 5;

/// Response of `POST /login/device/code`: what the user must enter, where.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval_secs: u64,
}

/// Outcome of one `POST /login/oauth/access_token` poll in the device flow.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePoll {
    Granted(String),
    Pending,
    SlowDown,
    Denied(String),
    Expired,
}

/// Starts the device flow: returns the user code and verification URL.
#[allow(dead_code)]
pub async fn device_start(client_id: &str) -> Result<DeviceStart, LlmError> {
    let resp = reqwest::Client::new()
        .post(DEVICE_CODE_URL)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("user-agent", bebok_version())
        .body(form_encode(&[
            ("client_id", client_id),
            ("scope", COPILOT_SCOPE),
        ]))
        .send()
        .await
        .map_err(LlmError::Request)?;
    let v = read_json(resp).await?;
    parse_device_start(&v)
}

/// Parses the device-code response. Pure, so it is unit-tested offline.
#[allow(dead_code)]
fn parse_device_start(v: &Value) -> Result<DeviceStart, LlmError> {
    if v["error"].as_str().is_some() {
        return Err(map_oauth_error(v));
    }
    Ok(DeviceStart {
        device_code: str_field(v, "device_code")?,
        user_code: str_field(v, "user_code")?,
        verification_uri: str_field(v, "verification_uri")?,
        verification_uri_complete: v["verification_uri_complete"].as_str().map(str::to_string),
        expires_in: v["expires_in"]
            .as_u64()
            .unwrap_or(DEFAULT_DEVICE_EXPIRES_IN),
        interval_secs: v["interval"]
            .as_u64()
            .unwrap_or(DEFAULT_DEVICE_INTERVAL_SECS),
    })
}

/// Polls once for the device-flow token. The caller sleeps `interval_secs`
/// between polls (longer after [`DevicePoll::SlowDown`]).
#[allow(dead_code)]
pub async fn device_poll_once(client_id: &str, device_code: &str) -> Result<DevicePoll, LlmError> {
    let resp = reqwest::Client::new()
        .post(ACCESS_TOKEN_URL)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("user-agent", bebok_version())
        .body(form_encode(&[
            ("client_id", client_id),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ]))
        .send()
        .await
        .map_err(LlmError::Request)?;
    let v = read_json(resp).await?;
    map_device_poll(&v)
}

/// Maps a device-flow poll body to its outcome. Pure, so it is unit-tested.
#[allow(dead_code)]
fn map_device_poll(v: &Value) -> Result<DevicePoll, LlmError> {
    if let Some(token) = v["access_token"].as_str() {
        return Ok(DevicePoll::Granted(token.to_string()));
    }
    match v["error"].as_str().unwrap_or("") {
        "authorization_pending" => Ok(DevicePoll::Pending),
        "slow_down" => Ok(DevicePoll::SlowDown),
        "expired_token" => Ok(DevicePoll::Expired),
        "access_denied" => {
            let desc = v["error_description"].as_str().unwrap_or("").trim();
            Ok(DevicePoll::Denied(if desc.is_empty() {
                "the authorisation was refused".to_string()
            } else {
                desc.to_string()
            }))
        }
        _ => Err(map_oauth_error(v)),
    }
}

#[derive(Debug, Clone)]
struct CopilotToken {
    token: String,
    expires_at: u64,
    api_base: String,
}

/// Copilot tokens keyed by the blake3 hash of the GitHub token, so the raw
/// `gho_` value is never kept as a map key.
static TOKENS: OnceLock<Mutex<HashMap<String, CopilotToken>>> = OnceLock::new();

async fn copilot_token(gho: &str, editor_version: &str) -> Result<CopilotToken, LlmError> {
    let key = blake3::hash(gho.as_bytes()).to_hex().to_string();
    let cache = TOKENS.get_or_init(|| Mutex::new(HashMap::new()));
    let now = unix_now();
    let cached = cache.lock().ok().and_then(|m| m.get(&key).cloned());
    if let Some(hit) = cached.filter(|t| t.expires_at > now + REFRESH_MARGIN_SECS) {
        return Ok(hit);
    }
    let fresh = exchange(gho, editor_version, now).await?;
    if let Ok(mut map) = cache.lock() {
        map.insert(key, fresh.clone());
    }
    Ok(fresh)
}

async fn exchange(gho: &str, editor_version: &str, now: u64) -> Result<CopilotToken, LlmError> {
    let resp = reqwest::Client::new()
        .get(TOKEN_EXCHANGE_URL)
        .header("authorization", format!("token {gho}"))
        .header("accept", "application/json")
        .header("user-agent", bebok_version())
        .header("editor-version", editor_version)
        .send()
        .await
        .map_err(LlmError::Request)?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(relogin());
    }
    if uses_direct_token(resp.status()) {
        // The internal exchange only serves tokens of GitHub's own OAuth
        // clients; a token from the user's OAuth App gets 403 here, but
        // the Copilot API accepts it directly as a Bearer token.
        return direct(gho, now).await;
    }
    let v = read_json(resp).await?;
    Ok(CopilotToken {
        token: str_field(&v, "token")?,
        expires_at: v["expires_at"].as_u64().unwrap_or(now + 300),
        api_base: api_base_of(&v),
    })
}

/// Exchange statuses that mean "use the GitHub token directly".
fn uses_direct_token(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
    )
}

/// Direct mode: the GitHub token itself is the Bearer credential; the
/// account's API host comes from `copilot_internal/user` (default on failure).
async fn direct(gho: &str, now: u64) -> Result<CopilotToken, LlmError> {
    let resp = reqwest::Client::new()
        .get(USER_INFO_URL)
        .header("authorization", format!("token {gho}"))
        .header("accept", "application/json")
        .header("user-agent", bebok_version())
        .send()
        .await
        .map_err(LlmError::Request)?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(relogin());
    }
    let api_base = match read_json(resp).await {
        Ok(v) => api_base_of(&v),
        Err(e) => {
            tracing::warn!(error = %e, "copilot_internal/user failed; using default API host");
            DEFAULT_API_BASE.to_string()
        }
    };
    Ok(CopilotToken {
        token: gho.to_string(),
        expires_at: now + DIRECT_TTL_SECS,
        api_base,
    })
}

fn api_base_of(v: &Value) -> String {
    v["endpoints"]["api"]
        .as_str()
        .unwrap_or(DEFAULT_API_BASE)
        .trim_end_matches('/')
        .to_string()
}

/// Chat provider for `copilot/<model>`.
pub struct CopilotProvider {
    gho: String,
    editor_version: String,
    integration_id: String,
}

impl CopilotProvider {
    fn headers(&self, initiator: &str) -> Vec<(String, String)> {
        vec![
            ("Editor-Version".into(), self.editor_version.clone()),
            ("Editor-Plugin-Version".into(), bebok_version()),
            ("Copilot-Integration-Id".into(), self.integration_id.clone()),
            ("Openai-Intent".into(), "conversation-agent".into()),
            ("X-Initiator".into(), initiator.to_string()),
            ("User-Agent".into(), bebok_version()),
        ]
    }
}

#[async_trait]
impl Provider for CopilotProvider {
    fn name(&self) -> &str {
        "copilot"
    }

    async fn stream(
        &self,
        req: ChatRequest,
    ) -> StreamResult<BoxStream<'static, StreamResult<StreamEvent>>> {
        if self.gho.is_empty() {
            return Err(relogin());
        }
        let token = copilot_token(&self.gho, &self.editor_version).await?;
        // Copilot bills a turn as "user" unless it continues after a tool call.
        let initiator = if req
            .messages
            .last()
            .is_some_and(|m| !m.tool_results.is_empty())
        {
            "agent"
        } else {
            "user"
        };
        let inner = OpenAiProvider::new(
            Some(token.token),
            format!("{}/chat/completions", token.api_base),
        )
        .with_headers(self.headers(initiator));
        inner.stream(req).await
    }
}

/// Builds the Copilot chat provider from its spec and resolved GitHub token.
/// A missing token is reported at request time as an auth error.
pub(crate) fn build(
    spec: &ProviderSpec,
    api_key: Option<String>,
) -> Result<Arc<dyn Provider>, String> {
    Ok(Arc::new(CopilotProvider {
        gho: api_key.filter(|k| !k.trim().is_empty()).unwrap_or_default(),
        editor_version: extra_str(spec, "editor_version", DEFAULT_EDITOR_VERSION),
        integration_id: extra_str(spec, "integration_id", DEFAULT_INTEGRATION_ID),
    }))
}

/// Lists chat-capable models the account can pick (`model_picker_enabled`).
pub(crate) async fn list_models(spec: &ProviderSpec) -> Result<Vec<String>, LlmError> {
    let gho = resolve_api_key(spec).unwrap_or_default();
    if gho.is_empty() {
        return Err(relogin());
    }
    let editor_version = extra_str(spec, "editor_version", DEFAULT_EDITOR_VERSION);
    let integration_id = extra_str(spec, "integration_id", DEFAULT_INTEGRATION_ID);
    let token = copilot_token(&gho, &editor_version).await?;
    let resp = reqwest::Client::new()
        .get(format!("{}/models", token.api_base))
        .header("authorization", format!("Bearer {}", token.token))
        .header("accept", "application/json")
        .header("user-agent", bebok_version())
        .header("editor-version", editor_version)
        .header("editor-plugin-version", bebok_version())
        .header("copilot-integration-id", integration_id)
        .header("openai-intent", "conversation-agent")
        .send()
        .await
        .map_err(LlmError::Request)?;
    let v = read_json(resp).await?;
    Ok(chat_model_ids(&v))
}

/// Chat-capable model ids from a `/models` payload, one per family.
///
/// `model_picker_enabled` is a UI hint for the official client's picker, not
/// an entitlement flag: an individual/free plan reports *every* chat model
/// with it `false`, and filtering on it returned an empty list even though
/// all of those models answer. So the flag only orders the result — the
/// filter is `capabilities.type == "chat"`. Dated snapshots collapse into
/// their undated alias (`gpt-4o-mini` over `gpt-4o-mini-2024-07-18`).
fn chat_model_ids(v: &Value) -> Vec<String> {
    let mut rows: Vec<(bool, String, String)> = Vec::new();
    for m in v["data"].as_array().into_iter().flatten() {
        let caps = &m["capabilities"];
        if caps["type"].as_str() != Some("chat") {
            continue;
        }
        let Some(id) = m["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let family = caps["family"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let picker = m["model_picker_enabled"].as_bool() == Some(true);
        rows.push((picker, family, id.to_string()));
    }
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| is_dated_snapshot(&a.2).cmp(&is_dated_snapshot(&b.2)))
            .then_with(|| a.2.len().cmp(&b.2.len()))
            .then_with(|| a.2.cmp(&b.2))
    });
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter(|(_, family, _)| seen.insert(family.clone()))
        .map(|(_, _, id)| id)
        .collect()
}

/// True for a `-YYYY-MM-DD` snapshot suffix.
fn is_dated_snapshot(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() >= 11 && b[b.len() - 11] == b'-' && b[b.len() - 6] == b'-' && b[b.len() - 3] == b'-'
}

fn relogin() -> LlmError {
    LlmError::Http {
        status: 401,
        body: RELOGIN.to_string(),
        retry_after: None,
    }
}

async fn read_json(resp: reqwest::Response) -> Result<Value, LlmError> {
    let status = resp.status();
    let retry_after = crate::provider::retry_after_from_headers(resp.headers());
    let body = resp.text().await.map_err(LlmError::Request)?;
    if !status.is_success() {
        return Err(LlmError::Http {
            status: status.as_u16(),
            body,
            retry_after,
        });
    }
    serde_json::from_str(&body).map_err(|e| LlmError::Parse(e.to_string()))
}

fn str_field(v: &Value, key: &str) -> Result<String, LlmError> {
    v[key]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| LlmError::Parse(format!("missing field `{key}`")))
}

fn extra_str(spec: &ProviderSpec, key: &str, default: &str) -> String {
    spec.extra
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

fn bebok_version() -> String {
    format!("bebok/{}", env!("CARGO_PKG_VERSION"))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `application/x-www-form-urlencoded` body (reqwest here has no `form` feature).
fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inverse of `percent_encode` for the test round-trip.
    fn percent_decode(input: &str) -> String {
        let bytes = input.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(b'?'));
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap_or_default()
    }

    #[test]
    fn form_encoding_escapes_reserved_bytes() {
        assert_eq!(
            form_encode(&[("scope", "read:user"), ("a b", "x&y=z")]),
            "scope=read%3Auser&a%20b=x%26y%3Dz"
        );
    }

    #[test]
    fn authorize_url_is_exact_and_secret_free() {
        let url = authorize_url(
            "Iv1.abc",
            "http://127.0.0.1:8787/providers/copilot/callback",
            "s-1_2",
        );
        assert_eq!(
            url,
            concat!(
                "https://github.com/login/oauth/authorize?client_id=Iv1.abc",
                "&redirect_uri=http%3A%2F%2F127.0.0.1%3A8787%2Fproviders%2Fcopilot%2Fcallback",
                "&scope=read%3Auser%20copilot&state=s-1_2",
            )
        );
        assert!(!url.contains("secret"));
    }

    #[test]
    fn token_form_round_trips_reserved_characters() {
        let inputs = [
            ("client_id", "Iv1.a+b"),
            ("client_secret", "s3cr&et=x/y z%"),
            ("code", "c0de?#;:@"),
            ("redirect_uri", "http://127.0.0.1:8787/cb?x=1&y=2"),
        ];
        let body = token_form(inputs[0].1, inputs[1].1, inputs[2].1, inputs[3].1);
        let decoded: Vec<(String, String)> = body
            .split('&')
            .map(|pair| {
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                (percent_decode(k), percent_decode(v))
            })
            .collect();
        let expected: Vec<(String, String)> = inputs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn oauth_errors_map_to_user_facing_messages() {
        let cases = [
            ("bad_verification_code", "start the login again"),
            ("redirect_uri_mismatch", "callback URL"),
            ("incorrect_client_credentials", "client secret is wrong"),
            ("access_denied", "refused"),
        ];
        for (code, needle) in cases {
            let v = serde_json::json!({ "error": code, "error_description": "x" });
            match map_oauth_error(&v) {
                LlmError::Provider(msg) => {
                    assert!(msg.starts_with("GitHub OAuth: "), "{msg}");
                    assert!(msg.contains(code), "{msg}");
                    assert!(msg.contains(needle), "{msg}");
                }
                other => panic!("unexpected error variant: {other:?}"),
            }
        }
    }

    #[test]
    fn oauth_unknown_error_keeps_detail() {
        let v = serde_json::json!({ "error": "weird", "error_description": "boom" });
        match map_oauth_error(&v) {
            LlmError::Provider(msg) => assert_eq!(msg, "GitHub OAuth: weird: boom"),
            other => panic!("unexpected error variant: {other:?}"),
        }
        match map_oauth_error(&serde_json::json!({})) {
            LlmError::Provider(msg) => assert_eq!(msg, "GitHub OAuth: unknown error"),
            other => panic!("unexpected error variant: {other:?}"),
        }
    }

    #[test]
    fn device_poll_maps_pending_and_terminal_states() {
        let p = |v: Value| map_device_poll(&v).unwrap();
        assert_eq!(
            p(serde_json::json!({ "access_token": "gho_x", "token_type": "bearer" })),
            DevicePoll::Granted("gho_x".into())
        );
        assert_eq!(
            p(serde_json::json!({ "error": "authorization_pending" })),
            DevicePoll::Pending
        );
        assert_eq!(
            p(serde_json::json!({ "error": "slow_down" })),
            DevicePoll::SlowDown
        );
        assert_eq!(
            p(serde_json::json!({ "error": "expired_token" })),
            DevicePoll::Expired
        );
        assert_eq!(
            p(serde_json::json!({ "error": "access_denied", "error_description": "nope" })),
            DevicePoll::Denied("nope".into())
        );
        assert_eq!(
            p(serde_json::json!({ "error": "access_denied" })),
            DevicePoll::Denied("the authorisation was refused".into())
        );
    }

    #[test]
    fn device_poll_unknown_error_is_an_oauth_error() {
        let v = serde_json::json!({ "error": "unsupported_grant_type" });
        match map_device_poll(&v) {
            Err(LlmError::Provider(msg)) => assert_eq!(msg, "GitHub OAuth: unsupported_grant_type"),
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn device_start_applies_defaults_for_missing_timing() {
        let v = serde_json::json!({
            "device_code": "dc",
            "user_code": "WDJB-MJHT",
            "verification_uri": "https://github.com/login/device",
        });
        let s = parse_device_start(&v).unwrap();
        assert_eq!(s.device_code, "dc");
        assert_eq!(s.user_code, "WDJB-MJHT");
        assert_eq!(s.verification_uri, "https://github.com/login/device");
        assert_eq!(s.verification_uri_complete, None);
        assert_eq!(s.expires_in, 900);
        assert_eq!(s.interval_secs, 5);
    }

    #[test]
    fn device_start_reads_all_fields_when_present() {
        let v = serde_json::json!({
            "device_code": "dc",
            "user_code": "UC",
            "verification_uri": "https://github.com/login/device",
            "verification_uri_complete": "https://github.com/login/device?user_code=UC",
            "expires_in": 600,
            "interval": 10,
        });
        let s = parse_device_start(&v).unwrap();
        assert_eq!(
            s.verification_uri_complete.as_deref(),
            Some("https://github.com/login/device?user_code=UC")
        );
        assert_eq!(s.expires_in, 600);
        assert_eq!(s.interval_secs, 10);
    }

    #[test]
    fn device_start_surfaces_oauth_error_body() {
        let v = serde_json::json!({ "error": "incorrect_client_credentials" });
        assert!(parse_device_start(&v).is_err());
    }

    #[test]
    fn forbidden_exchange_falls_back_to_direct_token() {
        assert!(uses_direct_token(reqwest::StatusCode::FORBIDDEN));
        assert!(uses_direct_token(reqwest::StatusCode::NOT_FOUND));
        assert!(!uses_direct_token(reqwest::StatusCode::OK));
        assert!(!uses_direct_token(reqwest::StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn api_base_reads_endpoints_or_defaults() {
        let v = serde_json::json!({
            "endpoints": { "api": "https://api.individual.githubcopilot.com/" }
        });
        assert_eq!(api_base_of(&v), "https://api.individual.githubcopilot.com");
        assert_eq!(api_base_of(&serde_json::json!({})), DEFAULT_API_BASE);
    }

    #[test]
    fn chat_models_ignore_the_picker_flag_but_prefer_it() {
        // Shape taken from a live `api.*.githubcopilot.com/models` response on
        // an individual plan: every chat model reports picker=false.
        let payload = serde_json::json!({ "data": [
            { "id": "gpt-4o-mini-2024-07-18", "model_picker_enabled": false,
              "capabilities": { "type": "chat", "family": "gpt-4o-mini" } },
            { "id": "gpt-4o-mini", "model_picker_enabled": false,
              "capabilities": { "type": "chat", "family": "gpt-4o-mini" } },
            { "id": "gpt-4o", "model_picker_enabled": false,
              "capabilities": { "type": "chat", "family": "gpt-4o" } },
            { "id": "text-embedding-3-small", "model_picker_enabled": false,
              "capabilities": { "type": "embeddings", "family": "text-embedding-3-small" } },
            { "id": "picker-model", "model_picker_enabled": true,
              "capabilities": { "type": "chat", "family": "picker-model" } }
        ]});
        let ids = chat_model_ids(&payload);
        // Non-chat models are dropped, and no family is listed twice.
        assert!(!ids.iter().any(|m| m.contains("embedding")));
        assert_eq!(ids.iter().filter(|m| *m == "gpt-4o-mini").count(), 1);
        assert!(!ids.contains(&"gpt-4o-mini-2024-07-18".to_string()));
        // The picker-visible model still sorts first.
        assert_eq!(ids.first().map(String::as_str), Some("picker-model"));
        assert!(ids.contains(&"gpt-4o".to_string()));
    }

    #[test]
    fn dated_snapshots_are_recognised() {
        assert!(is_dated_snapshot("gpt-4o-2024-11-20"));
        assert!(!is_dated_snapshot("gpt-4o"));
        assert!(!is_dated_snapshot("gpt-3.5-turbo"));
    }

    #[test]
    fn extra_defaults_apply_when_blank() {
        let mut spec = crate::builtin_provider_specs()
            .into_iter()
            .find(|s| s.name == "copilot")
            .unwrap();
        spec.extra
            .insert("integration_id".into(), Value::String("  ".into()));
        assert_eq!(
            extra_str(&spec, "integration_id", DEFAULT_INTEGRATION_ID),
            DEFAULT_INTEGRATION_ID
        );
    }
}
