//! Session sharing (host side): invite grants plus a public Cloudflare quick
//! tunnel that forwards to the local share listener.
//!
//! [`ShareManager`] owns one tunnel per engine. The tunnel is started when the
//! first invite is needed and stopped once no unexpired invite remains.

pub mod chat;
pub mod collab;
pub mod grants;
pub mod locks;
pub mod tunnel;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, OnceLock};

use tokio::sync::Mutex;

pub use grants::{DecidedJoin, Guest, Invite, JoinRequestView, Lease, Role, ShareRegistry};
pub use locks::{FileLock, FileLockRegistry, LockKind, Party};
pub use tunnel::{CfTunnel, TunnelState, TunnelStatus, missing_token_status, resolve_token};

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    #[error("invite not found")]
    InviteNotFound,
    #[error("invite has expired")]
    InviteExpired,
    #[error("invite is full ({0} guests)")]
    GuestLimit(u32),
    #[error("nickname must be 1-40 characters")]
    InvalidNick,
}

pub struct ShareManager {
    pub registry: Arc<ShareRegistry>,
    tunnel: Mutex<Option<CfTunnel>>,
    /// Port of the local share listener that the tunnel forwards to (0 until
    /// the listener binds).
    listener_port: AtomicU16,
}

impl ShareManager {
    /// Process-wide manager (host routes + guest router share it; no
    /// `AppState` change needed). The tunnel forwards to port 0 until the
    /// share listener binds and calls `set_listener_addr`.
    pub fn global() -> &'static ShareManager {
        static GLOBAL: OnceLock<ShareManager> = OnceLock::new();
        GLOBAL.get_or_init(|| ShareManager::new(([127, 0, 0, 1], 0).into()))
    }

    /// Point the tunnel at the bound share listener (called once on startup).
    pub fn set_listener_addr(&self, addr: SocketAddr) {
        self.listener_port.store(addr.port(), Ordering::Relaxed);
    }

    /// Port of the local share listener (0 = not bound yet).
    pub fn listener_port(&self) -> u16 {
        self.listener_port.load(Ordering::Relaxed)
    }

    pub fn new(share_listener_addr: SocketAddr) -> Self {
        Self {
            registry: Arc::new(ShareRegistry::new()),
            tunnel: Mutex::new(None),
            listener_port: AtomicU16::new(share_listener_addr.port()),
        }
    }

    /// Current tunnel status, if a tunnel was ever started and not stopped.
    pub async fn tunnel_status(&self) -> Option<TunnelStatus> {
        self.tunnel.lock().await.as_ref().map(CfTunnel::status)
    }

    /// Ensure a tunnel is running (or starting) and return its status.
    ///
    /// A failed or closed tunnel is replaced. A missing ngrok authtoken
    /// yields a `failed` status with setup instructions rather than an
    /// error, so the UI can show it. The lock is held while waiting for the
    /// URL (at most ~30 s), so concurrent callers share one launch.
    pub async fn start_if_needed(&self, token: Option<String>) -> TunnelStatus {
        let mut slot = self.tunnel.lock().await;
        if let Some(t) = slot.as_ref()
            && matches!(t.state(), TunnelState::Starting | TunnelState::Up)
        {
            return t.status();
        }
        let port = self.listener_port();
        if port == 0 {
            let t = CfTunnel::failed("the share listener is not running");
            let status = t.status();
            *slot = Some(t);
            return status;
        }
        let tunnel = match resolve_token(token) {
            Some(tok) => {
                let mut t = CfTunnel::launch(tok, port);
                t.wait_ready().await;
                t
            }
            None => CfTunnel::failed(missing_token_status().error.unwrap_or_default()),
        };
        let status = tunnel.status();
        // Dropping the previous (failed/closed) tunnel cancels its supervisor.
        *slot = Some(tunnel);
        status
    }

    /// Drop expired invites and stop the tunnel if no active invite is left.
    /// Returns `true` when the tunnel was stopped or none was running.
    pub async fn stop_if_empty(&self) -> bool {
        self.registry.cleanup_expired();
        if self.registry.has_active_invites() {
            return false;
        }
        let mut slot = self.tunnel.lock().await;
        if let Some(t) = slot.take() {
            t.close();
        }
        true
    }
}
