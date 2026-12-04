//! SSH reverse tunnel for remote debug servers.
//!
//! `ssh -N -R <remote_port>:127.0.0.1:<local_port> <target>`: Xdebug on the
//! remote host connects to its own `127.0.0.1:<remote_port>` and lands on the
//! local DBGp listener - no inbound firewall rule or VPN-routable address on
//! the developer's machine needed. Runs with `BatchMode=yes` (key / agent
//! auth only; a password prompt would hang invisibly).

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use super::config::SshTunnel;
use crate::event::{Event, EventBus};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TunnelStatus {
    pub server: String,
    pub target: String,
    pub remote_port: u16,
    /// `starting` | `up` | `failed` | `closed`.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct Tunnel {
    pub status: Arc<Mutex<TunnelStatus>>,
    cancel: CancellationToken,
}

impl Tunnel {
    pub fn snapshot(&self) -> TunnelStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn close(&self) {
        self.cancel.cancel();
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Arguments for `ssh` (exposed for tests and for the UI hint).
pub fn ssh_args(t: &SshTunnel, local_port: u16) -> Vec<String> {
    let mut args = vec![
        "-N".to_string(),
        "-T".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-R".to_string(),
        format!("{}:127.0.0.1:{local_port}", t.remote_port),
    ];
    if let Some(p) = t.ssh_port {
        args.push("-p".to_string());
        args.push(p.to_string());
    }
    if let Some(id) = t.identity_file.as_deref().filter(|s| !s.trim().is_empty()) {
        args.push("-i".to_string());
        args.push(expand_home(id.trim()));
    }
    args.extend(t.extra_args.iter().cloned());
    args.push(t.target.trim().to_string());
    args
}

fn expand_home(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest).to_string_lossy().into_owned();
    }
    p.to_string()
}

/// Start the tunnel in the background; state changes are published as
/// `xdebug.tunnel` events on `directory`.
pub fn spawn(
    server: &str,
    cfg: &SshTunnel,
    local_port: u16,
    bus: Option<EventBus>,
    directory: String,
) -> Tunnel {
    let status = Arc::new(Mutex::new(TunnelStatus {
        server: server.to_string(),
        target: cfg.target.trim().to_string(),
        remote_port: cfg.remote_port,
        state: "starting".to_string(),
        error: None,
    }));
    let cancel = CancellationToken::new();
    let args = ssh_args(cfg, local_port);

    let publish = {
        let status = status.clone();
        move |state: &str, error: Option<String>| {
            let snap = {
                let mut s = status.lock().unwrap();
                s.state = state.to_string();
                s.error = error;
                s.clone()
            };
            if let Some(bus) = &bus {
                bus.publish(
                    Event::new("xdebug.tunnel", &directory, "")
                        .with_properties(serde_json::to_value(&snap).unwrap_or_default()),
                );
            }
        }
    };

    let token = cancel.clone();
    tokio::spawn(async move {
        if args.last().is_none_or(|t| t.is_empty()) {
            publish("failed", Some("tunnel target (user@host) is empty".into()));
            return;
        }
        let mut cmd = tokio::process::Command::new("ssh");
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            cmd.creation_flags(0x0800_0000);
        }
        // `kill_on_drop` does not run when the engine is killed by a signal; an
        // orphaned `ssh -R` would keep the remote port and make every later
        // tunnel fail with "remote port forwarding failed".
        #[cfg(target_os = "linux")]
        // SAFETY: prctl is async-signal-safe and touches no Rust state.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                publish("failed", Some(format!("cannot start ssh: {e}")));
                return;
            }
        };
        tracing::info!("xdebug tunnel: ssh {}", args.join(" "));
        let mut stderr = child.stderr.take();
        let up_timer = tokio::time::sleep(Duration::from_secs(3));
        tokio::pin!(up_timer);
        let mut announced = false;
        loop {
            tokio::select! {
                _ = token.cancelled() => {
                    let _ = child.kill().await;
                    publish("closed", None);
                    return;
                }
                _ = &mut up_timer, if !announced => {
                    announced = true;
                    publish("up", None);
                }
                res = child.wait() => {
                    let mut err = String::new();
                    if let Some(s) = stderr.as_mut() {
                        let _ = s.read_to_string(&mut err).await;
                    }
                    let code = res.ok().and_then(|s| s.code());
                    let msg = match err.trim() {
                        "" => format!("ssh exited (code {code:?})"),
                        e => e.lines().last().unwrap_or(e).to_string(),
                    };
                    tracing::warn!("xdebug tunnel to {} ended: {msg}", args.last().cloned().unwrap_or_default());
                    publish("failed", Some(msg));
                    return;
                }
            }
        }
    });

    Tunnel { status, cancel }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_reverse_forward_args() {
        let t = SshTunnel {
            target: "dev@box".into(),
            remote_port: 9010,
            ssh_port: Some(2222),
            identity_file: Some("/k/id".into()),
            extra_args: vec!["-v".into()],
            ..Default::default()
        };
        let a = ssh_args(&t, 9003);
        assert!(a.windows(2).any(|w| w == ["-R", "9010:127.0.0.1:9003"]));
        assert!(a.windows(2).any(|w| w == ["-p", "2222"]));
        assert!(a.windows(2).any(|w| w == ["-i", "/k/id"]));
        assert_eq!(a.last().unwrap(), "dev@box");
        assert!(a.contains(&"BatchMode=yes".to_string()));
    }
}
