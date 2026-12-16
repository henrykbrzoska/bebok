use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::stream::{BoxStream, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, mpsc, watch};

use crate::backend::{
    CliBackend, CliError, CliEvent, CliProbe, CliRequest, CliStreamState, PreparedTurn, ProfileDir,
    TurnScratch,
};
use crate::spec::CliSpec;

pub(crate) const STDERR_TAIL_LINES: usize = 200;
pub(crate) const EVENT_CHANNEL: usize = 64;
pub(crate) const LOG_ARG_CHARS: usize = 120;
pub(crate) const REAP_GRACE: Duration = Duration::from_secs(5);

/// A CLI command about to be spawned, as reported to the observer set with
/// [`set_command_observer`]. Arguments are already shortened (prompts are
#[derive(Debug, Clone)]
pub struct CliCommandInfo {
    pub backend: String,
    pub command_line: String,
    pub cwd: PathBuf,
    pub stdin_bytes: usize,
    pub stdin_preview: Option<String>,
}

const LOG_STDIN_CHARS: usize = 100_000;

pub(crate) fn stdin_preview(payload: &[u8]) -> String {
    let text = String::from_utf8_lossy(payload);
    truncate(text.trim(), LOG_STDIN_CHARS)
        .replace('\r', "")
        .replace('\n', "\\n")
}

type CommandObserver = Box<dyn Fn(&CliCommandInfo) + Send + Sync>;

static COMMAND_OBSERVER: std::sync::OnceLock<CommandObserver> = std::sync::OnceLock::new();

/// Report every spawned CLI command to `observer` (first call wins).
pub fn set_command_observer(observer: impl Fn(&CliCommandInfo) + Send + Sync + 'static) {
    let _ = COMMAND_OBSERVER.set(Box::new(observer));
}

/// Which side of a running CLI a [`CliOutput`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliOutputKind {
    Stdout,
    Stderr,
    Exit,
}

/// What a running CLI printed, as reported to the observer set with
/// [`set_output_observer`]. `text` is already shortened to one line.
#[derive(Debug, Clone)]
pub struct CliOutput {
    pub backend: String,
    pub pid: u32,
    pub kind: CliOutputKind,
    pub text: String,
}

const LOG_OUTPUT_CHARS: usize = 600;

type OutputObserver = Box<dyn Fn(&CliOutput) + Send + Sync>;

static OUTPUT_OBSERVER: std::sync::OnceLock<OutputObserver> = std::sync::OnceLock::new();

pub(crate) fn observe_command(info: CliCommandInfo) {
    if let Some(observer) = COMMAND_OBSERVER.get() {
        observer(&info);
    }
}

/// Report every stdout/stderr line and the exit of a spawned CLI to
/// `observer` (first call wins). Lines the backend marks as noise
pub fn set_output_observer(observer: impl Fn(&CliOutput) + Send + Sync + 'static) {
    let _ = OUTPUT_OBSERVER.set(Box::new(observer));
}

pub(crate) fn report_output(backend: &str, pid: u32, kind: CliOutputKind, text: &str) {
    if let Some(observer) = OUTPUT_OBSERVER.get() {
        observer(&CliOutput {
            backend: backend.to_string(),
            pid,
            kind,
            text: truncate(text.trim(), LOG_OUTPUT_CHARS)
                .replace('\r', "")
                .replace('\n', "\\n"),
        });
    }
}

pub(crate) fn render_command_line(program: &str, args: &[String]) -> String {
    std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .map(|part| quote_arg(&truncate(part, LOG_ARG_CHARS)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_arg(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./=:,@+%".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''").replace('\n', "\\n"))
    }
}
/// A running CLI: the parsed event stream plus the exit handle.
pub struct CliRun {
    pub input: Option<LiveInput>,
    pub events: BoxStream<'static, Result<CliEvent, CliError>>,
    pub exit: tokio::task::JoinHandle<Result<Option<i32>, CliError>>,
    pub profile_hash: Option<String>,
}

/// Handle for sending a message to a running CLI. Sending fails (returns
/// `false`) once the turn is over, so a stale handle is harmless.
#[derive(Clone)]
pub struct LiveInput {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    backend: Arc<dyn CliBackend>,
    probe: CliProbe,
}

impl std::fmt::Debug for LiveInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveInput").finish_non_exhaustive()
    }
}

impl LiveInput {
    pub(crate) fn new(
        tx: mpsc::UnboundedSender<Vec<u8>>,
        backend: Arc<dyn CliBackend>,
        probe: CliProbe,
    ) -> Self {
        Self { tx, backend, probe }
    }

    pub fn send(&self, text: &str) -> bool {
        match self.backend.live_message(text, &self.probe) {
            Some(bytes) => self.tx.send(bytes).is_ok(),
            None => false,
        }
    }
}

/// Where a provider publishes its [`LiveInput`] for the session's current turn.
pub type CliInputSlot = Arc<std::sync::Mutex<Option<LiveInput>>>;

/// What a resumed turn needs to know before its request is final: whether the
/// binary can resume at all, and the profile it would run with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumePreflight {
    pub resume_supported: bool,
    pub profile_hash: Option<String>,
}

/// Probe the binary and render the profile for `req`, without spawning
/// anything. The provider calls this before choosing between a tail-only
pub async fn preflight(
    backend: &dyn CliBackend,
    spec: &CliSpec,
    req: &CliRequest,
) -> Result<ResumePreflight, CliError> {
    let resolved = resolve_program(backend, spec)?;
    let probe = probe_binary(&resolved).await;
    let prepared = backend.prepare(spec, req, &probe, &ProfileDir::default())?;
    Ok(ResumePreflight {
        resume_supported: backend.resume_flag_available(&probe),
        profile_hash: prepared.profile_hash,
    })
}

struct ProcessShared {
    pid: u32,
    child: Mutex<Option<Child>>,
    _scratch: TurnScratch,
    finished: AtomicBool,
    timed_out: AtomicBool,
    killed: AtomicBool,
    saw_usage: AtomicBool,
}

struct ProcessGuard {
    shared: Arc<ProcessShared>,
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if self.shared.finished.load(Ordering::SeqCst) {
            return;
        }
        self.shared.killed.store(true, Ordering::SeqCst);
        tracing::debug!(
            pid = self.shared.pid,
            "CLI event stream dropped; killing the process tree"
        );
        kill_tree_blocking(self.shared.pid);
    }
}

/// Spawn the backend's command in `req.cwd` and stream parsed events.
pub async fn spawn_cli(
    backend: Arc<dyn CliBackend>,
    spec: CliSpec,
    req: CliRequest,
) -> Result<CliRun, CliError> {
    let resolved = resolve_program(backend.as_ref(), &spec)?;
    let probe = probe_binary(&resolved).await;
    let mut scratch = TurnScratch::default();
    let (requested, args) = backend.build_command(&spec, &req, &probe, &mut scratch)?;
    let prepared: PreparedTurn = backend.prepare(&spec, &req, &probe, &ProfileDir::default())?;
    let profile_hash = prepared.profile_hash.clone();
    let stdin_payload = prepared
        .stdin
        .clone()
        .or_else(|| backend.stdin_payload(&req, &probe));
    let live = stdin_payload.is_some() && backend.live_message("", &probe).is_some();
    let program = effective_program(&requested, &resolved);
    let args = args
        .into_iter()
        .chain(prepared.args_extra.clone())
        .collect();
    let (program, args) = prepare_command(&program, args);
    let timeout = spec.timeout();

    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(&req.cwd)
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.env_clear();
    for (key, value) in build_env(&prepared.env) {
        cmd.env(&key, &value);
    }
    apply_process_flags(&mut cmd);

    tracing::debug!(
        program = %program,
        argc = args.len(),
        cwd = %req.cwd.display(),
        stdin_bytes = stdin_payload.as_ref().map_or(0, Vec::len),
        "spawning CLI backend"
    );
    for (index, arg) in args.iter().enumerate() {
        tracing::debug!(index, arg = %truncate(arg, LOG_ARG_CHARS), "CLI argument");
    }
    if let Some(observer) = COMMAND_OBSERVER.get() {
        observer(&CliCommandInfo {
            backend: backend.id().to_string(),
            command_line: render_command_line(&program, &args),
            cwd: req.cwd.clone(),
            stdin_bytes: stdin_payload.as_ref().map_or(0, Vec::len),
            stdin_preview: stdin_payload.as_deref().map(stdin_preview),
        });
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| CliError::Spawn(format!("{program}: {e}")))?;
    let pid = child.id().unwrap_or(0);

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CliError::Spawn("CLI stdout pipe unavailable".into()))?;
    let stderr = child.stderr.take();

    let (turn_end_tx, turn_end_rx) = watch::channel(false);
    let mut input = None;
    if let (Some(payload), Some(mut stdin)) = (stdin_payload, child.stdin.take()) {
        let live_rx = if live {
            let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
            input = Some(LiveInput {
                tx,
                backend: Arc::clone(&backend),
                probe: probe.clone(),
            });
            Some(rx)
        } else {
            None
        };
        let mut ended = turn_end_rx.clone();
        tokio::spawn(async move {
            if let Err(err) = stdin.write_all(&payload).await {
                tracing::debug!(error = %err, "CLI stdin write failed");
            } else if let Some(mut rx) = live_rx {
                loop {
                    tokio::select! {
                        msg = rx.recv() => match msg {
                            Some(bytes) => {
                                if stdin.write_all(&bytes).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        },
                        _ = wait_done(&mut ended) => break,
                    }
                }
            }
            drop(stdin);
        });
    }

    let shared = Arc::new(ProcessShared {
        pid,
        child: Mutex::new(Some(child)),
        _scratch: scratch,
        finished: AtomicBool::new(false),
        timed_out: AtomicBool::new(false),
        killed: AtomicBool::new(false),
        saw_usage: AtomicBool::new(false),
    });

    let stderr_tail = Arc::new(Mutex::new(LineRing::new(STDERR_TAIL_LINES)));
    let backend_id = backend.id();
    let started = std::time::Instant::now();
    let stderr_task = stderr.map(|stderr| {
        let tail = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    report_output(backend_id, pid, CliOutputKind::Stderr, &line);
                }
                tail.lock().await.push(line);
            }
        })
    });

    let (tx, rx) = mpsc::channel::<Result<CliEvent, CliError>>(EVENT_CHANNEL);
    let (done_tx, done_rx) = watch::channel(false);

    let reader_backend = Arc::clone(&backend);
    let reader_shared = Arc::clone(&shared);
    let mut reader_done = done_rx.clone();
    let reader_tx = tx.clone();
    let reader_turn_end = turn_end_tx;
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut state = CliStreamState::default();
        'read: loop {
            if reader_shared.timed_out.load(Ordering::SeqCst) {
                break;
            }
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(err) => {
                    let _ = reader_tx.send(Err(CliError::Stream(err.to_string()))).await;
                    break;
                }
            };
            if !line.trim().is_empty() && reader_backend.log_line(&line) {
                report_output(backend_id, pid, CliOutputKind::Stdout, &line);
            }
            let primary = match reader_backend.parse_line(&line, &mut state) {
                Ok(primary) => primary,
                Err(err) => {
                    let _ = reader_tx.send(Err(err)).await;
                    break;
                }
            };
            let events = primary.into_iter().chain(state.pending.drain(..));
            for event in events {
                if matches!(event, CliEvent::Usage(_)) {
                    reader_shared.saw_usage.store(true, Ordering::SeqCst);
                    let _ = reader_turn_end.send(true);
                }
                if reader_tx.send(Ok(event)).await.is_err() {
                    break 'read;
                }
            }
            if let Some(message) = state.failure.take() {
                let _ = reader_tx.send(Err(CliError::RunFailed(message))).await;
                break;
            }
        }
        let _ = reader_turn_end.send(true);
        let _ = tokio::time::timeout(REAP_GRACE, wait_done(&mut reader_done)).await;
        drop(reader_tx);
    });

    let timeout_shared = Arc::clone(&shared);
    let timeout_tx = tx.clone();
    let mut timeout_done = done_rx;
    tokio::spawn(async move {
        let expired = tokio::select! {
            _ = tokio::time::sleep(timeout) => true,
            _ = wait_done(&mut timeout_done) => false,
        };
        if !expired {
            return;
        }
        timeout_shared.timed_out.store(true, Ordering::SeqCst);
        tracing::debug!(?timeout, pid, "CLI backend timed out; killing the tree");
        kill_tree(pid).await;
        let _ = timeout_tx.send(Err(CliError::Timeout(timeout))).await;
    });

    let exit_shared = Arc::clone(&shared);
    let exit_tail = Arc::clone(&stderr_tail);
    let exit = tokio::spawn(async move {
        let status = {
            let mut slot = exit_shared.child.lock().await;
            match slot.as_mut() {
                Some(child) => child.wait().await,
                None => {
                    return Err(CliError::Stream(
                        "CLI child handle was already consumed".to_string(),
                    ));
                }
            }
        };
        let status = status
            .map_err(|e| CliError::Stream(format!("failed to wait for the CLI process: {e}")));
        exit_shared.finished.store(true, Ordering::SeqCst);
        let _ = done_tx.send(true);

        if let Some(task) = stderr_task {
            let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
        }

        let status = match status {
            Ok(status) => status,
            Err(err) => {
                report_output(backend_id, pid, CliOutputKind::Exit, &err.to_string());
                return Err(err);
            }
        };
        let code = status.code();
        tracing::debug!(pid, code, "CLI backend exited");
        let how = if exit_shared.timed_out.load(Ordering::SeqCst) {
            " (timed out)"
        } else if exit_shared.killed.load(Ordering::SeqCst) {
            " (killed)"
        } else {
            ""
        };
        report_output(
            backend_id,
            pid,
            CliOutputKind::Exit,
            &format!(
                "exit code={}{how} after {} ms",
                code.map_or_else(|| "none".to_string(), |c| c.to_string()),
                started.elapsed().as_millis()
            ),
        );

        if exit_shared.timed_out.load(Ordering::SeqCst) {
            return Err(CliError::Timeout(timeout));
        }
        if exit_shared.killed.load(Ordering::SeqCst) {
            return Ok(None);
        }
        if code == Some(0) || exit_shared.saw_usage.load(Ordering::SeqCst) {
            return Ok(code);
        }
        let stderr = exit_tail.lock().await.tail();
        Err(CliError::Exit {
            status: code.unwrap_or(-1),
            stderr,
        })
    });

    let guard = ProcessGuard {
        shared: Arc::clone(&shared),
    };
    let events = futures::stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv().await.map(|item| (item, (rx, guard)))
    })
    .boxed();

    Ok(CliRun {
        input,
        events,
        exit,
        profile_hash,
    })
}

pub(crate) fn resolve_program(
    backend: &dyn CliBackend,
    spec: &CliSpec,
) -> Result<PathBuf, CliError> {
    if let Some(command) = spec
        .command
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        return Ok(PathBuf::from(command));
    }
    let env_var = backend.env_override();
    if let Ok(value) = std::env::var(env_var) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let names = backend.binary_names();
    for name in names {
        if let Some(path) = crate::discovery::which_on_path(name) {
            return Ok(path);
        }
    }
    Err(CliError::BinaryMissing {
        names: names.join(", "),
        env_var: env_var.to_string(),
    })
}

pub(crate) async fn probe_binary(resolved: &Path) -> CliProbe {
    CliProbe::from_features(crate::probe::probe_features(resolved).await)
}

pub(crate) async fn capture_stdout(
    binary: &Path,
    args: &[&str],
    timeout: Duration,
) -> Option<String> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let (program, argv) = prepare_command(&binary.to_string_lossy(), argv);
    let mut cmd = Command::new(&program);
    cmd.args(&argv)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    apply_process_flags(&mut cmd);

    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            Some(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        _ => None,
    }
}

pub(crate) fn effective_program(requested: &str, resolved: &Path) -> String {
    let requested = requested.trim();
    if is_bare_program_name(requested) {
        resolved.to_string_lossy().into_owned()
    } else {
        requested.to_string()
    }
}

fn is_bare_program_name(program: &str) -> bool {
    !program.is_empty() && !program.contains(['/', '\\']) && !program.contains(':')
}

fn needs_cmd_wrapper(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}

fn wrap_cmd(program: &str, args: Vec<String>) -> (String, Vec<String>) {
    let mut wrapped = Vec::with_capacity(args.len() + 2);
    wrapped.push("/C".to_string());
    wrapped.push(program.to_string());
    wrapped.extend(args);
    ("cmd".to_string(), wrapped)
}

pub(crate) fn prepare_command(program: &str, args: Vec<String>) -> (String, Vec<String>) {
    if cfg!(windows) && needs_cmd_wrapper(program) {
        wrap_cmd(program, args)
    } else {
        (program.to_string(), args)
    }
}

pub(crate) fn apply_process_flags(cmd: &mut Command) {
    platform::spawn_flags(cmd);
}

pub(crate) async fn wait_done(rx: &mut watch::Receiver<bool>) {
    loop {
        let done = *rx.borrow_and_update();
        if done {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

pub(crate) async fn kill_tree(pid: u32) {
    platform::kill_tree(pid).await;
}

pub(crate) fn kill_tree_blocking(pid: u32) {
    platform::kill_tree_blocking(pid);
}

#[cfg(windows)]
mod platform {
    use std::process::Stdio;

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn creation_flags() -> u32 {
        CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
    }

    pub(super) async fn kill_tree(pid: u32) {
        use std::os::windows::process::CommandExt;
        let mut cmd = tokio::process::Command::new("taskkill");
        cmd.args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.as_std_mut().creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.status().await;
    }

    pub(super) fn kill_tree_blocking(pid: u32) {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    pub(super) fn spawn_flags(cmd: &mut tokio::process::Command) {
        use std::os::windows::process::CommandExt;
        cmd.as_std_mut().creation_flags(creation_flags());
    }
}

#[cfg(not(any(windows, unix)))]
compile_error!(
    "bebok-cli-agents needs a process-control impl for this platform: add one next to the windows/unix `platform` modules in runner.rs"
);

#[cfg(unix)]
mod platform {
    use std::time::{Duration, Instant};

    const TERM_GRACE: Duration = Duration::from_secs(3);
    const POLL: Duration = Duration::from_millis(50);

    fn signal_group(pid: u32, signal: libc::c_int) {
        if pid <= 1 {
            return;
        }
        // SAFETY: plain kill(2) on a pgid we spawned; the kernel validates it.
        unsafe {
            libc::kill(-(pid as libc::pid_t), signal);
        }
    }

    fn pid_alive(pid: u32) -> bool {
        if pid <= 1 {
            return false;
        }
        // SAFETY: kill(2) with signal 0 has no side effects.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    pub(super) async fn kill_tree(pid: u32) {
        signal_group(pid, libc::SIGTERM);
        let deadline = Instant::now() + TERM_GRACE;
        while Instant::now() < deadline {
            if !pid_alive(pid) {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
        signal_group(pid, libc::SIGKILL);
    }

    pub(super) fn kill_tree_blocking(pid: u32) {
        signal_group(pid, libc::SIGTERM);
        let deadline = Instant::now() + TERM_GRACE;
        while Instant::now() < deadline {
            if !pid_alive(pid) {
                return;
            }
            std::thread::sleep(POLL);
        }
        signal_group(pid, libc::SIGKILL);
    }

    pub(super) fn spawn_flags(cmd: &mut tokio::process::Command) {
        use std::os::unix::process::CommandExt;
        cmd.as_std_mut().process_group(0);
    }
}

fn is_secret(key: &str) -> bool {
    let up = key.to_ascii_uppercase();
    up.contains("PASSWORD")
        || up.contains("API_KEY")
        || up.contains("TOKEN")
        || up.contains("SECRET")
        || up.contains("CREDENTIAL")
        || up == "BEBOK_PASSWORD"
}

fn is_cli_credential(key: &str) -> bool {
    matches!(
        key.to_ascii_uppercase().as_str(),
        "ANTHROPIC_API_KEY"
            | "ANTHROPIC_AUTH_TOKEN"
            | "CLAUDE_CODE_OAUTH_TOKEN"
            | "XAI_API_KEY"
            | "GROK_API_KEY"
    )
}

pub(crate) fn build_env(extra: &[(String, String)]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(key, _)| !is_secret(key) || is_cli_credential(key))
        .collect();
    for (key, value) in extra {
        env.retain(|(existing, _)| existing != key);
        env.push((key.clone(), value.clone()));
    }
    env
}

pub(crate) fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let clipped: String = text.chars().take(max_chars).collect();
    format!("{clipped}…")
}

#[derive(Debug)]
pub(crate) struct LineRing {
    lines: VecDeque<String>,
    cap: usize,
}

impl LineRing {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(cap.min(256)),
            cap,
        }
    }

    pub(crate) fn push(&mut self, line: String) {
        if self.cap == 0 {
            return;
        }
        while self.lines.len() >= self.cap {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    pub(crate) fn tail(&self) -> String {
        self.lines
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_cmd_inserts_interpreter_and_keeps_args() {
        let (program, args) = wrap_cmd(
            r"C:\npm\claude.cmd",
            vec!["--print".to_string(), "hello world".to_string()],
        );
        assert_eq!(program, "cmd");
        assert_eq!(
            args,
            vec![
                "/C".to_string(),
                r"C:\npm\claude.cmd".to_string(),
                "--print".to_string(),
                "hello world".to_string(),
            ]
        );
    }

    #[test]
    fn resolved_path_replaces_a_bare_program_name() {
        let resolved = Path::new("/usr/local/bin/claude");
        assert_eq!(
            effective_program("claude", resolved),
            "/usr/local/bin/claude"
        );
        assert_eq!(effective_program("/opt/claude", resolved), "/opt/claude");
        assert_eq!(effective_program("cmd", Path::new("cmd")), "cmd");
    }

    #[test]
    fn line_ring_keeps_only_the_tail() {
        let mut ring = LineRing::new(3);
        for line in ["1", "2", "3", "4", "5"] {
            ring.push(line.to_string());
        }
        assert_eq!(ring.tail(), "3\n4\n5");
    }

    #[test]
    fn secrets_are_scrubbed_but_cli_credentials_survive() {
        assert!(is_secret("OPENROUTER_API_KEY"));
        assert!(is_secret("BEBOK_TOKEN"));
        assert!(is_secret("GITHUB_TOKEN"));
        assert!(is_secret("DB_SECRET"));
        assert!(!is_secret("PATH"));
        assert!(is_cli_credential("ANTHROPIC_API_KEY"));
        assert!(is_cli_credential("CLAUDE_CODE_OAUTH_TOKEN"));
        assert!(is_cli_credential("XAI_API_KEY"));
        assert!(is_cli_credential("GROK_API_KEY"));
        assert!(!is_cli_credential("OPENROUTER_API_KEY"));
    }

    #[test]
    fn build_env_merges_extras_over_the_inherited_environment() {
        let env = build_env(&[
            (
                "BEBOK_HOOK_URL".to_string(),
                "http://127.0.0.1:1/x".to_string(),
            ),
            ("PATH".to_string(), "/tmp/overridden".to_string()),
        ]);
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert_eq!(
            get("BEBOK_HOOK_URL").as_deref(),
            Some("http://127.0.0.1:1/x")
        );
        assert_eq!(get("PATH").as_deref(), Some("/tmp/overridden"));
        assert_eq!(env.iter().filter(|(k, _)| k == "PATH").count(), 1);
        for (key, _) in &env {
            assert!(
                !is_secret(key) || is_cli_credential(key),
                "secret {key} leaked into the CLI env"
            );
        }
    }

    #[cfg(unix)]
    struct ShellBackend {
        script: &'static str,
        stdin: Option<Vec<u8>>,
    }

    #[cfg(unix)]
    impl CliBackend for ShellBackend {
        fn id(&self) -> &'static str {
            "shell-test"
        }
        fn label(&self) -> &'static str {
            "Shell test"
        }
        fn capabilities(&self) -> crate::backend::CliCapabilities {
            crate::backend::CliCapabilities::default()
        }
        fn default_models(&self) -> Vec<String> {
            Vec::new()
        }
        fn binary_names(&self) -> &'static [&'static str] {
            &["sh"]
        }
        fn env_override(&self) -> &'static str {
            "BEBOK_SHELL_TEST_BIN"
        }
        fn build_command(
            &self,
            _spec: &CliSpec,
            _req: &CliRequest,
            _probe: &CliProbe,
            _scratch: &mut TurnScratch,
        ) -> Result<(String, Vec<String>), CliError> {
            Ok(("sh".into(), vec!["-c".into(), self.script.into()]))
        }
        fn stdin_payload(&self, _req: &CliRequest, _probe: &CliProbe) -> Option<Vec<u8>> {
            self.stdin.clone()
        }
        fn parse_line(
            &self,
            line: &str,
            st: &mut CliStreamState,
        ) -> Result<Option<CliEvent>, CliError> {
            if line == "fail" {
                st.pending.push_back(CliEvent::Thinking("note".into()));
                st.failure = Some("boom".into());
                return Ok(Some(CliEvent::Text("before".into())));
            }
            Ok(Some(CliEvent::Text(line.to_string())))
        }
    }

    #[cfg(unix)]
    fn shell_spec() -> CliSpec {
        CliSpec {
            backend: "shell-test".into(),
            command: Some("/bin/sh".into()),
            args: Vec::new(),
            mode: crate::backend::CliMode::Agent,
            allow_write: false,
            timeout_secs: 30,
            max_turns: None,
            profile: Default::default(),
            profile_overrides: None,
            system_prompt_mode: Default::default(),
            bebok_tools: false,
        }
    }

    #[cfg(unix)]
    fn shell_request() -> CliRequest {
        CliRequest {
            prompt: String::new(),
            blocks: Vec::new(),
            system: None,
            model: None,
            cwd: std::env::temp_dir(),
            resume_key: None,
            write: false,
            max_turns: None,
            timeout: Duration::from_secs(30),
            extra_env: Vec::new(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdin_payload_reaches_the_child_and_then_eof() {
        let backend = Arc::new(ShellBackend {
            script: "cat",
            stdin: Some(b"one\ntwo\n".to_vec()),
        });
        let run = spawn_cli(backend, shell_spec(), shell_request())
            .await
            .expect("spawns");
        let events = tokio::time::timeout(Duration::from_secs(20), run.events.collect::<Vec<_>>())
            .await
            .expect("cat exits on EOF");
        let texts: Vec<String> = events
            .into_iter()
            .map(|event| match event {
                Ok(CliEvent::Text(text)) => text,
                other => panic!("unexpected event {other:?}"),
            })
            .collect();
        assert_eq!(texts, vec!["one".to_string(), "two".to_string()]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_stdin_write_does_not_hide_the_exit_status() {
        let backend = Arc::new(ShellBackend {
            script: "exit 3",
            stdin: Some(vec![b'x'; 1 << 20]),
        });
        let run = spawn_cli(backend, shell_spec(), shell_request())
            .await
            .expect("spawns");
        let events: Vec<_> = run.events.collect().await;
        assert!(events.is_empty(), "{events:?}");
        match run.exit.await.expect("supervisor joined") {
            Err(CliError::Exit { status: 3, .. }) => {}
            other => panic!("expected exit status 3, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn queued_events_come_before_the_run_failure() {
        let backend = Arc::new(ShellBackend {
            script: "printf 'fail\\n'",
            stdin: None,
        });
        let run = spawn_cli(backend, shell_spec(), shell_request())
            .await
            .expect("spawns");
        let events: Vec<_> = run.events.collect().await;
        assert_eq!(events.len(), 3, "{events:?}");
        assert!(matches!(&events[0], Ok(CliEvent::Text(t)) if t == "before"));
        assert!(matches!(&events[1], Ok(CliEvent::Thinking(t)) if t == "note"));
        assert!(matches!(&events[2], Err(CliError::RunFailed(m)) if m == "boom"));
    }
}
