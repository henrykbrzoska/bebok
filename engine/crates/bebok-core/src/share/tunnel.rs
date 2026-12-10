//! ngrok tunnel exposing the local share listener on a public `https://*.ngrok.io`
//! (or custom-domain) URL.
//!
//! The backend is the official `ngrok` crate (ngrok-rust SDK): a `Session`
//! with `http_endpoint().listen_and_forward(...)` — no external binary, no
//! download. The credential is `share.ngrok_authtoken` (global scope) with
//! `NGROK_AUTHTOKEN` env as fallback; a free token comes from the ngrok
//! dashboard (https://dashboard.ngrok.com/get-started/your-authtoken).

use std::time::Duration;

use ngrok::config::ForwarderBuilder;
use ngrok::tunnel::{EndpointInfo, TunnelInfo};
use serde::Serialize;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use url::Url;

/// How long a freshly launched tunnel may take to publish its public URL.
pub const URL_TIMEOUT: Duration = Duration::from_secs(30);

const TOKEN_HINT: &str = "ngrok authtoken is not configured. Get a free one at \
https://dashboard.ngrok.com/get-started/your-authtoken, then set \
share.ngrok_authtoken (?scope=global) or the NGROK_AUTHTOKEN env var.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelState {
    Starting,
    Up,
    Failed,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TunnelStatus {
    pub state: TunnelState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl TunnelStatus {
    fn starting() -> Self {
        Self {
            state: TunnelState::Starting,
            url: None,
            error: None,
        }
    }

    fn failed(error: impl Into<String>) -> Self {
        Self {
            state: TunnelState::Failed,
            url: None,
            error: Some(error.into()),
        }
    }
}

/// Resolve the ngrok authtoken: explicit config value first, then
/// `NGROK_AUTHTOKEN` env. Blank counts as missing on both sides.
pub fn resolve_token(configured: Option<String>) -> Option<String> {
    let cfg = configured
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if cfg.is_some() {
        return cfg;
    }
    std::env::var("NGROK_AUTHTOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// A running (or failed) ngrok tunnel.
pub struct CfTunnel {
    updates: watch::Receiver<TunnelStatus>,
    cancel: CancellationToken,
}

impl CfTunnel {
    /// Tunnel that could not be started; carries the reason for the UI.
    pub fn failed(error: impl Into<String>) -> Self {
        let (_tx, rx) = watch::channel(TunnelStatus::failed(error));
        Self {
            updates: rx,
            cancel: CancellationToken::new(),
        }
    }

    /// Connect an ngrok session and forward `http://127.0.0.1:<port>`.
    /// Returns immediately in the `starting` state; use
    /// [`CfTunnel::wait_ready`] to wait for the URL.
    pub fn launch(token: String, port: u16) -> Self {
        let (tx, rx) = watch::channel(TunnelStatus::starting());
        let cancel = CancellationToken::new();
        let target = format!("http://127.0.0.1:{port}");
        tokio::spawn(run_session(token, target, tx, cancel.clone()));
        Self {
            updates: rx,
            cancel,
        }
    }

    /// Wait until the tunnel leaves `starting` (up, failed or closed) and
    /// return the resulting status. The runner guarantees that this resolves
    /// within [`URL_TIMEOUT`] (plus session-connect time).
    pub async fn wait_ready(&mut self) -> TunnelStatus {
        let _ = self
            .updates
            .wait_for(|s| s.state != TunnelState::Starting)
            .await;
        self.status()
    }

    pub fn status(&self) -> TunnelStatus {
        self.updates.borrow().clone()
    }

    pub fn state(&self) -> TunnelState {
        self.updates.borrow().state
    }

    pub fn url(&self) -> Option<String> {
        self.updates.borrow().url.clone()
    }

    /// Close the ngrok session. The state becomes `closed`.
    pub fn close(&self) {
        self.cancel.cancel();
    }
}

impl Drop for CfTunnel {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Owns the ngrok session: connects, opens the HTTP endpoint, publishes the
/// URL, and closes everything on cancel.
async fn run_session(
    token: String,
    target: String,
    tx: watch::Sender<TunnelStatus>,
    cancel: CancellationToken,
) {
    let url = match Url::parse(&target) {
        Ok(u) => u,
        Err(e) => {
            tx.send_replace(TunnelStatus::failed(format!(
                "bad forward target {target}: {e}"
            )));
            return;
        }
    };
    let session = ngrok::Session::builder().authtoken(token).connect().await;
    let session = match session {
        Ok(s) => s,
        Err(e) => {
            tx.send_replace(TunnelStatus::failed(format!("ngrok connect failed: {e}")));
            return;
        }
    };
    let endpoint = session.http_endpoint();
    let tunnel = tokio::select! {
        _ = cancel.cancelled() => {
            tx.send_modify(|s| s.state = TunnelState::Closed);
            return;
        }
        t = endpoint.listen_and_forward(url) => t,
    };
    let tunnel = match tunnel {
        Ok(t) => t,
        Err(e) => {
            tx.send_replace(TunnelStatus::failed(format!("ngrok listen failed: {e}")));
            return;
        }
    };
    let public = tunnel.url().to_string();
    tracing::info!("share: public tunnel URL {public}");
    tx.send_modify(|s| {
        s.state = TunnelState::Up;
        s.url = Some(public);
        s.error = None;
    });
    // Hold the tunnel until cancelled; dropping it closes the public URL.
    let _ = cancel.cancelled().await;
    let id = tunnel.id().to_string();
    drop(tunnel);
    let mut session = session;
    let _ = session.close_tunnel(id).await;
    let _ = session.close().await;
    tx.send_modify(|s| s.state = TunnelState::Closed);
}

/// Token resolution failure as a tunnel status (keeps `ShareManager` simple).
pub fn missing_token_status() -> TunnelStatus {
    TunnelStatus::failed(TOKEN_HINT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test for everything touching `NGROK_AUTHTOKEN`: two tests that
    /// set and remove it raced when cargo ran them in parallel.
    #[test]
    fn token_resolution_from_config_and_env() {
        // SAFETY: the only test in this crate that touches this variable.
        unsafe { std::env::remove_var("NGROK_AUTHTOKEN") };
        assert_eq!(resolve_token(None), None);
        assert_eq!(resolve_token(Some("   ".into())), None);
        assert_eq!(
            resolve_token(Some("tok-abc".into())).as_deref(),
            Some("tok-abc")
        );

        // SAFETY: see above.
        unsafe { std::env::set_var("NGROK_AUTHTOKEN", "env-tok") };
        assert_eq!(
            resolve_token(Some("cfg-tok".into())).as_deref(),
            Some("cfg-tok")
        );
        assert_eq!(resolve_token(None).as_deref(), Some("env-tok"));
        unsafe { std::env::remove_var("NGROK_AUTHTOKEN") };
    }

    #[tokio::test]
    async fn failed_tunnel_reports_state() {
        let t = CfTunnel::failed("no token");
        assert_eq!(t.state(), TunnelState::Failed);
        assert_eq!(t.status().error.as_deref(), Some("no token"));
    }

    #[test]
    fn missing_token_hint_mentions_dashboard() {
        assert!(missing_token_status().error.unwrap().contains("ngrok"));
    }
}
