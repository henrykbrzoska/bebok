//! Session sharing (host side): invite grants plus a public Cloudflare quick
//! tunnel that forwards to the local share listener.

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
    listener_port: AtomicU16,
}

impl ShareManager {
    pub fn global() -> &'static ShareManager {
        static GLOBAL: OnceLock<ShareManager> = OnceLock::new();
        GLOBAL.get_or_init(|| ShareManager::new(([127, 0, 0, 1], 0).into()))
    }

    pub fn set_listener_addr(&self, addr: SocketAddr) {
        self.listener_port.store(addr.port(), Ordering::Relaxed);
    }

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

    pub async fn tunnel_status(&self) -> Option<TunnelStatus> {
        self.tunnel.lock().await.as_ref().map(CfTunnel::status)
    }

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
        *slot = Some(tunnel);
        status
    }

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
