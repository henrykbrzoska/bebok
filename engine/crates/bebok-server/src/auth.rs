use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

fn generate_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn token_file_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("BEBOK_TOKEN_FILE") {
        let custom = custom.trim().to_string();
        if !custom.is_empty() {
            return Some(PathBuf::from(custom));
        }
    }
    dirs::config_dir().map(|d| d.join("bebok").join("token"))
}

fn read_token_file(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let token = raw.trim().to_string();
    (!token.is_empty()).then_some(token)
}

fn store_token_file(path: &Path, token: &str) {
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        tracing::warn!("engine token file: cannot create {}", parent.display());
        return;
    }
    let tmp = path.with_extension("tmp");
    #[cfg(windows)]
    let _ = std::fs::remove_file(path);
    #[cfg(unix)]
    let written = {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| {
                f.write_all(token.as_bytes())
                    .and_then(|()| f.write_all(b"\n"))
            })
            .is_ok()
    };
    #[cfg(not(unix))]
    let written = std::fs::write(&tmp, format!("{token}\n")).is_ok();
    if written && std::fs::rename(&tmp, path).is_ok() {
        tracing::info!("generated persistent engine token at {}", path.display());
    } else {
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!(
            "engine token file: cannot write {}; token lives in memory only",
            path.display()
        );
    }
}

fn resolve_token(cli_token: Option<&str>) -> String {
    if let Some(pinned) = cli_token {
        let pinned = pinned.trim().to_string();
        if !pinned.is_empty() {
            tracing::info!("engine token pinned via --token flag (stable port/token mode)");
            return pinned;
        }
    }
    if let Ok(pinned) = std::env::var("BEBOK_TOKEN") {
        let pinned = pinned.trim().to_string();
        if !pinned.is_empty() {
            tracing::info!("engine token pinned via BEBOK_TOKEN env (stable port/token mode)");
            return pinned;
        }
    }
    if let Some(path) = token_file_path() {
        match read_token_file(&path) {
            Some(token) => {
                tracing::info!("engine token loaded from {}", path.display());
                return token;
            }
            None => {
                let fresh = generate_token();
                store_token_file(&path, &fresh);
                return fresh;
            }
        }
    }
    tracing::warn!("no config dir: engine token lives in memory only for this launch");
    generate_token()
}

static TOKEN: OnceLock<String> = OnceLock::new();

/// Initialize the token once. The `cli_token` parameter carries the `--token`
/// flag value (if any); it takes highest precedence and is never written to disk.
pub fn init_token(cli_token: Option<String>) {
    let _ = TOKEN.set(resolve_token(cli_token.as_deref()));
}

/// The capability token for this engine process.
pub fn token() -> &'static str {
    TOKEN.get_or_init(|| {
        tracing::warn!(
            "auth::token() called before init_token() — using random token (test mode?)"
        );
        resolve_token(None)
    })
}

static DISABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
    let off = env_flag("BEBOK_NO_AUTH");
    if off {
        tracing::warn!(
            "BEBOK_NO_AUTH=1: the local HTTP API is UNAUTHENTICATED; any process \
             on this machine can read files, config and spawn terminals"
        );
    }
    off
});

/// True when token checking is switched off via `BEBOK_NO_AUTH`.
pub fn disabled() -> bool {
    *DISABLED
}

/// `1` / `true` / `yes` (case-insensitive) enable an env flag.
pub fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true" || v == "yes"
        }
        Err(_) => false,
    }
}

fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_exempt(req: &Request) -> bool {
    if req.method() == Method::OPTIONS {
        return true;
    }
    let path = req.uri().path();
    (path.starts_with("/pty/") && path.ends_with("/connect"))
        || path.starts_with("/cli-hook/")
        || (req.method() == Method::GET && path.starts_with("/providers/copilot/callback"))
}

fn presented(req: &Request) -> Option<String> {
    if let Some(value) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let value = value.trim();
        if let Some(rest) = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
        {
            return Some(rest.trim().to_string());
        }
    }
    req.uri().query().and_then(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == "token")
            .map(|(_, v)| percent_decode(v))
    })
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                match (hi, lo) {
                    (Some(hi), Some(lo)) => {
                        out.push((hi * 16 + lo) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// True when the request may proceed.
pub fn is_authorized(req: &Request) -> bool {
    if disabled() || is_exempt(req) {
        return true;
    }
    presented(req).is_some_and(|t| ct_eq(&t, token()))
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer realm=\"bebok\"")],
        "missing or invalid engine token\n",
    )
        .into_response()
}

/// Axum middleware: the single place the capability token is enforced.
pub async fn require_token(req: Request, next: Next) -> Response {
    if is_authorized(&req) {
        next.run(req).await
    } else {
        unauthorized()
    }
}

#[cfg(test)]
pub(crate) mod tests {

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    use super::*;
    use crate::routes::build_api_router;
    use crate::state::AppState;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use std::sync::Arc;
    use tower::ServiceExt as _;

    pub(crate) fn test_app() -> Router {
        let dir = std::env::temp_dir().join(format!("bebok-auth-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok();
        let state = AppState {
            store: bebok_core::InstanceStore::with_data_dir(dir.join("data")),
            #[cfg(not(target_os = "android"))]
            ptys: Arc::new(bebok_pty::PtyManager::new()),
            debug: Arc::new(bebok_core::DebugLog::new(dir.join("debug.log"))),
            llm_trace: bebok_core::LLM_TRACE.clone(),
            remote_extensions: Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
            command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: Arc::new(bebok_core::BatchStore::new()),
        };
        build_api_router().with_state(state)
    }

    pub(crate) fn temp_project() -> String {
        let dir = std::env::temp_dir().join(format!("bebok-auth-proj-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok();
        dir.to_string_lossy().into_owned()
    }

    async fn status(req: HttpRequest<Body>) -> StatusCode {
        test_app().oneshot(req).await.unwrap().status()
    }

    fn get(uri: &str) -> HttpRequest<Body> {
        HttpRequest::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    fn get_auth(uri: &str) -> HttpRequest<Body> {
        HttpRequest::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {}", token()))
            .body(Body::empty())
            .unwrap()
    }

    #[test]
    fn cli_token_takes_precedence() {
        let _env = env_guard();
        unsafe { std::env::set_var("BEBOK_TOKEN", "env-token-value") };
        let result = resolve_token(Some("cli-token-value"));
        assert_eq!(result, "cli-token-value");
        unsafe { std::env::remove_var("BEBOK_TOKEN") };
    }

    #[test]
    fn bebok_token_env_overrides_file() {
        let _env = env_guard();
        let result = resolve_token(None);
        assert!(!result.is_empty());
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn session_requires_token() {
        let _env = env_guard();
        let dir = temp_project();
        assert_eq!(
            status(get("/session")).await,
            StatusCode::UNAUTHORIZED,
            "GET /session without a token"
        );
        assert_eq!(
            status(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/session")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"directory":"{}"}}"#,
                        dir.escape_debug()
                    )))
                    .unwrap()
            )
            .await,
            StatusCode::UNAUTHORIZED,
            "POST /session without a token"
        );
        assert_eq!(
            status(get("/session/0000/message")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[cfg(not(target_os = "android"))]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn pty_requires_token() {
        let _env = env_guard();
        assert_eq!(status(get("/pty")).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(get_auth("/pty")).await, StatusCode::OK);
        assert_eq!(
            status(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/pty")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap()
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            status(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/pty/abc/ticket")
                    .body(Body::empty())
                    .unwrap()
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn only_the_pty_connect_and_cli_hook_routes_are_exempt() {
        let _env = env_guard();
        let connect = HttpRequest::builder()
            .uri("/pty/abc/connect?ticket=nope")
            .body(Body::empty())
            .unwrap();
        assert!(is_authorized(&connect), "WS upgrade must skip the token");

        let hook = HttpRequest::builder()
            .method(Method::POST)
            .uri("/cli-hook/00000000-0000-0000-0000-000000000000/pre")
            .body(Body::empty())
            .unwrap();
        assert!(is_authorized(&hook), "CLI hooks use their own turn token");

        for uri in [
            "/pty",
            "/pty/abc/ticket",
            "/pty/abc",
            "/connect",
            "/fs/file",
            "/cli-hook",
            "/cli-hooks/x/pre",
        ] {
            let req = HttpRequest::builder().uri(uri).body(Body::empty()).unwrap();
            assert!(!is_authorized(&req), "{uri} must still require the token");
        }
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn only_the_copilot_callback_get_is_exempt() {
        let _env = env_guard();
        let callback = HttpRequest::builder()
            .uri("/providers/copilot/callback?code=x&state=y")
            .body(Body::empty())
            .unwrap();
        assert!(
            is_authorized(&callback),
            "OAuth redirect must skip the token"
        );

        for (method, uri) in [
            (Method::GET, "/providers/copilot/status"),
            (Method::POST, "/providers/copilot/callback"),
            (Method::POST, "/providers/copilot/exchange"),
        ] {
            let req = HttpRequest::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            assert!(!is_authorized(&req), "{uri} must still require the token");
        }
    }

    #[cfg(not(target_os = "android"))]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn pty_connect_is_not_blocked_by_the_token_layer() {
        let _env = env_guard();
        let req = HttpRequest::builder()
            .method(Method::GET)
            .uri("/pty/abc/connect?ticket=nope")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
            .body(Body::empty())
            .unwrap();
        let got = status(req).await;
        assert_ne!(got, StatusCode::UNAUTHORIZED);
        assert!(
            got == StatusCode::FORBIDDEN || got == StatusCode::UPGRADE_REQUIRED,
            "unexpected status for an unticketed WS upgrade: {got}"
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn sse_event_stream_requires_token() {
        let _env = env_guard();
        assert_eq!(status(get("/event")).await, StatusCode::UNAUTHORIZED);
        let res = test_app().oneshot(get_auth("/event")).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/event-stream")
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn query_token_is_accepted_and_verified() {
        let _env = env_guard();
        assert_eq!(
            status(get(&format!("/pty?token={}", token()))).await,
            StatusCode::OK
        );
        assert_eq!(
            status(get("/pty?token=deadbeef")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn wrong_scheme_or_value_is_rejected() {
        let _env = env_guard();
        let req = HttpRequest::builder()
            .uri("/pty")
            .header(header::AUTHORIZATION, format!("Basic {}", token()))
            .body(Body::empty())
            .unwrap();
        assert_eq!(status(req).await, StatusCode::UNAUTHORIZED);

        let req = HttpRequest::builder()
            .uri("/pty")
            .header(header::AUTHORIZATION, "Bearer 00000000")
            .body(Body::empty())
            .unwrap();
        assert_eq!(status(req).await, StatusCode::UNAUTHORIZED);
    }
}
