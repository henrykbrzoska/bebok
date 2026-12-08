//! Loopback listener for the GitHub Copilot OAuth redirect.
//!
//! `POST /providers/copilot/authorize` starts this listener on demand when the
//! configured redirect URI points at this machine on a free port. It serves
//! ONLY `GET /providers/copilot/callback` and has no auth layer: a browser
//! redirect cannot carry the capability token, so the protection is the
//! unguessable, single-use OAuth `state` plus a loopback-peer check. The
//! listener shuts down when the login's TTL expires.
//!
//! When the bind fails (the engine already owns that port, the redirect URI is
//! not a loopback `http://` URL, or its path is not the callback path) the
//! login falls back to paste mode and the redirect lands on the main listener,
//! which serves the same route.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::routing::get;

use crate::routes::providers;
use crate::state::AppState;

/// Path the GitHub redirect lands on, on either listener.
pub const CALLBACK_PATH: &str = "/providers/copilot/callback";

/// Router with exactly one route: the OAuth callback. No auth layer by design.
pub fn build_callback_router(state: AppState) -> Router {
    Router::new()
        .route(CALLBACK_PATH, get(providers::copilot_callback))
        .with_state(state)
}

/// The socket a loopback redirect URI asks us to bind, or `None` when the URI
/// cannot be served by a dedicated listener (non-loopback host, other path,
/// missing or zero port, not `http://`).
pub(crate) fn loopback_bind_addr(redirect_uri: &str) -> Option<SocketAddr> {
    let rest = redirect_uri.strip_prefix("http://")?;
    let slash = rest.find('/')?;
    let (authority, path) = rest.split_at(slash);
    if path != CALLBACK_PATH {
        return None;
    }
    let (host, port) = authority.rsplit_once(':')?;
    if host != "127.0.0.1" && host != "localhost" {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|p| *p != 0)?;
    Some(SocketAddr::from(([127, 0, 0, 1], port)))
}

/// Peer check shared with the CLI hook: only loopback peers may call back.
pub(crate) fn is_loopback_peer(addr: &SocketAddr) -> bool {
    addr.ip().is_loopback()
}

/// Binds `addr` and serves the callback router until `ttl` elapses. Returns
/// `false` (and binds nothing) when the port is not available.
pub(crate) async fn spawn_callback_listener(
    state: AppState,
    addr: SocketAddr,
    ttl: Duration,
) -> bool {
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(e) => {
            tracing::info!("copilot callback listener not started on {addr}: {e}");
            return false;
        }
    };
    let app = build_callback_router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let serve = axum::serve(listener, app).with_graceful_shutdown(tokio::time::sleep(ttl));
        if let Err(e) = serve.await {
            tracing::warn!("copilot callback listener exited: {e:#}");
        }
    });
    tracing::info!("copilot callback listener on {addr}");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_redirect_maps_to_a_bind_address() {
        assert_eq!(
            loopback_bind_addr("http://127.0.0.1:8787/providers/copilot/callback"),
            Some(SocketAddr::from(([127, 0, 0, 1], 8787)))
        );
        assert_eq!(
            loopback_bind_addr("http://localhost:9000/providers/copilot/callback"),
            Some(SocketAddr::from(([127, 0, 0, 1], 9000)))
        );
    }

    #[test]
    fn unusable_redirects_fall_back_to_paste() {
        assert!(loopback_bind_addr("https://127.0.0.1:8787/providers/copilot/callback").is_none());
        assert!(loopback_bind_addr("http://10.0.0.5:8787/providers/copilot/callback").is_none());
        assert!(loopback_bind_addr("http://127.0.0.1:8787/other").is_none());
        assert!(loopback_bind_addr("http://127.0.0.1:0/providers/copilot/callback").is_none());
        assert!(loopback_bind_addr("http://127.0.0.1/providers/copilot/callback").is_none());
    }

    #[test]
    fn only_loopback_peers_pass() {
        assert!(is_loopback_peer(&SocketAddr::from(([127, 0, 0, 1], 1))));
        assert!(!is_loopback_peer(&SocketAddr::from(([192, 168, 1, 9], 1))));
    }
}
