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
    pub last_seen: i64,
}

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
    pub queue: HashMap<String, Vec<QueuedCommand>>,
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
#[derive(Clone)]
pub enum CopilotLoginState {
    AwaitingCode {
        oauth_state: String,
        redirect_uri: String,
        expires_at: u64,
    },
    AwaitingDevice {
        device_code: String,
        expires_at: u64,
        interval_secs: u64,
    },
    Exchanging,
    Done {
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
    pub batches: Arc<BatchStore>,
    pub copilot_logins: Arc<tokio::sync::Mutex<HashMap<String, CopilotLoginState>>>,
}
