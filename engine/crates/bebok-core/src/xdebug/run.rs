//! "Debug this request": Bebok itself starts the PHP request (an HTTP call
//! with the Xdebug trigger cookie, or a CLI command such as
//! `ddev exec php bin/job.php` with `XDEBUG_TRIGGER` set) in the background,
//! so the caller (the agent or the Debug panel) is never blocked by a script
//! paused on a breakpoint. The outcome lands in `lastRun` of
//! `GET /xdebug/status` and in `xdebug.run` events
//! (`{ id, kind, target, state: running|done|failed, status?, ms?, error?, output? }`).

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;

use super::XdebugManager;

/// Longest a triggered request may run (a script can sit on a breakpoint).
const RUN_TIMEOUT: Duration = Duration::from_secs(1800);
/// Output / response body kept for the caller.
const OUTPUT_CAP: usize = 8_000;

/// What to start. Exactly one of `url` / `command`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RunSpec {
    /// `https://myproject.ddev.site/path?x=1`
    pub url: Option<String>,
    /// HTTP method (default GET, or POST when `body` is set).
    pub method: Option<String>,
    pub body: Option<String>,
    /// Extra request headers (`Cookie` is merged with the trigger cookie).
    pub headers: Vec<(String, String)>,
    /// Shell command run in the project root (`ddev exec php bin/x.php`, `php t.php`).
    pub command: Option<String>,
}

/// Live handle of a started run.
pub struct RunHandle {
    pub id: String,
    pub started_ms: i64,
    state: Mutex<Value>,
    done: Notify,
}

impl RunHandle {
    pub fn snapshot(&self) -> Value {
        self.state.lock().unwrap().clone()
    }

    pub fn is_done(&self) -> bool {
        self.snapshot()["state"] != "running"
    }

    /// Wait until the request / command finished (or `timeout`).
    pub async fn wait_done(&self, timeout: Duration) -> bool {
        if self.is_done() {
            return true;
        }
        let _ = tokio::time::timeout(timeout, async {
            loop {
                let n = self.done.notified();
                if self.is_done() {
                    return;
                }
                n.await;
            }
        })
        .await;
        self.is_done()
    }
}

/// Hosts that use local / self-signed certificates (ddev's mkcert CA is not
/// in the bundled root store).
fn local_host(url: &reqwest::Url) -> bool {
    let h = url.host_str().unwrap_or("").to_ascii_lowercase();
    h == "localhost"
        || h.starts_with("127.")
        || h == "[::1]"
        || [".ddev.site", ".localhost", ".test", ".local", ".lndo.site"]
            .iter()
            .any(|s| h.ends_with(s))
}

fn cap(s: &str) -> String {
    if s.len() <= OUTPUT_CAP {
        return s.to_string();
    }
    let mut cut = s.len() - OUTPUT_CAP;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    format!("…{}", &s[cut..])
}

/// `ddev exec php x.php` -> `ddev exec XDEBUG_TRIGGER=… XDEBUG_SESSION=… php x.php`
/// (ddev runs the joined arguments through `bash -c` inside the web
/// container, where the host environment does not reach).
fn with_trigger(command: &str, key: &str) -> String {
    let trimmed = command.trim_start();
    for prefix in ["ddev exec ", "ddev php "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = if prefix == "ddev php " {
                format!("php {rest}")
            } else {
                rest.to_string()
            };
            return format!("ddev exec XDEBUG_TRIGGER={key} XDEBUG_SESSION={key} {rest}");
        }
    }
    if let Some(alias) = ssh_alias(command) {
        let rest = trimmed["ssh ".len()..].trim_start()[alias.len()..].trim_start();
        // ssh joins its arguments into one remote shell line, so the export
        // covers `cd dir && php x.php` too. Double quotes work in sh and cmd.
        return format!("ssh {alias} \"export XDEBUG_TRIGGER={key} XDEBUG_SESSION={key};\" {rest}");
    }
    command.to_string()
}

/// `ssh <alias> <remote command>` -> `alias` (plain form only: no options
/// before the host, a remote command after it).
fn ssh_alias(command: &str) -> Option<&str> {
    let rest = command.trim_start().strip_prefix("ssh ")?.trim_start();
    let alias = rest.split_whitespace().next()?;
    let has_command = !rest[alias.len()..].trim().is_empty();
    (!alias.starts_with('-') && has_command).then_some(alias)
}

#[cfg(windows)]
mod platform {
    pub fn shell() -> (String, &'static str) {
        (
            std::env::var("BEBOK_SHELL").unwrap_or_else(|_| "cmd".into()),
            "/C",
        )
    }

    pub fn hide_window(cmd: &mut tokio::process::Command) {
        cmd.creation_flags(0x0800_0000);
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn shell() -> (String, &'static str) {
        let shell = std::env::var("BEBOK_SHELL")
            .or_else(|_| std::env::var("SHELL"))
            .unwrap_or_else(|_| "sh".into());
        (shell, "-c")
    }

    pub fn hide_window(_cmd: &mut tokio::process::Command) {}
}

impl XdebugManager {
    /// Start `spec` in the background (listening first, so the debug
    /// connection has somewhere to go). Returns at once.
    pub async fn run(&self, root: &Path, spec: RunSpec) -> Result<Arc<RunHandle>, String> {
        let url = spec.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
        let command = spec
            .command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let (kind, target) = match (url, command) {
            (Some(u), None) => ("http", u.to_string()),
            (None, Some(c)) => ("command", c.to_string()),
            _ => return Err("give exactly one of `url` or `command`".into()),
        };
        self.listen(root).await?;
        // A remote host reaches us only through its reverse tunnel: do not
        // fire the request before ssh has it up.
        for _ in 0..100 {
            let starting = self.with_project(root, |p| {
                p.tunnels.iter().any(|t| t.snapshot().state == "starting")
            });
            if !starting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let cfg = self.config(root);
        let key = if cfg.idekey.trim().is_empty() {
            "bebok".to_string()
        } else {
            cfg.idekey.trim().to_string()
        };
        let directory = self.with_project(root, |p| p.directory.clone());
        let handle = Arc::new(RunHandle {
            id: uuid::Uuid::new_v4().to_string(),
            started_ms: chrono::Utc::now().timestamp_millis(),
            state: Mutex::new(json!({})),
            done: Notify::new(),
        });
        let initial = json!({
            "id": handle.id, "kind": kind, "target": target, "state": "running",
            "startedAt": handle.started_ms,
        });
        self.publish_run(root, &directory, &handle, initial.clone());

        let root_buf = root.to_path_buf();
        let h = handle.clone();
        match kind {
            "http" => {
                let url = reqwest::Url::parse(&target).map_err(|e| format!("bad url: {e}"))?;
                let method = spec
                    .method
                    .clone()
                    .unwrap_or_else(|| if spec.body.is_some() { "POST" } else { "GET" }.into());
                let method = reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes())
                    .map_err(|e| format!("bad method: {e}"))?;
                let client = reqwest::Client::builder()
                    .danger_accept_invalid_certs(local_host(&url))
                    .timeout(RUN_TIMEOUT)
                    .build()
                    .map_err(|e| e.to_string())?;
                // A server whose site host matches and that sets `trigger_value`
                // (Xdebug then ignores any other trigger value).
                let key = cfg
                    .servers
                    .iter()
                    .find(|s| {
                        !s.trigger_value.trim().is_empty()
                            && reqwest::Url::parse(&s.host)
                                .ok()
                                .and_then(|h| h.host_str().map(str::to_ascii_lowercase))
                                == url.host_str().map(str::to_ascii_lowercase)
                    })
                    .map_or(key, |s| s.trigger_value.trim().to_string());
                let mut cookie = format!("XDEBUG_TRIGGER={key}; XDEBUG_SESSION={key}");
                let mut req = client.request(method, url);
                for (k, v) in &spec.headers {
                    if k.eq_ignore_ascii_case("cookie") {
                        cookie = format!("{v}; {cookie}");
                    } else {
                        req = req.header(k.as_str(), v.as_str());
                    }
                }
                req = req.header("Cookie", cookie);
                if let Some(b) = spec.body.clone() {
                    req = req.body(b);
                }
                tokio::spawn(async move {
                    let t0 = Instant::now();
                    let result = match req.send().await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let challenged = resp
                                .headers()
                                .get("cf-mitigated")
                                .is_some_and(|v| v.as_bytes() == b"challenge");
                            let body = resp.text().await.unwrap_or_default();
                            let mut r =
                                json!({ "state": "done", "status": status, "output": cap(&body) });
                            if challenged {
                                r["blocked"] = json!("cloudflare");
                            }
                            r
                        }
                        Err(e) => json!({ "state": "failed", "error": e.to_string() }),
                    };
                    finish(&root_buf, &directory, &h, initial, result, t0);
                });
            }
            _ => {
                let key = ssh_alias(&target)
                    .and_then(|alias| {
                        cfg.servers.iter().find(|s| {
                            !s.trigger_value.trim().is_empty()
                                && s.tunnel.as_ref().is_some_and(|t| t.target == alias)
                        })
                    })
                    .map_or(key, |s| s.trigger_value.trim().to_string());
                let line = with_trigger(&target, &key);
                let (shell, flag) = platform::shell();
                let mut cmd = tokio::process::Command::new(shell);
                cmd.arg(flag)
                    .arg(&line)
                    .current_dir(root)
                    .env("XDEBUG_TRIGGER", &key)
                    .env("XDEBUG_SESSION", &key)
                    .env("XDEBUG_CONFIG", format!("idekey={key}"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                platform::hide_window(&mut cmd);
                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("cannot start `{line}`: {e}"))?;
                tokio::spawn(async move {
                    let t0 = Instant::now();
                    let mut stdout = child.stdout.take();
                    let mut stderr = child.stderr.take();
                    let read_all = async {
                        let mut a = String::new();
                        let mut b = String::new();
                        if let Some(o) = stdout.as_mut() {
                            let _ = o.read_to_string(&mut a).await;
                        }
                        if let Some(e) = stderr.as_mut() {
                            let _ = e.read_to_string(&mut b).await;
                        }
                        (a, b)
                    };
                    let result = match tokio::time::timeout(RUN_TIMEOUT, async {
                        let (out, err) = read_all.await;
                        (child.wait().await, out, err)
                    })
                    .await
                    {
                        Ok((Ok(status), out, err)) => {
                            let text = if err.trim().is_empty() {
                                out
                            } else {
                                format!("{out}\n[stderr]\n{err}")
                            };
                            json!({ "state": "done", "exitCode": status.code(), "output": cap(&text) })
                        }
                        Ok((Err(e), _, _)) => json!({ "state": "failed", "error": e.to_string() }),
                        Err(_) => json!({ "state": "failed", "error": "timed out" }),
                    };
                    finish(&root_buf, &directory, &h, initial, result, t0);
                });
            }
        }
        Ok(handle)
    }

    fn publish_run(&self, root: &Path, directory: &str, handle: &RunHandle, state: Value) {
        *handle.state.lock().unwrap() = state.clone();
        self.with_project(root, |p| p.last_run = Some(state.clone()));
        self.emit(directory, "xdebug.run", state);
    }
}

fn finish(root: &Path, directory: &str, h: &RunHandle, initial: Value, result: Value, t0: Instant) {
    let mut state = initial;
    if let (Some(s), Some(r)) = (state.as_object_mut(), result.as_object()) {
        for (k, v) in r {
            s.insert(k.clone(), v.clone());
        }
        s.insert("ms".into(), json!(t0.elapsed().as_millis() as u64));
    }
    XdebugManager::global().publish_run(root, directory, h, state);
    h.done.notify_waiters();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddev_commands_get_the_trigger_inside_the_container() {
        assert_eq!(
            with_trigger("ddev exec php bin/x.php --a", "bebok"),
            "ddev exec XDEBUG_TRIGGER=bebok XDEBUG_SESSION=bebok php bin/x.php --a"
        );
        assert_eq!(
            with_trigger("ddev php t.php", "k"),
            "ddev exec XDEBUG_TRIGGER=k XDEBUG_SESSION=k php t.php"
        );
        assert_eq!(with_trigger("php t.php", "k"), "php t.php");
        assert_eq!(
            with_trigger("ssh beckdev 'cd /var/www && php x.php'", "k"),
            "ssh beckdev \"export XDEBUG_TRIGGER=k XDEBUG_SESSION=k;\" 'cd /var/www && php x.php'"
        );
        assert_eq!(with_trigger("ssh -p 22 h php x", "k"), "ssh -p 22 h php x");
        assert_eq!(ssh_alias("ssh beckdev"), None);
    }

    #[test]
    fn local_hosts_accept_self_signed_certs() {
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(local_host(&u("https://ksg.ddev.site/")));
        assert!(local_host(&u("http://localhost:8080/")));
        assert!(!local_host(&u("https://example.com/")));
    }
}
