//! Shared application state (DI root).
//!
//! `AppState` is the single dependency-injection root for all handlers and
//! services. Handlers extract it via `State<AppState>`; services take `&AppState`.

use std::collections::HashMap;
use std::sync::Arc;

use bebok_core::{BatchStore, DebugLog, InstanceStore, LlmTrace};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

#[cfg(not(target_os = "android"))]
use bebok_pty::PtyManager;

/// Registration record for a remote browser extension.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteExtension {
    pub port: String,
    pub session_id: String,
    pub directory: String,
    pub last_seen: i64, // Unix timestamp (seconds)
}

// ── Command queue (phase 2: pull-based remote piloting) ──────────────────

/// A command waiting to be picked up by an extension.
#[derive(Clone, Debug, Serialize)]
pub struct QueuedCommand {
    pub id: String,
    pub method: String,
    pub params: serde_json::Value,
    pub session_id: String,
}

/// Channel half for the engine side that waits for a command result.
pub struct WaiterHandle {
    pub tx: oneshot::Sender<serde_json::Value>,
}

/// Per-session command queue and waiter registry.
pub struct CommandRegistry {
    /// Commands waiting to be polled by the extension (keyed by session_id).
    pub queue: HashMap<String, Vec<QueuedCommand>>,
    /// Engine-side waiters — one per in-flight `POST /browser/remote/{action}`.
    /// Keyed by command_id (uuid generated in remote()), allowing multiple
    /// in-flight commands per session.
    pub waiters: HashMap<String, WaiterHandle>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self {
            queue: HashMap::new(),
            waiters: HashMap::new(),
        }
    }
}

/// One GitHub Copilot web-OAuth login (in memory, engine-wide).
///
/// `AwaitingCode` holds the CSRF `oauth_state` sent to GitHub; it is never
/// serialised to clients. `AwaitingDevice` holds the device-flow `device_code`
/// (never shown to clients either); a background task polls GitHub until the
/// user approves. `Exchanging` is the single-use claim: a callback or
/// paste has taken the login and the token exchange is in flight, so polls see
/// `pending` instead of a 404. The OAuth token itself never lives here: it is
/// written straight to the config database when the login reaches `Done`.
#[derive(Clone)]
pub enum CopilotLoginState {
    AwaitingCode {
        /// CSRF value sent to GitHub; the redirect must echo it back.
        oauth_state: String,
        /// Redirect URI the authorize URL was built with; the exchange reuses it.
        redirect_uri: String,
        /// Unix seconds after which the login is refused.
        expires_at: u64,
    },
    AwaitingDevice {
        /// Device code polled against GitHub's OAuth token endpoint.
        device_code: String,
        /// Unix seconds after which the login is refused.
        expires_at: u64,
        /// Seconds between polls (grows by 5 on `slow_down`).
        interval_secs: u64,
    },
    Exchanging,
    Done {
        /// GitHub login of the authorised account.
        login: String,
    },
    Failed {
        error: String,
    },
}

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    pub store: Arc<InstanceStore>,
    #[cfg(not(target_os = "android"))]
    pub ptys: Arc<PtyManager>,
    pub debug: Arc<DebugLog>,
    pub llm_trace: Arc<LlmTrace>,
    pub remote_extensions: Arc<tokio::sync::Mutex<HashMap<String, RemoteExtension>>>,
    pub command_queue: Arc<tokio::sync::Mutex<CommandRegistry>>,
    /// In-memory batch records (OpenRouter Batch API); global, engine-wide.
    pub batches: Arc<BatchStore>,
    /// GitHub Copilot web-OAuth logins keyed by login id (`routes/providers.rs`).
    pub copilot_logins: Arc<tokio::sync::Mutex<HashMap<String, CopilotLoginState>>>,
}
