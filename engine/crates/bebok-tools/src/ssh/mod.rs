//! Persistent SSH sessions (the `ssh` tool).
//!
//! The problem this solves: `ssh host "cmd"` per command pays a full TCP
//! handshake + authentication for every call and — worse — loses all shell
//! state, so `cd /var/www` in one command has no effect on the next one.
//!
//! Instead, [`SshRegistry`] keeps **one** long-lived `ssh -T` child process per
//! session. Its stdin/stdout are the remote shell's stdin/stdout, so commands
//! run in the same shell: `cd`, exported variables, shell functions and the
//! remote environment persist between calls. Every command is framed with a
//! random marker so the engine knows exactly where the output ends and what the
//! exit status and the resulting `$PWD` were:
//!
//! ```text
//! {
//! <command>
//! } 2>&1
//! printf '\n__BEBOK_EOF_<nonce>__ %s %s\n' "$?" "$PWD"
//! ```
//!
//! Authentication: a cheap `BatchMode=yes` probe decides whether the host
//! accepts key/agent auth. When it does not, the registry publishes an
//! [`SshPrompt`] (the client shows a password dialog) and feeds the answer to
//! the system `ssh` client through `SSH_ASKPASS` — the secret never reaches the
//! transcript, the model or the logs, and the temporary askpass script plus
//! password file are deleted as soon as the connection is up.
//!
//! Sessions are a process-wide singleton ([`SshRegistry::global`]) so the HTTP
//! layer can list them and deliver a password prompt while a tool call is
//! blocked waiting for the user.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub mod tools;

pub use tools::SshTool;

const MAX_OUTPUT_BYTES: usize = 200 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(300);
/// Default per-command timeout.
pub const DEFAULT_RUN_TIMEOUT_MS: u64 = 120_000;
/// Upper bound for the per-command timeout.
pub const MAX_RUN_TIMEOUT_MS: u64 = 600_000;
const MAX_SESSIONS: usize = 8;

/// A password prompt the user has to answer in the UI.
#[derive(Debug, Clone, Serialize)]
pub struct SshPrompt {
    #[serde(rename = "requestID")]
    pub request_id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub directory: String,
    pub host: String,
    pub prompt: String,
}

/// Installed by `bebok-core` to publish the prompt on the event bus.
pub type PromptSink = Arc<dyn Fn(SshPrompt) + Send + Sync>;

/// How to reach the host.
#[derive(Debug, Clone, Default)]
pub struct ConnectOpts {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<String>,
    pub strict_host_key: bool,
    pub cwd: Option<String>,
    pub options: Vec<String>,
}

/// One executed remote command.
#[derive(Debug, Clone)]
pub struct RunResult {
    pub output: String,
    pub exit_code: i32,
    pub cwd: String,
    pub truncated: bool,
}

/// Wire shape of one live session (`GET /ssh`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshInfo {
    pub id: String,
    pub session_id: String,
    pub directory: String,
    pub host: String,
    pub label: String,
    pub cwd: String,
    pub jail: String,
    pub started_at: i64,
    pub last_used: i64,
    pub commands: u32,
    pub status: String,
}

struct Conn {
    stdin: ChildStdin,
    stdout: ChildStdout,
}

/// One persistent SSH session.
pub struct SshSession {
    id: String,
    pub session_id: String,
    pub directory: String,
    pub label: String,
    target: String,
    nonce: String,
    sudo_password: Mutex<Option<String>>,
    sudo_nopasswd: AtomicBool,
    cwd: Mutex<String>,
    jail: Mutex<String>,
    started_at: i64,
    last_used: Mutex<i64>,
    commands: AtomicU32,
    run_lock: AsyncMutex<()>,
    conn: AsyncMutex<Conn>,
    child: Mutex<Option<Child>>,
    stderr: Arc<Mutex<String>>,
    dead: Mutex<Option<String>>,
}

impl SshSession {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cwd(&self) -> String {
        self.cwd.lock().map(|c| c.clone()).unwrap_or_default()
    }

    fn mark_dead(&self, reason: &str) {
        if let Ok(mut dead) = self.dead.lock()
            && dead.is_none()
        {
            *dead = Some(reason.to_string());
        }
    }

    pub fn dead_reason(&self) -> Option<String> {
        self.dead.lock().ok().and_then(|d| d.clone())
    }

    pub fn jail(&self) -> String {
        self.jail.lock().map(|j| j.clone()).unwrap_or_default()
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    pub fn info(&self) -> SshInfo {
        let dead = self.dead_reason();
        SshInfo {
            id: self.id.clone(),
            session_id: self.session_id.clone(),
            directory: self.directory.clone(),
            host: self.target.clone(),
            label: self.label.clone(),
            cwd: self.cwd(),
            jail: self.jail(),
            started_at: self.started_at,
            last_used: self.last_used.lock().map(|t| *t).unwrap_or(self.started_at),
            commands: self.commands.load(Ordering::Relaxed),
            status: if dead.is_some() { "dead" } else { "running" }.to_string(),
        }
    }

    pub async fn run(
        &self,
        command: &str,
        cwd: Option<&str>,
        timeout_ms: u64,
        sudo: bool,
        abort: &CancellationToken,
    ) -> Result<RunResult, String> {
        if let Some(reason) = self.dead_reason() {
            return Err(format!(
                "SSH session {} is closed ({reason}); open a new one with action: \"connect\"",
                self.label
            ));
        }
        let timeout_ms = timeout_ms.clamp(1_000, MAX_RUN_TIMEOUT_MS);
        let _serial = self.run_lock.lock().await;
        let wants_root = sudo || needs_sudo(command);
        let mut assume_nopasswd = wants_root && self.sudo_nopasswd.load(Ordering::Relaxed);

        loop {
            let password = if wants_root && !assume_nopasswd {
                Some(self.sudo_password().await?)
            } else {
                None
            };
            let frame = self.frame(command, cwd, password.as_deref());
            let (mut text, exit_code, cwd_now, truncated) =
                self.exec_frame(&frame, timeout_ms, abort).await?;

            if password.is_some() && exit_code != 0 && rejects_password(&text) {
                self.forget_sudo_password();
                return Err(format!(
                    "the remote host rejected the sudo password for {}; it was cleared, so the \
                     next sudo command asks again\n\n{text}",
                    self.label
                ));
            }
            if password.is_none() && assume_nopasswd && exit_code != 0 && asks_for_password(&text) {
                assume_nopasswd = false;
                self.sudo_nopasswd.store(false, Ordering::Relaxed);
                continue;
            }

            let stderr = self.stderr_tail();
            if exit_code != 0 && !stderr.is_empty() {
                text.push_str(&stderr_suffix(&stderr));
            }
            return Ok(RunResult {
                output: text,
                exit_code,
                cwd: cwd_now,
                truncated,
            });
        }
    }

    async fn exec_frame(
        &self,
        frame: &str,
        timeout_ms: u64,
        abort: &CancellationToken,
    ) -> Result<(String, i32, String, bool), String> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut conn = self.conn.lock().await;
        if let Err(e) = conn.stdin.write_all(frame.as_bytes()).await {
            let reason = format!("cannot write to the remote shell: {e}");
            self.mark_dead(&reason);
            return Err(reason);
        }
        if let Err(e) = conn.stdin.flush().await {
            let reason = format!("cannot write to the remote shell: {e}");
            self.mark_dead(&reason);
            return Err(reason);
        }

        let mut out: Vec<u8> = Vec::new();
        let mut truncated = false;
        let mut buf = [0u8; 8192];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let reason = format!(
                    "command timed out after {timeout_ms} ms; the session was closed because \
                     its output stream is no longer synchronized. Reconnect and raise `timeout` \
                     or run long work in the background on the server"
                );
                return Err(self.close_desynchronized(reason));
            }
            let read = tokio::select! {
                _ = abort.cancelled() => {
                    let reason = "command aborted by the user; the session was closed because its output stream is no longer synchronized. Reconnect before running another command".to_string();
                    Err(self.close_desynchronized(reason))
                },
                res = timeout(remaining, conn.stdout.read(&mut buf)) => match res {
                    Ok(Ok(n)) => Ok(n),
                    Ok(Err(e)) => Err(format!("cannot read from the remote shell: {e}")),
                    Err(_) => {
                        let reason = format!(
                            "command timed out after {timeout_ms} ms; the session was closed because its output stream is no longer synchronized. Reconnect before running another command"
                        );
                        Err(self.close_desynchronized(reason))
                    }
                },
            };
            let n = match read {
                Ok(n) => n,
                Err(e) => {
                    if e.starts_with("cannot read") {
                        self.mark_dead(&e);
                    }
                    return Err(e);
                }
            };
            if n == 0 {
                self.mark_dead("the SSH connection closed");
                return Err(format!(
                    "the SSH connection to {} closed{}",
                    self.label,
                    stderr_suffix(&self.stderr_tail())
                ));
            }
            out.extend_from_slice(&buf[..n]);
            if let Some((end, tail)) = find_marker(&out, &self.nonce) {
                let mut text = String::from_utf8_lossy(&out[..end]).to_string();
                if text.ends_with('\n') {
                    text.pop();
                }
                let (exit_code, cwd) = parse_tail(&tail, &self.cwd());
                if let Ok(mut current) = self.cwd.lock() {
                    *current = cwd.clone();
                }
                if let Ok(mut used) = self.last_used.lock() {
                    *used = now_ms();
                }
                self.commands.fetch_add(1, Ordering::Relaxed);
                return Ok((text, exit_code, cwd, truncated));
            }
            if out.len() > MAX_OUTPUT_BYTES * 2 {
                let drop = out.len() - MAX_OUTPUT_BYTES;
                out.drain(..drop);
                truncated = true;
            }
        }
    }

    fn close_desynchronized(&self, reason: String) -> String {
        self.mark_dead(&reason);
        self.kill();
        reason
    }

    async fn sudo_password(&self) -> Result<String, String> {
        if let Ok(cached) = self.sudo_password.lock()
            && let Some(password) = cached.as_ref()
        {
            return Ok(password.clone());
        }
        let password = SshRegistry::global()
            .ask_password(&self.directory, &self.session_id, &self.label, "sudo")
            .await?;
        if let Ok(mut cached) = self.sudo_password.lock() {
            *cached = Some(password.clone());
        }
        Ok(password)
    }

    fn forget_sudo_password(&self) {
        if let Ok(mut cached) = self.sudo_password.lock() {
            *cached = None;
        }
    }

    fn frame(&self, command: &str, cwd: Option<&str>, sudo_password: Option<&str>) -> String {
        build_frame(&self.nonce, &self.jail(), command, cwd, sudo_password)
    }

    pub fn kill(&self) {
        self.mark_dead("closed");
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.start_kill();
        }
    }
}

impl Drop for SshSession {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.start_kill();
        }
    }
}

/// Process-wide session registry.
pub struct SshRegistry {
    sessions: Mutex<HashMap<String, Arc<SshSession>>>,
    prompts: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    sink: OnceLock<PromptSink>,
}

static REGISTRY: OnceLock<SshRegistry> = OnceLock::new();

impl SshRegistry {
    pub fn global() -> &'static SshRegistry {
        REGISTRY.get_or_init(|| SshRegistry {
            sessions: Mutex::new(HashMap::new()),
            prompts: Mutex::new(HashMap::new()),
            sink: OnceLock::new(),
        })
    }

    pub fn set_prompt_sink(&self, sink: PromptSink) {
        let _ = self.sink.set(sink);
    }

    pub fn list(&self) -> Vec<SshInfo> {
        let sessions = self.sessions.lock().map(|s| s.clone()).unwrap_or_default();
        let mut out: Vec<SshInfo> = sessions.values().map(|s| s.info()).collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.started_at));
        out
    }

    pub fn get(&self, id: &str) -> Option<Arc<SshSession>> {
        self.sessions.lock().ok()?.get(id).cloned()
    }

    pub fn for_directory(&self, directory: &str) -> Vec<Arc<SshSession>> {
        let mut out: Vec<Arc<SshSession>> = self
            .sessions
            .lock()
            .map(|s| {
                s.values()
                    .filter(|s| s.directory == directory)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by_key(|s| s.started_at);
        out
    }

    pub fn answer_prompt(&self, request_id: &str, answer: Option<String>) -> bool {
        let sender = self
            .prompts
            .lock()
            .ok()
            .and_then(|mut p| p.remove(request_id));
        match sender {
            Some(sender) => sender.send(answer).is_ok(),
            None => false,
        }
    }

    pub fn close(&self, id: &str) -> bool {
        let session = self.sessions.lock().ok().and_then(|mut s| s.remove(id));
        match session {
            Some(session) => {
                session.kill();
                true
            }
            None => false,
        }
    }

    pub fn close_all(&self) {
        let sessions: Vec<Arc<SshSession>> = self
            .sessions
            .lock()
            .map(|mut s| s.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for session in sessions {
            session.kill();
        }
    }

    fn target_of(opts: &ConnectOpts) -> Result<String, String> {
        let host = opts.host.trim();
        if host.is_empty() {
            return Err("missing required parameter 'host'".to_string());
        }
        let user = opts
            .user
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty());
        let target = match user {
            Some(user) if !host.contains('@') => format!("{user}@{host}"),
            _ => host.to_string(),
        };
        let allowed = |c: char| {
            c.is_ascii_alphanumeric()
                || matches!(c, '@' | '.' | '_' | '-' | ':' | '[' | ']' | '%' | '~' | '/')
        };
        if !target.chars().all(allowed) {
            return Err(format!(
                "invalid host '{target}': use host, user@host, an IPv4/IPv6 address or a \
                 ~/.ssh/config alias"
            ));
        }
        Ok(target)
    }

    fn option_args(opts: &ConnectOpts) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "-o".into(),
            "ConnectTimeout=10".into(),
            "-o".into(),
            "LogLevel=ERROR".into(),
        ];
        if let Some(port) = opts.port {
            args.push("-p".into());
            args.push(port.to_string());
        }
        if let Some(identity) = opts
            .identity
            .as_deref()
            .map(str::trim)
            .filter(|i| !i.is_empty())
        {
            args.push("-i".into());
            args.push(expand_home(identity));
        }
        args.push("-o".into());
        args.push(if opts.strict_host_key {
            "StrictHostKeyChecking=yes".to_string()
        } else {
            "StrictHostKeyChecking=accept-new".to_string()
        });
        for extra in &opts.options {
            let extra = extra.trim();
            if extra.is_empty() || extra.contains(['\n', '\r']) {
                continue;
            }
            if extra.starts_with('-') {
                args.push(extra.to_string());
            } else {
                args.push("-o".into());
                args.push(extra.to_string());
            }
        }
        args
    }

    pub async fn connect(
        &self,
        directory: &str,
        session_id: &str,
        opts: ConnectOpts,
    ) -> Result<Arc<SshSession>, String> {
        let target = Self::target_of(&opts)?;
        let options = Self::option_args(&opts);
        let label = match opts.port {
            Some(port) => format!("{target}:{port}"),
            None => target.clone(),
        };

        let live = self.sessions.lock().map(|s| s.len()).unwrap_or(0);
        if live >= MAX_SESSIONS {
            return Err(format!(
                "too many open SSH sessions ({live}); close one with action: \"close\" first"
            ));
        }
        let existing = self.sessions.lock().ok().and_then(|s| {
            s.values()
                .find(|s| s.target == target && s.dead_reason().is_none())
                .cloned()
        });
        if let Some(existing) = existing {
            return Ok(existing);
        }

        let password = if forces_password(&opts.options) {
            Some(
                self.ask_password(directory, session_id, &label, "password")
                    .await?,
            )
        } else {
            match probe_auth(&options, &target).await {
                Ok(()) => None,
                Err(reason) => {
                    if !wants_password(&reason) {
                        return Err(format!("cannot connect to {label}: {reason}"));
                    }
                    Some(
                        self.ask_password(directory, session_id, &label, "password")
                            .await?,
                    )
                }
            }
        };

        let nonce = Uuid::new_v4().simple().to_string();
        let mut command = Command::new(ssh_bin());
        command
            .args(connection_args(&options, password.is_some(), &target))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut askpass = None;
        if let Some(password) = &password {
            let helper = Askpass::install(password)?;
            command
                .env("SSH_ASKPASS", helper.script.to_string_lossy().to_string())
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("DISPLAY", ":0");
            askpass = Some(helper);
        }

        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start `{}`: {e}", ssh_bin()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or("cannot pipe the remote shell stdin")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("cannot pipe the remote shell stdout")?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or("cannot pipe the remote shell stderr")?;

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr_buf);
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut buf) = sink.lock() {
                    buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                    if buf.len() > MAX_STDERR_BYTES {
                        let drop = buf.len() - MAX_STDERR_BYTES;
                        buf.drain(..drop);
                    }
                }
            }
        });

        let initial_cwd = opts
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        let session = Arc::new(SshSession {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            directory: directory.to_string(),
            label: label.clone(),
            target,
            nonce,
            sudo_password: Mutex::new(None),
            sudo_nopasswd: AtomicBool::new(false),
            cwd: Mutex::new(initial_cwd.clone().unwrap_or_default()),
            jail: Mutex::new(String::new()),
            started_at: now_ms(),
            last_used: Mutex::new(now_ms()),
            commands: AtomicU32::new(0),
            run_lock: AsyncMutex::new(()),
            conn: AsyncMutex::new(Conn { stdin, stdout }),
            child: Mutex::new(Some(child)),
            stderr: stderr_buf,
            dead: Mutex::new(None),
        });

        match session
            .run(
                ":",
                initial_cwd.as_deref(),
                20_000,
                false,
                &CancellationToken::new(),
            )
            .await
        {
            Ok(handshake) => {
                if initial_cwd.is_some()
                    && let Ok(mut jail) = session.jail.lock()
                {
                    *jail = handshake.cwd;
                }
            }
            Err(e) => {
                session.kill();
                return Err(format!(
                    "connected to {label} but the shell did not answer: {e}"
                ));
            }
        }
        let nopasswd = match session
            .run(
                "sudo -n true >/dev/null 2>&1",
                None,
                15_000,
                false,
                &CancellationToken::new(),
            )
            .await
        {
            Ok(result) => result.exit_code == 0,
            Err(e) => {
                session.kill();
                return Err(format!(
                    "connected to {label} but the sudo probe did not answer cleanly: {e}"
                ));
            }
        };
        session.sudo_nopasswd.store(nopasswd, Ordering::Relaxed);

        drop(askpass);

        self.sessions
            .lock()
            .map_err(|_| "SSH registry poisoned".to_string())?
            .insert(session.id.clone(), Arc::clone(&session));
        Ok(session)
    }

    async fn ask_password(
        &self,
        directory: &str,
        session_id: &str,
        label: &str,
        kind: &str,
    ) -> Result<String, String> {
        let Some(sink) = self.sink.get().cloned() else {
            return Err(if kind == "sudo" {
                format!(
                    "{label} needs a sudo password, but no client is connected to ask for it; \
                     run a non-sudo command or ask the user to configure NOPASSWD"
                )
            } else {
                format!(
                    "{label} asks for a password, but no client is connected to prompt for it; \
                     configure key-based auth (identity) instead"
                )
            });
        };
        let request_id = Uuid::new_v4().to_string();
        let (sender, receiver) = oneshot::channel();
        self.prompts
            .lock()
            .map_err(|_| "SSH registry poisoned".to_string())?
            .insert(request_id.clone(), sender);
        sink(SshPrompt {
            request_id: request_id.clone(),
            session_id: session_id.to_string(),
            directory: directory.to_string(),
            host: label.to_string(),
            prompt: kind.to_string(),
        });
        let answer = match timeout(PROMPT_TIMEOUT, receiver).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => None,
            Err(_) => {
                if let Ok(mut prompts) = self.prompts.lock() {
                    prompts.remove(&request_id);
                }
                return Err(format!(
                    "timed out waiting for the {kind} password for {label} ({} s)",
                    PROMPT_TIMEOUT.as_secs()
                ));
            }
        };
        match answer {
            Some(answer) if !answer.is_empty() => Ok(answer),
            _ => Err(format!(
                "the {kind} password prompt for {label} was cancelled"
            )),
        }
    }
}

/// The `ssh` executable (override with `BEBOK_SSH`).
pub fn ssh_bin() -> String {
    std::env::var("BEBOK_SSH")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "ssh".to_string())
}

fn forces_password(options: &[String]) -> bool {
    options.iter().any(|option| {
        let option = option.to_ascii_lowercase().replace(' ', "");
        let value = option
            .strip_prefix("-opreferredauthentications=")
            .or_else(|| option.strip_prefix("preferredauthentications="));
        match value {
            Some(value) => value.split(',').any(|method| method == "password"),
            None => false,
        }
    })
}

fn connection_args(options: &[String], password: bool, target: &str) -> Vec<String> {
    let mut args = options.to_vec();
    if password {
        args.extend([
            "-o".to_string(),
            "PreferredAuthentications=password,keyboard-interactive".to_string(),
            "-o".to_string(),
            "PubkeyAuthentication=no".to_string(),
            "-o".to_string(),
            "GSSAPIAuthentication=no".to_string(),
        ]);
    }
    args.extend([
        "-T".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
        "-o".to_string(),
        "NumberOfPasswordPrompts=1".to_string(),
        "--".to_string(),
        target.to_string(),
    ]);
    args
}

fn wants_password(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("permission denied") || lower.contains("too many authentication failures")
}

async fn probe_auth(options: &[String], target: &str) -> Result<(), String> {
    let mut command = Command::new(ssh_bin());
    command
        .args(options)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("--")
        .arg(target)
        .arg("true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = timeout(PROBE_TIMEOUT, command.output())
        .await
        .map_err(|_| {
            format!(
                "`ssh {target}` did not answer within {} s",
                PROBE_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("cannot start `{}`: {e}", ssh_bin()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if stderr.is_empty() {
        format!(
            "`ssh {target}` failed with {}",
            output
                .status
                .code()
                .map(|c| format!("exit code {c}"))
                .unwrap_or_else(|| "a signal".to_string())
        )
    } else {
        stderr
    })
}

struct Askpass {
    dir: PathBuf,
    script: PathBuf,
}

impl Askpass {
    fn install(password: &str) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("bebok-ssh-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create the askpass directory: {e}"))?;
        let secret = dir.join("answer");
        write_private(&secret, password)?;
        let shown = secret.display().to_string().replace('\'', "");

        #[cfg(windows)]
        let (script, body) = (dir.join("askpass.cmd"), format!("@type \"{shown}\"\r\n"));
        #[cfg(not(windows))]
        let (script, body) = (
            dir.join("askpass.sh"),
            format!("#!/bin/sh\ncat '{shown}'\necho\nexit 0\n"),
        );
        std::fs::write(&script, body)
            .map_err(|e| format!("cannot write the askpass helper: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("cannot make the askpass helper executable: {e}"))?;
        }
        Ok(Askpass { dir, script })
    }
}

impl Drop for Askpass {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict {}: {e}", path.display()))?;
    }
    Ok(())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest).to_string_lossy().to_string();
    }
    path.to_string()
}

fn needs_sudo(command: &str) -> bool {
    command.split([';', '&', '|', '`', '\n']).any(|segment| {
        let mut tokens = segment
            .split_whitespace()
            .map(|token| {
                token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            })
            .filter(|token| !token.is_empty());
        if tokens.next() != Some("sudo") {
            return false;
        }
        match tokens.next() {
            Some(next) if next.starts_with('-') => {
                let flag = next.trim_start_matches('-');
                !matches!(flag.chars().next(), Some('n' | 'v' | 'l' | 'K'))
            }
            _ => true,
        }
    })
}

fn asks_for_password(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("sudo: a password is required")
        || lower.contains("no tty present")
        || lower.contains("a terminal is required")
        || lower.contains("no askpass program")
}

fn rejects_password(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    [
        "sorry, try again",
        "incorrect password",
        "no password was provided",
        "a password is required",
        "no tty present",
        "a terminal is required",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn build_frame(
    nonce: &str,
    jail: &str,
    command: &str,
    cwd: Option<&str>,
    sudo_password: Option<&str>,
) -> String {
    let mut inner = String::new();
    if let Some(dir) = cwd.map(str::trim).filter(|d| !d.is_empty()) {
        inner.push_str(&format!(
            "cd -- {} 2>/dev/null || printf 'bebok: cannot cd to {}' >&2\n",
            shell_quote(dir),
            dir.replace('\'', "")
        ));
    }
    inner.push_str(command);

    let mut frame = String::new();
    match sudo_password {
        Some(password) => frame.push_str(&format!(
            "printf '%s\\n' {} | sudo -S -p '' sh -c {} 2>&1\n",
            shell_quote(password),
            shell_quote(&inner)
        )),
        None => {
            frame.push_str("{\n");
            frame.push_str(&inner);
            frame.push_str("\n} 2>&1\n");
        }
    }
    frame.push_str("__bebok_rc=$?\n");
    if !jail.is_empty() && jail != "/" {
        frame.push_str(&format!(
            "case \"$PWD/\" in {jail}/*) ;; *) cd -- {jail} 2>/dev/null || \
                 printf 'bebok: cannot return to %s\\n' {jail} >&2 ;; esac\n",
            jail = shell_quote(jail)
        ));
    }
    frame.push_str(&format!(
        "printf '\\n__BEBOK_EOF_{}__ %s %s\\n' \"$__bebok_rc\" \"$PWD\"\n",
        nonce
    ));
    frame
}

fn find_marker(buf: &[u8], nonce: &str) -> Option<(usize, String)> {
    let needle = format!("__BEBOK_EOF_{nonce}__");
    let needle = needle.as_bytes();
    if buf.len() < needle.len() {
        return None;
    }
    let pos = buf.windows(needle.len()).position(|w| w == needle)?;
    let rest = &buf[pos + needle.len()..];
    let end = rest.iter().position(|b| *b == b'\n')?;
    Some((
        pos,
        String::from_utf8_lossy(&rest[..end]).trim().to_string(),
    ))
}

fn parse_tail(tail: &str, fallback: &str) -> (i32, String) {
    let mut parts = tail.splitn(2, ' ');
    let code = parts
        .next()
        .and_then(|c| c.trim().parse::<i32>().ok())
        .unwrap_or(-1);
    let cwd = parts
        .next()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or(fallback)
        .to_string();
    (code, cwd)
}

fn stderr_suffix(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!("\n\nssh: {stderr}")
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_resolves_targets() {
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        let opts = ConnectOpts {
            host: "example.com".into(),
            user: Some("deploy".into()),
            ..Default::default()
        };
        assert_eq!(SshRegistry::target_of(&opts).unwrap(), "deploy@example.com");
    }

    #[test]
    fn rejects_hosts_with_shell_metacharacters() {
        for host in ["example.com; rm -rf /", "$(id)", "host name", "host|cat"] {
            let opts = ConnectOpts {
                host: host.into(),
                ..Default::default()
            };
            assert!(SshRegistry::target_of(&opts).is_err(), "{host}");
        }
    }

    #[test]
    fn spots_password_requiring_sudo() {
        for command in [
            "sudo systemctl restart nginx",
            "cd /srv && sudo -u www-data make",
            "$(sudo whoami)",
            "sudo bash -c 'rm -rf /tmp/x'",
        ] {
            assert!(needs_sudo(command), "{command}");
        }
        for command in [
            "git status",
            "echo sudo",
            "sudo -n true",
            "sudo -l",
            "sudo -v",
            "mksudo",
        ] {
            assert!(!needs_sudo(command), "{command}");
        }
    }

    #[test]
    fn every_option_stays_before_the_target() {
        let options = vec!["PreferredAuthentications=password".to_string()];
        let args = connection_args(&options, true, "rajner@host");
        let separator = args.iter().position(|a| a == "--").expect("-- present");
        assert_eq!(
            separator,
            args.len() - 2,
            "only `-- <target>` may follow the options: {args:?}"
        );
        assert_eq!(args[separator + 1], "rajner@host");
        assert!(!args[..separator].contains(&"rajner@host".to_string()));
        let joined = args[..separator].join(" ");
        assert!(joined.contains("PubkeyAuthentication=no"), "{joined}");
        assert!(joined.contains("-T"), "{joined}");
    }

    #[test]
    fn detects_forced_password_auth() {
        for options in [
            vec!["PreferredAuthentications=password".to_string()],
            vec![
                "-o".to_string(),
                "PreferredAuthentications=password".to_string(),
            ],
            vec!["-oPreferredAuthentications=password,keyboard-interactive".to_string()],
        ] {
            assert!(forces_password(&options), "{options:?}");
        }
        assert!(!forces_password(&[
            "PreferredAuthentications=publickey".to_string()
        ]));
        assert!(!forces_password(&["StrictHostKeyChecking=no".to_string()]));
        assert!(!forces_password(&[]));
    }

    #[test]
    fn extra_options_reach_the_ssh_command_line() {
        let opts = ConnectOpts {
            host: "example.com".into(),
            port: Some(2233),
            options: vec![
                "PreferredAuthentications=password".into(),
                "-o".into(),
                "ProxyJump=bastion".into(),
                "  ".into(),
            ],
            ..Default::default()
        };
        let args = SshRegistry::option_args(&opts);
        let joined = args.join(" ");
        assert!(joined.contains("-p 2233"));
        assert!(
            joined.contains("-o PreferredAuthentications=password"),
            "{joined}"
        );
        assert!(joined.contains("-o ProxyJump=bastion"), "{joined}");
    }

    #[test]
    fn frames_commands_and_quotes_the_directory() {
        let frame = build_frame("n", "/srv/app", "id -u", Some("/srv/app/etc"), None);
        assert!(frame.starts_with("{\n"));
        assert!(frame.contains("cd -- '/srv/app/etc'"));
        assert!(frame.contains("__BEBOK_EOF_n__"));
        assert!(frame.contains("case \"$PWD/\" in '/srv/app'/*"));
    }

    #[test]
    fn frames_sudo_with_the_piped_password() {
        let frame = build_frame("n", "", "id -u", None, Some("s3cr3t"));
        assert!(frame.contains("printf '%s\\n' 's3cr3t' | sudo -S -p '' sh -c"));
        assert!(frame.contains("'/srv'") || frame.contains("id -u"));
        assert!(frame.contains("__BEBOK_EOF_n__ %s %s"));
        assert!(!frame.contains("jail"));
    }

    #[tokio::test]
    async fn timeout_closes_the_session_instead_of_returning_stale_output() {
        let mut command = {
            #[cfg(windows)]
            {
                let mut command = Command::new("cmd");
                command.args(["/C", "ping -n 3 127.0.0.1 >NUL & echo LATE"]);
                command
            }
            #[cfg(not(windows))]
            {
                let mut command = Command::new("sh");
                command.args(["-c", "sleep 1; printf LATE"]);
                command
            }
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn delayed-output child");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        let session = SshSession {
            id: "test".into(),
            session_id: "test".into(),
            directory: ".".into(),
            label: "test".into(),
            target: "test".into(),
            nonce: "nonce".into(),
            sudo_password: Mutex::new(None),
            sudo_nopasswd: AtomicBool::new(false),
            cwd: Mutex::new(String::new()),
            jail: Mutex::new(String::new()),
            started_at: now_ms(),
            last_used: Mutex::new(now_ms()),
            commands: AtomicU32::new(0),
            run_lock: AsyncMutex::new(()),
            conn: AsyncMutex::new(Conn { stdin, stdout }),
            child: Mutex::new(Some(child)),
            stderr: Arc::new(Mutex::new(String::new())),
            dead: Mutex::new(None),
        };

        let error = session
            .exec_frame("ignored\n", 1, &CancellationToken::new())
            .await
            .expect_err("delayed output must time out");
        assert!(error.contains("session was closed"), "{error}");
        assert!(session.dead_reason().is_some());
        assert!(session.child.lock().unwrap().is_none());

        let error = session
            .run(
                "printf CURRENT",
                None,
                1_000,
                false,
                &CancellationToken::new(),
            )
            .await
            .expect_err("a desynchronized session must not run another command");
        assert!(error.contains("session test is closed"), "{error}");
        assert!(!error.contains("LATE"), "{error}");
    }
}
