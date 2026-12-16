use std::time::SystemTime;

use axum::extract::{Json, Path, Query, State};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::error::ApiError;
use crate::state::{AppState, CommandRegistry, QueuedCommand, RemoteExtension, WaiterHandle};

const STALE_THRESHOLD_SECS: i64 = 90;

/// Query parameters for extension registration.
#[derive(Debug, Deserialize)]
pub struct RegisterQuery {
    #[serde(default)]
    pub port: String,
    pub session_id: String,
    #[serde(default)]
    pub directory: String,
}

/// Query parameters for heartbeat.
#[derive(Debug, Deserialize)]
pub struct HeartbeatQuery {
    pub session_id: String,
    #[allow(dead_code)]
    pub directory: Option<String>,
}

/// Query parameters for remote command forwarding.
#[derive(Debug, Deserialize)]
pub struct RemoteQuery {
    pub session_id: String,
    pub directory: Option<String>,
}

/// Query parameters for the long-poll pending endpoint.
#[derive(Debug, Deserialize)]
pub struct PendingQuery {
    pub session_id: Option<String>,
}

/// Query parameters for status endpoint.
#[derive(Debug, Deserialize)]
pub struct StatusQuery {
    pub session_id: Option<String>,
    pub directory: Option<String>,
}

/// Result payload posted back by the extension.
#[derive(Debug, Deserialize)]
pub struct ResultBody {
    pub id: String,
    pub session_id: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
}

/// Response body for register and heartbeat.
#[derive(Debug, Serialize)]
pub struct OkResponse {
    pub ok: bool,
}

impl IntoResponse for OkResponse {
    fn into_response(self) -> axum::response::Response {
        axum::Json(json!({"ok": self.ok})).into_response()
    }
}

/// Extension info for status response.
#[derive(Debug, Serialize)]
pub struct ExtensionInfo {
    pub session_id: String,
    pub directory: String,
    pub last_seen: i64,
    pub last_seen_age_secs: i64,
}

/// Response for status endpoint.
#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub ok: bool,
    pub extensions: Vec<ExtensionInfo>,
    pub queue: std::collections::HashMap<String, usize>,
}

struct WaiterGuard {
    command_id: String,
    queue: std::sync::Arc<tokio::sync::Mutex<CommandRegistry>>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let queue = self.queue.clone();
        let cmd_id = self.command_id.clone();
        tokio::spawn(async move {
            queue.lock().await.waiters.remove(&cmd_id);
        });
    }
}

fn now_secs() -> Result<i64, ApiError> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .map_err(|e| ApiError::internal(format!("get timestamp: {e}")))
}

/// Register a remote browser extension.
pub async fn register(
    State(state): State<AppState>,
    Query(query): Query<RegisterQuery>,
) -> Result<OkResponse, ApiError> {
    let now = now_secs()?;

    let ext = RemoteExtension {
        port: query.port,
        session_id: query.session_id.clone(),
        directory: query.directory,
        last_seen: now,
    };

    state
        .remote_extensions
        .lock()
        .await
        .insert(query.session_id, ext);

    Ok(OkResponse { ok: true })
}

/// Refresh the last_seen timestamp for a registered extension.
pub async fn heartbeat(
    State(state): State<AppState>,
    Query(query): Query<HeartbeatQuery>,
) -> Result<OkResponse, ApiError> {
    let now = now_secs()?;

    let mut registry = state.remote_extensions.lock().await;
    if let Some(ext) = registry.get_mut(&query.session_id) {
        ext.last_seen = now;
        if let Some(dir) = query.directory.clone()
            && !dir.is_empty()
        {
            ext.directory = dir;
        }
    } else {
        let ext = RemoteExtension {
            port: String::new(),
            session_id: query.session_id.clone(),
            directory: query.directory.unwrap_or_default(),
            last_seen: now,
        };
        registry.insert(query.session_id, ext);
    }

    Ok(OkResponse { ok: true })
}

/// Get status of all registered extensions and queue depths.
pub async fn status(
    State(state): State<AppState>,
    Query(query): Query<StatusQuery>,
) -> Result<Json<StatusResponse>, ApiError> {
    let now = now_secs()?;

    let mut extensions: Vec<ExtensionInfo> = Vec::new();
    let registry = state.remote_extensions.lock().await;
    for ext in registry.values() {
        if let Some(ref sid) = query.session_id
            && ext.session_id != *sid
        {
            continue;
        }
        if let Some(ref dir) = query.directory
            && ext.directory != *dir
        {
            continue;
        }
        extensions.push(ExtensionInfo {
            session_id: ext.session_id.clone(),
            directory: ext.directory.clone(),
            last_seen: ext.last_seen,
            last_seen_age_secs: now.saturating_sub(ext.last_seen),
        });
    }
    drop(registry);

    let mut queue: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    {
        let q = state.command_queue.lock().await;
        for (sid, cmds) in q.queue.iter() {
            if !cmds.is_empty() {
                queue.insert(sid.clone(), cmds.len());
            }
        }
    }

    Ok(Json(StatusResponse {
        ok: true,
        extensions,
        queue,
    }))
}

fn normalize_tabs_params(body: Option<Value>) -> Value {
    match body {
        None => json!({}),
        Some(Value::Object(map)) => {
            let mut m = map;
            if let Some(q) = m.get("query")
                && !q.is_object()
            {
                m.remove("query");
            }
            Value::Object(m)
        }
        Some(_) => json!({}),
    }
}

/// Queue a command and wait for the extension to process it (up to 30 s).
pub async fn remote(
    State(state): State<AppState>,
    Path(action): Path<String>,
    Query(query): Query<RemoteQuery>,
    body: Option<axum::extract::Json<Value>>,
) -> Result<axum::extract::Json<Value>, ApiError> {
    let registry = state.remote_extensions.lock().await;
    let now = now_secs()?;

    let ext = registry
        .get(&query.session_id)
        .or_else(|| {
            query
                .directory
                .as_ref()
                .and_then(|dir| registry.values().find(|e| e.directory == *dir))
        })
        .cloned();
    drop(registry);

    let ext = ext.ok_or_else(|| {
        ApiError::service_unavailable(
            "no registered extension for the given session_id or directory".to_string(),
        )
    })?;

    let age_secs = now.saturating_sub(ext.last_seen);
    if age_secs > STALE_THRESHOLD_SECS {
        return Err(ApiError::service_unavailable(format!(
            "extension last heartbeat {age_secs}s ago (stale > {STALE_THRESHOLD_SECS}s) \
             — worker is probably asleep; ask the user to open the extension Options page \
             / reload it, then retry"
        )));
    }

    let cmd_id = uuid::Uuid::new_v4().to_string();

    let params = if action == "tabs" {
        normalize_tabs_params(body.map(|Json(v)| v))
    } else {
        body.map(|Json(v)| v).unwrap_or(json!({}))
    };

    let cmd = QueuedCommand {
        id: cmd_id.clone(),
        method: action.clone(),
        params,
        session_id: ext.session_id.clone(),
    };

    {
        let mut q = state.command_queue.lock().await;
        q.queue.entry(ext.session_id.clone()).or_default().push(cmd);
    }

    let (tx, rx) = oneshot::channel::<Value>();
    {
        let mut q = state.command_queue.lock().await;
        q.waiters.insert(cmd_id.clone(), WaiterHandle { tx });
    }

    let _guard = WaiterGuard {
        command_id: cmd_id.clone(),
        queue: state.command_queue.clone(),
    };

    let result = tokio::time::timeout(std::time::Duration::from_secs(30), rx)
        .await
        .map_err(|_| {
            ApiError::service_unavailable(format!(
                "extension did not return a result for '{action}' within 30 s"
            ))
        })?;

    let value = result.map_err(|_| {
        ApiError::service_unavailable(format!(
            "extension dropped the result channel for '{action}'"
        ))
    })?;

    Ok(Json(value))
}

/// Long-poll: returns queued commands for the given session.
pub async fn pending(
    State(state): State<AppState>,
    Query(query): Query<PendingQuery>,
) -> Result<Json<Value>, ApiError> {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(25);

    loop {
        let drained = {
            let mut q = state.command_queue.lock().await;
            if let Some(ref sid) = query.session_id {
                q.queue.remove(sid.as_str()).unwrap_or_default()
            } else {
                let mut all = Vec::new();
                for cmds in q.queue.values_mut() {
                    all.append(cmds);
                }
                all
            }
        };

        if !drained.is_empty() {
            return Ok(Json(json!({ "commands": drained })));
        }

        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok(Json(json!({ "commands": [] })));
        }
        let remaining = deadline.duration_since(now);
        let sleep = std::cmp::min(remaining, tokio::time::Duration::from_millis(200));
        tokio::time::sleep(sleep).await;
    }
}

/// Receive a result from the extension and wake the waiting tool call.
pub async fn result(
    State(state): State<AppState>,
    Json(body): Json<ResultBody>,
) -> Result<Json<Value>, ApiError> {
    let engine_response = if let Some(error) = &body.error {
        json!({ "error": error })
    } else {
        json!({ "result": body.result.clone().unwrap_or(Value::Null) })
    };

    let sid = body
        .session_id
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("result body must include session_id".to_string()))?;

    let waiter = {
        let mut q = state.command_queue.lock().await;
        q.waiters.remove(&body.id)
    };

    let waiter = waiter.ok_or_else(|| {
        ApiError::not_found(format!(
            "no pending command with id {} (result session_id={sid})",
            body.id
        ))
    })?;

    let _ = waiter.tx.send(engine_response);

    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::CommandRegistry;

    fn make_state() -> AppState {
        let base = std::env::temp_dir().join(format!(
            "bebok-browser-remote-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&base).unwrap();
        AppState {
            store: bebok_core::InstanceStore::with_data_dir(base.join("data")),
            #[cfg(not(target_os = "android"))]
            ptys: std::sync::Arc::new(bebok_pty::PtyManager::new()),
            debug: std::sync::Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
            llm_trace: std::sync::Arc::new(bebok_core::LlmTrace::new(2)),
            remote_extensions: std::sync::Arc::new(tokio::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            command_queue: std::sync::Arc::new(tokio::sync::Mutex::new(CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: std::sync::Arc::new(bebok_core::BatchStore::new()),
        }
    }

    #[tokio::test]
    async fn heartbeat_creates_entry_for_unknown_session() {
        let state = make_state();
        let resp = heartbeat(
            State(state.clone()),
            Query(HeartbeatQuery {
                session_id: "new-ext".into(),
                directory: Some("/home/user/project".into()),
            }),
        )
        .await
        .expect("heartbeat should succeed (re-register)");
        assert!(resp.ok);

        let exts = state.remote_extensions.lock().await;
        let ext = exts
            .get("new-ext")
            .expect("heartbeat should create the entry");
        assert_eq!(ext.session_id, "new-ext");
        assert_eq!(ext.directory, "/home/user/project");
        assert_eq!(ext.port, "");
        assert!(ext.last_seen > 0);
    }

    #[tokio::test]
    async fn heartbeat_refreshes_last_seen() {
        let state = make_state();
        let before = now_secs().unwrap();

        heartbeat(
            State(state.clone()),
            Query(HeartbeatQuery {
                session_id: "s1".into(),
                directory: None,
            }),
        )
        .await
        .unwrap();

        let ts1 = {
            let exts = state.remote_extensions.lock().await;
            exts["s1"].last_seen
        };
        assert!(ts1 >= before);

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        heartbeat(
            State(state.clone()),
            Query(HeartbeatQuery {
                session_id: "s1".into(),
                directory: None,
            }),
        )
        .await
        .unwrap();

        let ts2 = {
            let exts = state.remote_extensions.lock().await;
            exts["s1"].last_seen
        };
        assert!(
            ts2 >= ts1,
            "last_seen should be refreshed (or same if sub-ms)"
        );
    }

    #[tokio::test]
    async fn remote_rejects_stale_extension() {
        let state = make_state();

        let stale_ts = now_secs().unwrap() - 200;
        state.remote_extensions.lock().await.insert(
            "s1".into(),
            RemoteExtension {
                port: "9222".into(),
                session_id: "s1".into(),
                directory: "/tmp".into(),
                last_seen: stale_ts,
            },
        );

        let err = remote(
            State(state),
            Path("navigate".into()),
            Query(RemoteQuery {
                session_id: "s1".into(),
                directory: None,
            }),
            None,
        )
        .await
        .expect_err("remote should fail for stale extension");

        match &err {
            ApiError::ServiceUnavailable(msg) => {
                assert!(
                    msg.contains("stale"),
                    "error message should mention staleness: {msg}"
                );
                assert!(
                    msg.contains("90"),
                    "error message should mention the threshold: {msg}"
                );
            }
            other => panic!("expected ServiceUnavailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn queue_and_deliver_command() {
        let state = make_state();

        register(
            State(state.clone()),
            Query(RegisterQuery {
                port: "9222".into(),
                session_id: "s1".into(),
                directory: "/tmp".into(),
            }),
        )
        .await
        .expect("register should succeed");

        let state_clone = state.clone();
        let wait_handle = tokio::spawn(async move {
            remote(
                State(state_clone),
                Path("navigate".into()),
                Query(RemoteQuery {
                    session_id: "s1".into(),
                    directory: None,
                }),
                Some(Json(json!({ "url": "https://example.com" }))),
            )
            .await
        });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let pending_resp = pending(
            State(state.clone()),
            Query(PendingQuery {
                session_id: Some("s1".into()),
            }),
        )
        .await
        .expect("pending should succeed");

        let pending_val: Value = pending_resp.0;
        let commands = pending_val["commands"].as_array().unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["method"], "navigate");

        let cmd_id = commands[0]["id"].as_str().unwrap().to_string();

        let res = result(
            State(state.clone()),
            Json(ResultBody {
                id: cmd_id,
                session_id: Some("s1".into()),
                result: Some(json!({ "url": "https://example.com", "title": "Example" })),
                error: None,
            }),
        )
        .await
        .expect("result should succeed");
        assert_eq!(res.0["ok"], true);

        let tool_response = wait_handle
            .await
            .expect("task should complete")
            .expect("remote should succeed");
        let body: Value = tool_response.0;
        assert_eq!(body["result"]["url"], "https://example.com");
    }

    #[tokio::test]
    async fn pending_returns_empty_after_timeout() {
        let state = make_state();

        register(
            State(state.clone()),
            Query(RegisterQuery {
                port: "9222".into(),
                session_id: "s1".into(),
                directory: "/tmp".into(),
            }),
        )
        .await
        .expect("register should succeed");

        let start = tokio::time::Instant::now();
        let resp = pending(
            State(state),
            Query(PendingQuery {
                session_id: Some("s1".into()),
            }),
        )
        .await
        .expect("pending should succeed");

        let elapsed = start.elapsed();
        assert!(elapsed.as_secs() >= 20);
        let val: Value = resp.0;
        let commands = val["commands"].as_array().unwrap();
        assert!(commands.is_empty());
    }
}
