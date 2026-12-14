//! Persistent CLI processes: a turn ends without the process ending.
//!
//! The one-shot path ([`crate::runner::spawn_cli`]) starts a CLI per turn and
//! treats its exit as the turn end. With `extra.persistent = true` a main
//! session keeps one CLI alive between turns instead: every turn is a user
//! message on its stdin, and the backend's turn-end marker
//! ([`CliBackend::is_turn_end`], Claude's `result` line) closes the turn while
//! the process waits for the next one. That saves the CLI's start-up (and its
//! re-read of the resumed conversation) on every turn.
//!
//! Rules this module keeps:
//!
//! - **One turn at a time** per process (`turn_lock`). A second turn waits for
//!   the first one, including the drain of an aborted turn.
//! - **Dropping a turn's stream does not kill the process**: the pool sends
//!   the backend's interrupt ([`CliBackend::interrupt_message`]) and drains the
//!   turn to its end marker. No marker within [`INTERRUPT_GRACE`] (or no
//!   interrupt message at all) = the process tree is killed.
//!   Verified on a live `claude`: an interrupt mid-turn answers a
//!   `control_response` (success), a `[Request interrupted by user]` user line
//!   and a normal `result`, and the process keeps running; the kill stays as
//!   the safety net for a CLI that does not.
//! - **Hard timeout per turn**, not per process: interrupt, then tree kill.
//! - **Key change = new process**: model, profile digest, write access, system
//!   prompt, flags and the rest of the request shape are hashed into the key; a
//!   turn with another key closes the old process and starts a new one that
//!   continues the conversation with `--resume <id>`.
//! - **A dead process is replaced** on the next turn, with `--resume`, exactly
//!   like a one-shot turn would do it.
//! - **No orphans**: idle processes are closed after `extra.idle_secs`, the
//!   oldest idle one goes when a project exceeds `extra.max_processes`, and
//!   session deletion, instance reload and engine shutdown close theirs. Every
//!   close is a tree kill; a dropped [`PersistentCli`] kills its tree too.
//!
//! The hook token: the managed profile's hooks authenticate with a token that
//! the engine issues and revokes per turn, but a long-lived process keeps the
//! environment it was spawned with. The pool therefore strips
//! `BEBOK_HOOK_TOKEN` from the spawn environment and points
//! `BEBOK_HOOK_TOKEN_FILE` at a 0600 file in the process's private scratch
//! directory, rewritten at every turn start and cleared at its end (so a hook
//! fired between turns is denied fail-closed).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use futures::StreamExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use crate::backend::CliProbe;
use crate::backend::{
    CliBackend, CliError, CliEvent, CliRequest, CliStreamState, ProfileDir, TurnScratch,
};
use crate::runner::{
    self, CliCommandInfo, CliOutputKind, CliRun, EVENT_CHANNEL, LineRing, LiveInput,
    STDERR_TAIL_LINES,
};
use crate::spec::{CliSpec, PersistentOpts};

/// How long an interrupted (aborted / timed-out) turn may take to print its
/// end marker before the process tree is killed.
pub const INTERRUPT_GRACE: Duration = Duration::from_secs(10);
/// How often the reaper looks for idle or dead processes.
const REAP_EVERY: Duration = Duration::from_secs(30);
/// Environment variable naming the hook-token file (read by `cli-hook`).
pub const HOOK_TOKEN_FILE_ENV: &str = "BEBOK_HOOK_TOKEN_FILE";
const HOOK_TOKEN_ENV: &str = "BEBOK_HOOK_TOKEN";
const HOOK_TOKEN_FILE: &str = "hook-token";

#[cfg(unix)]
mod platform {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::Path;

    /// Write `contents` to `path`, readable by the owner only. Written to a
    /// sibling first and renamed, so a hook never reads half a token.
    pub(super) fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(contents.as_bytes())?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp, path)
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::Path;

    /// Write `contents` to `path`. The scratch directory lives under the
    /// user's temp dir, whose ACL already limits it to that user.
    pub(super) fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, contents)?;
        // `rename` over an existing file is allowed on Windows (MoveFileEx
        // with REPLACE_EXISTING under the hood).
        std::fs::rename(&tmp, path)
    }
}

/// What the stdout reader hands to the turn that is currently running.
enum Out {
    Event(CliEvent),
    /// The CLI reported the run as failed (after the usage it still billed).
    Failed(String),
    /// The line just delivered closed the turn.
    TurnEnd,
}

/// One long-lived CLI process.
pub struct PersistentCli {
    key: u64,
    pid: u32,
    root: PathBuf,
    backend: Arc<dyn CliBackend>,
    probe: CliProbe,
    /// Everything written to stdin goes through here (turn payloads, live
    /// messages, interrupts), so writes never interleave.
    stdin_tx: mpsc::UnboundedSender<Vec<u8>>,
    /// Parsed stdout, consumed by the running turn.
    out_rx: Mutex<mpsc::Receiver<Out>>,
    /// Held (owned) by a turn from its start until its end marker was read.
    turn_lock: Arc<Mutex<()>>,
    /// The CLI's conversation id (from its init line).
    session_key: Arc<StdMutex<Option<String>>>,
    last_used: StdMutex<Instant>,
    /// Set once the process is gone (exited, killed or closed).
    dead: Arc<AtomicBool>,
    /// Never reused again; closed as soon as its running turn ends.
    retired: AtomicBool,
    exited: watch::Receiver<bool>,
    stderr_tail: Arc<Mutex<LineRing>>,
    token_file: PathBuf,
    /// Keeps the files the CLI read at startup (and the token file) alive.
    _scratch: TurnScratch,
}

impl std::fmt::Debug for PersistentCli {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersistentCli")
            .field("pid", &self.pid)
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl Drop for PersistentCli {
    fn drop(&mut self) {
        if !self.dead.swap(true, Ordering::SeqCst) && self.pid != 0 {
            runner::kill_tree_blocking(self.pid);
        }
    }
}

/// The process key a request runs under: everything that is fixed when the
/// CLI starts. The per-turn parts (prompt, resume id, hook token) are left
/// out, so two turns of one conversation share a key.
pub(crate) fn process_key(
    backend_id: &str,
    spec: &CliSpec,
    req: &CliRequest,
    profile_hash: Option<&str>,
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    backend_id.hash(&mut h);
    // `CliSpec` carries the flags (`--allowedTools` and friends through
    // `extra.args`), the profile mode and its overrides.
    format!("{spec:?}").hash(&mut h);
    req.system.hash(&mut h);
    req.model.hash(&mut h);
    req.write.hash(&mut h);
    req.max_turns.hash(&mut h);
    req.cwd.hash(&mut h);
    // The rendered profile: MCP servers, hooks, permission rules.
    profile_hash.hash(&mut h);
    let mut env: Vec<&(String, String)> = req
        .extra_env
        .iter()
        .filter(|(k, _)| k != HOOK_TOKEN_ENV)
        .collect();
    env.sort();
    env.hash(&mut h);
    h.finish()
}

impl PersistentCli {
    /// Start the CLI for `req` (its `resume_key`, if any, becomes `--resume`)
    /// without sending anything yet: the first turn is a stdin message too.
    async fn spawn(
        backend: Arc<dyn CliBackend>,
        spec: &CliSpec,
        req: &CliRequest,
        resolved: &Path,
        probe: CliProbe,
        key: u64,
    ) -> Result<Arc<Self>, CliError> {
        let mut scratch = TurnScratch::default();
        let (requested, args) = backend.build_command(spec, req, &probe, &mut scratch)?;
        let prepared = backend.prepare(spec, req, &probe, &ProfileDir::default())?;
        let program = runner::effective_program(&requested, resolved);
        let args = args
            .into_iter()
            .chain(prepared.args_extra.clone())
            .collect();
        let (program, args) = runner::prepare_command(&program, args);

        let token_file = scratch.dir()?.join(HOOK_TOKEN_FILE);
        platform::write_private(&token_file, "")
            .map_err(|e| CliError::Scratch(format!("{}: {e}", token_file.display())))?;
        let mut env: Vec<(String, String)> = prepared
            .env
            .iter()
            .filter(|(k, _)| k != HOOK_TOKEN_ENV)
            .cloned()
            .collect();
        if prepared.env.iter().any(|(k, _)| k == HOOK_TOKEN_ENV) {
            env.push((
                HOOK_TOKEN_FILE_ENV.to_string(),
                token_file.to_string_lossy().into_owned(),
            ));
        }

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .current_dir(&req.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd.env_clear();
        for (k, v) in runner::build_env(&env) {
            cmd.env(&k, &v);
        }
        runner::apply_process_flags(&mut cmd);
        tracing::debug!(program = %program, argc = args.len(), "spawning persistent CLI");
        runner::observe_command(CliCommandInfo {
            backend: backend.id().to_string(),
            command_line: runner::render_command_line(&program, &args),
            cwd: req.cwd.clone(),
            stdin_bytes: 0,
            stdin_preview: None,
        });

        let mut child = cmd
            .spawn()
            .map_err(|e| CliError::Spawn(format!("{program}: {e}")))?;
        let pid = child.id().unwrap_or(0);
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CliError::Spawn("CLI stdout pipe unavailable".into()))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| CliError::Spawn("CLI stdin pipe unavailable".into()))?;
        let stderr = child.stderr.take();
        let backend_id = backend.id();

        // stdin: one writer, fed by every producer through `stdin_tx`.
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(bytes) = stdin_rx.recv().await {
                if stdin.write_all(&bytes).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        // stderr: bounded tail for error reports.
        let stderr_tail = Arc::new(Mutex::new(LineRing::new(STDERR_TAIL_LINES)));
        if let Some(stderr) = stderr {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        runner::report_output(backend_id, pid, CliOutputKind::Stderr, &line);
                    }
                    tail.lock().await.push(line);
                }
            });
        }

        // stdout: parsed with one stream state per turn.
        let session_key = Arc::new(StdMutex::new(None::<String>));
        let (out_tx, out_rx) = mpsc::channel::<Out>(EVENT_CHANNEL);
        let reader_backend = Arc::clone(&backend);
        let reader_key = Arc::clone(&session_key);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut state = CliStreamState::default();
            'read: while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() && reader_backend.log_line(&line) {
                    runner::report_output(backend_id, pid, CliOutputKind::Stdout, &line);
                }
                let primary = match reader_backend.parse_line(&line, &mut state) {
                    Ok(primary) => primary,
                    Err(err) => {
                        if out_tx.send(Out::Failed(err.to_string())).await.is_err() {
                            break;
                        }
                        continue;
                    }
                };
                let events: Vec<CliEvent> =
                    primary.into_iter().chain(state.pending.drain(..)).collect();
                let mut end = false;
                for event in events {
                    if let CliEvent::SessionKey(k) = &event
                        && let Ok(mut slot) = reader_key.lock()
                    {
                        *slot = Some(k.clone());
                    }
                    end |= reader_backend.is_turn_end(&event);
                    if out_tx.send(Out::Event(event)).await.is_err() {
                        break 'read;
                    }
                }
                if let Some(message) = state.failure.take()
                    && out_tx.send(Out::Failed(message)).await.is_err()
                {
                    break;
                }
                if end {
                    if out_tx.send(Out::TurnEnd).await.is_err() {
                        break;
                    }
                    let key = state.session_key.take();
                    state = CliStreamState::default();
                    state.session_key = key;
                }
            }
            // Dropping `out_tx` tells the running turn the process is gone.
        });

        // Exit watcher: owns the child, records its death.
        let dead = Arc::new(AtomicBool::new(false));
        let (exited_tx, exited) = watch::channel(false);
        let exit_dead = Arc::clone(&dead);
        let started = Instant::now();
        tokio::spawn(async move {
            let status = child.wait().await;
            exit_dead.store(true, Ordering::SeqCst);
            let _ = exited_tx.send(true);
            let text = match status {
                Ok(status) => format!(
                    "persistent CLI exit code={} after {} ms",
                    status
                        .code()
                        .map_or_else(|| "none".to_string(), |c| c.to_string()),
                    started.elapsed().as_millis()
                ),
                Err(e) => e.to_string(),
            };
            runner::report_output(backend_id, pid, CliOutputKind::Exit, &text);
        });

        Ok(Arc::new(Self {
            key,
            pid,
            root: req.cwd.clone(),
            backend,
            probe,
            stdin_tx,
            out_rx: Mutex::new(out_rx),
            turn_lock: Arc::new(Mutex::new(())),
            session_key,
            last_used: StdMutex::new(Instant::now()),
            dead,
            retired: AtomicBool::new(false),
            exited,
            stderr_tail,
            token_file,
            _scratch: scratch,
        }))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_alive(&self) -> bool {
        !self.dead.load(Ordering::SeqCst) && !*self.exited.borrow()
    }

    /// Alive and not retired: may take another turn.
    fn reusable(&self) -> bool {
        self.is_alive() && !self.retired.load(Ordering::SeqCst)
    }

    /// No turn is running (or draining) right now.
    pub fn is_idle(&self) -> bool {
        self.turn_lock.try_lock().is_ok()
    }

    pub fn session_key(&self) -> Option<String> {
        self.session_key.lock().ok().and_then(|k| k.clone())
    }

    fn idle_for(&self) -> Duration {
        self.last_used
            .lock()
            .map(|t| t.elapsed())
            .unwrap_or_default()
    }

    fn touch(&self) {
        if let Ok(mut t) = self.last_used.lock() {
            *t = Instant::now();
        }
    }

    fn set_token(&self, token: &str) {
        if let Err(e) = platform::write_private(&self.token_file, token) {
            tracing::warn!(error = %e, pid = self.pid, "cannot write the CLI hook token file");
        }
    }

    /// Kill the process tree. Idempotent.
    pub async fn close(&self) {
        if !self.dead.swap(true, Ordering::SeqCst) && self.pid != 0 {
            tracing::debug!(pid = self.pid, "closing persistent CLI");
            runner::kill_tree(self.pid).await;
        }
    }
}

/// Fires when the consumer drops the turn's event stream.
struct DropSignal(Option<oneshot::Sender<()>>);

impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

impl PersistentCli {
    /// Run one turn: `payload` (the backend's stdin message for the turn) is
    /// written to the CLI and the returned run's events end at the backend's
    /// turn-end marker. Waits for a turn still running (or draining) on this
    /// process first: one turn at a time.
    ///
    /// The returned `exit` handle resolves when the turn is over for the
    /// caller (`Ok` at the turn-end marker, `Err(Timeout)` after the hard
    /// timeout); it never reports the process's own exit.
    pub async fn send_turn(
        self: &Arc<Self>,
        payload: Vec<u8>,
        hook_token: Option<String>,
        timeout: Duration,
    ) -> Result<CliRun, CliError> {
        let guard = Arc::clone(&self.turn_lock).lock_owned().await;
        if !self.is_alive() {
            return Err(CliError::Stream(
                "the persistent CLI process is gone".into(),
            ));
        }
        if let Some(token) = &hook_token {
            self.set_token(token);
        }
        self.touch();

        let (tx, rx) = mpsc::channel::<Result<CliEvent, CliError>>(EVENT_CHANNEL);
        // A turn of an existing conversation prints no init line: announce the
        // conversation id ourselves, so the caller can store it as before.
        if let Some(key) = self.session_key() {
            let _ = tx.try_send(Ok(CliEvent::SessionKey(key)));
        }
        let (input_tx, input_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let input = self
            .backend
            .live_message("", &self.probe)
            .is_some()
            .then(|| LiveInput::new(input_tx, Arc::clone(&self.backend), self.probe.clone()));

        if self.stdin_tx.send(payload).is_err() {
            return Err(CliError::Stream(
                "the persistent CLI no longer reads stdin".into(),
            ));
        }

        let (exit_tx, exit_rx) = oneshot::channel();
        let (gone_tx, gone_rx) = oneshot::channel();
        let this = Arc::clone(self);
        tokio::spawn(async move {
            this.drive_turn(guard, tx, input_rx, exit_tx, gone_rx, timeout)
                .await;
        });
        let exit = tokio::spawn(async move { exit_rx.await.unwrap_or(Ok(None)) });
        let signal = DropSignal(Some(gone_tx));
        let events = futures::stream::unfold((rx, signal), |(mut rx, signal)| async move {
            rx.recv().await.map(|item| (item, (rx, signal)))
        })
        .boxed();
        Ok(CliRun {
            input,
            events,
            exit,
            profile_hash: None,
        })
    }

    /// Ask the CLI to stop the running turn. `false` = it cannot be asked.
    fn interrupt(&self) -> bool {
        match self.backend.interrupt_message(&self.probe) {
            Some(bytes) => self.stdin_tx.send(bytes).is_ok(),
            None => false,
        }
    }

    /// Forward the turn's output to the caller until the turn-end marker,
    /// enforce the per-turn timeout and drain an abandoned turn.
    async fn drive_turn(
        self: Arc<Self>,
        _guard: tokio::sync::OwnedMutexGuard<()>,
        tx: mpsc::Sender<Result<CliEvent, CliError>>,
        mut input_rx: mpsc::UnboundedReceiver<Vec<u8>>,
        exit_tx: oneshot::Sender<Result<Option<i32>, CliError>>,
        mut gone_rx: oneshot::Receiver<()>,
        timeout: Duration,
    ) {
        let mut tx = Some(tx);
        let mut exit_tx = Some(exit_tx);
        let finish = |slot: &mut Option<oneshot::Sender<_>>, result| {
            if let Some(s) = slot.take() {
                let _ = s.send(result);
            }
        };
        let mut out = self.out_rx.lock().await;
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let grace = tokio::time::sleep(INTERRUPT_GRACE);
        tokio::pin!(grace);
        // Set once the turn was abandoned (dropped / timed out) and the CLI
        // was asked to stop: from then on only the end marker matters.
        let mut stopping = false;
        let mut timed_out = false;
        let mut gone = false;
        let mut input_open = true;

        // Abandon the turn: interrupt, or kill right away when that is not
        // possible. Returns whether the process was killed.
        macro_rules! stop {
            () => {
                if !stopping {
                    stopping = true;
                    let wait = if self.interrupt() {
                        INTERRUPT_GRACE
                    } else {
                        Duration::ZERO
                    };
                    grace.as_mut().reset(tokio::time::Instant::now() + wait);
                }
            };
        }

        loop {
            tokio::select! {
                item = out.recv() => match item {
                    Some(Out::Event(ev)) => {
                        if let Some(t) = &tx
                            && t.send(Ok(ev)).await.is_err()
                        {
                            tx = None;
                            stop!();
                        }
                    }
                    Some(Out::Failed(message)) => {
                        if let Some(t) = &tx {
                            let _ = t.send(Err(CliError::RunFailed(message))).await;
                        }
                    }
                    Some(Out::TurnEnd) => {
                        finish(&mut exit_tx, Ok(Some(0)));
                        break;
                    }
                    None => {
                        // The process is gone. Expected after our own kill;
                        // otherwise the turn failed (transient: the next
                        // attempt starts a fresh process with `--resume`).
                        self.dead.store(true, Ordering::SeqCst);
                        if !stopping && let Some(t) = &tx {
                            let stderr = self.stderr_tail.lock().await.tail();
                            let _ = t
                                .send(Err(CliError::Stream(format!(
                                    "the persistent CLI exited mid-turn: {stderr}"
                                ))))
                                .await;
                        }
                        finish(&mut exit_tx, Ok(None));
                        break;
                    }
                },
                msg = input_rx.recv(), if input_open => match msg {
                    // A mid-turn prompt (LiveInput) for this turn only.
                    Some(bytes) if !stopping => {
                        let _ = self.stdin_tx.send(bytes);
                    }
                    Some(_) => {}
                    None => input_open = false,
                },
                _ = &mut deadline, if !timed_out => {
                    timed_out = true;
                    tracing::debug!(?timeout, pid = self.pid, "persistent CLI turn timed out");
                    if let Some(t) = tx.take() {
                        let _ = t.try_send(Err(CliError::Timeout(timeout)));
                    }
                    finish(&mut exit_tx, Err(CliError::Timeout(timeout)));
                    stop!();
                }
                _ = &mut gone_rx, if !gone => {
                    // The caller dropped the stream (aborted turn).
                    gone = true;
                    tx = None;
                    finish(&mut exit_tx, Ok(None));
                    stop!();
                }
                _ = &mut grace, if stopping => {
                    tracing::debug!(pid = self.pid, "persistent CLI did not stop in time; killing the tree");
                    self.close().await;
                    finish(&mut exit_tx, Ok(None));
                    break;
                }
            }
        }
        // Between turns no hook may act for this session.
        self.set_token("");
        self.touch();
        if self.retired.load(Ordering::SeqCst) {
            self.close().await;
        }
    }
}

struct Entry {
    cli: Arc<PersistentCli>,
    idle: Duration,
}

/// The persistent CLI processes, one per main session.
#[derive(Default)]
pub struct SessionPool {
    entries: StdMutex<HashMap<String, Entry>>,
    reaper: OnceLock<()>,
}

impl std::fmt::Debug for SessionPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPool")
            .field("processes", &self.len())
            .finish()
    }
}

/// The engine-wide pool.
pub fn global() -> &'static SessionPool {
    static POOL: OnceLock<SessionPool> = OnceLock::new();
    POOL.get_or_init(SessionPool::default)
}

impl SessionPool {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Number of pooled processes.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// PID of the session's pooled process, if one is alive.
    pub fn pid_of(&self, session: &str) -> Option<u32> {
        self.lock()
            .get(session)
            .filter(|e| e.cli.is_alive())
            .map(|e| e.cli.pid())
    }

    /// Run `req` as one turn of `session`'s long-lived CLI.
    ///
    /// The process is reused when its key matches and it is still in the
    /// conversation `req` continues (`req.resume_key`); otherwise the old one
    /// is closed and a new one starts from `req` (so with `--resume` when
    /// there is a key). `Ok(None)` = the backend or the installed binary
    /// cannot keep a process between turns: run the turn one-shot instead.
    pub async fn run_turn(
        &self,
        backend: Arc<dyn CliBackend>,
        spec: &CliSpec,
        session: &str,
        opts: PersistentOpts,
        req: CliRequest,
    ) -> Result<Option<CliRun>, CliError> {
        let resolved = runner::resolve_program(backend.as_ref(), spec)?;
        let probe = runner::probe_binary(&resolved).await;
        if !backend.supports_persistent(&probe) {
            return Ok(None);
        }
        let prepared = backend.prepare(spec, &req, &probe, &ProfileDir::default())?;
        let Some(payload) = prepared
            .stdin
            .clone()
            .or_else(|| backend.stdin_payload(&req, &probe))
        else {
            return Ok(None);
        };
        let profile_hash = prepared.profile_hash.clone();
        let key = process_key(backend.id(), spec, &req, profile_hash.as_deref());
        let token = req
            .extra_env
            .iter()
            .find(|(k, _)| k == HOOK_TOKEN_ENV)
            .map(|(_, v)| v.clone());

        // A reused process can die while this turn waits for the previous
        // one to drain (a CLI that ignored the interrupt is tree-killed): then
        // start a replacement once, with `--resume`, instead of failing.
        let mut retried = false;
        let mut run = loop {
            let (reuse, stale) = {
                let mut entries = self.lock();
                match entries.get(session) {
                    Some(e)
                        if e.cli.reusable()
                            && e.cli.key == key
                            && req.resume_key.is_some()
                            && e.cli.session_key() == req.resume_key =>
                    {
                        (Some(Arc::clone(&e.cli)), None)
                    }
                    Some(_) => (None, entries.remove(session).map(|e| e.cli)),
                    None => (None, None),
                }
            };
            if let Some(stale) = stale {
                tracing::debug!(
                    pid = stale.pid(),
                    session,
                    "replacing persistent CLI (key changed or process gone)"
                );
                stale.close().await;
            }
            let reuse_hit = reuse.is_some();
            let cli = match reuse {
                Some(cli) => cli,
                None => {
                    let cli = PersistentCli::spawn(
                        Arc::clone(&backend),
                        spec,
                        &req,
                        &resolved,
                        probe.clone(),
                        key,
                    )
                    .await?;
                    self.lock().insert(
                        session.to_string(),
                        Entry {
                            cli: Arc::clone(&cli),
                            idle: opts.idle(),
                        },
                    );
                    cli
                }
            };
            self.enforce_limit(&cli.root, opts.max_processes, session)
                .await;
            self.ensure_reaper();

            let reused = reuse_hit;
            match cli
                .send_turn(payload.clone(), token.clone(), spec.timeout())
                .await
            {
                Ok(run) => break run,
                Err(_) if reused && !retried && !cli.is_alive() => {
                    retried = true;
                    let mut entries = self.lock();
                    if entries
                        .get(session)
                        .is_some_and(|e| Arc::ptr_eq(&e.cli, &cli))
                    {
                        entries.remove(session);
                    }
                }
                Err(e) => return Err(e),
            }
        };
        run.profile_hash = profile_hash;
        Ok(Some(run))
    }

    /// Close the oldest idle processes of `root` beyond `max`.
    async fn enforce_limit(&self, root: &Path, max: usize, keep: &str) {
        loop {
            let victim = {
                let mut entries = self.lock();
                let same_root = entries.values().filter(|e| e.cli.root == root).count();
                if same_root <= max {
                    return;
                }
                let oldest = entries
                    .iter()
                    .filter(|(s, e)| s.as_str() != keep && e.cli.root == root && e.cli.is_idle())
                    .max_by_key(|(_, e)| e.cli.idle_for())
                    .map(|(s, _)| s.clone());
                match oldest {
                    Some(s) => entries.remove(&s).map(|e| e.cli),
                    // Every other process is mid-turn: allow the overshoot.
                    None => return,
                }
            };
            if let Some(cli) = victim {
                tracing::debug!(
                    pid = cli.pid(),
                    "closing the oldest idle persistent CLI (limit)"
                );
                cli.close().await;
            }
        }
    }

    /// Close idle-expired and dead processes.
    pub async fn reap(&self) {
        let victims: Vec<Arc<PersistentCli>> = {
            let mut entries = self.lock();
            let expired: Vec<String> = entries
                .iter()
                .filter(|(_, e)| {
                    !e.cli.is_alive() || (e.cli.is_idle() && e.cli.idle_for() > e.idle)
                })
                .map(|(s, _)| s.clone())
                .collect();
            expired
                .into_iter()
                .filter_map(|s| entries.remove(&s).map(|e| e.cli))
                .collect()
        };
        for cli in victims {
            cli.close().await;
        }
    }

    /// Start the periodic reaper of the global pool (once). Other pools (tests)
    /// call [`Self::reap`] themselves.
    fn ensure_reaper(&self) {
        if !std::ptr::eq(self, global()) {
            return;
        }
        self.reaper.get_or_init(|| {
            tokio::spawn(async {
                let mut tick = tokio::time::interval(REAP_EVERY);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tick.tick().await;
                    global().reap().await;
                }
            });
        });
    }

    async fn close_where(&self, pred: impl Fn(&str, &PersistentCli) -> bool) -> usize {
        let victims: Vec<Arc<PersistentCli>> = {
            let mut entries = self.lock();
            let keys: Vec<String> = entries
                .iter()
                .filter(|(s, e)| pred(s, &e.cli))
                .map(|(s, _)| s.clone())
                .collect();
            keys.into_iter()
                .filter_map(|s| entries.remove(&s).map(|e| e.cli))
                .collect()
        };
        let n = victims.len();
        for cli in victims {
            cli.close().await;
        }
        n
    }

    /// Close the session's process (session deleted).
    pub async fn close_session(&self, session: &str) -> usize {
        self.close_where(|s, _| s == session).await
    }

    /// Retire every process running in `root` (instance reloaded: its config,
    /// and so possibly every key, changed). Idle ones close now; one in the
    /// middle of a turn finishes it and closes right after.
    pub async fn close_root(&self, root: &Path) -> usize {
        let busy = {
            let entries = self.lock();
            let mut n = 0;
            for e in entries.values().filter(|e| e.cli.root == root) {
                e.cli.retired.store(true, Ordering::SeqCst);
                if !e.cli.is_idle() {
                    n += 1;
                }
            }
            n
        };
        // Busy ones leave the map too; their turn task holds the last `Arc`.
        let mut closed = 0;
        let victims: Vec<Arc<PersistentCli>> = {
            let mut entries = self.lock();
            let keys: Vec<String> = entries
                .iter()
                .filter(|(_, e)| e.cli.root == root)
                .map(|(s, _)| s.clone())
                .collect();
            keys.into_iter()
                .filter_map(|s| entries.remove(&s).map(|e| e.cli))
                .collect()
        };
        for cli in victims {
            if cli.is_idle() {
                cli.close().await;
                closed += 1;
            }
        }
        closed + busy
    }

    /// Close everything (engine shutdown).
    pub async fn close_all(&self) -> usize {
        self.close_where(|_, _| true).await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::backend::CliCapabilities;

    /// A CLI that keeps reading stdin: it announces conversation `S1` and its
    /// argv at start, answers each prompt line with `got:<line> pid:<pid>`
    /// and ends the turn with `end`. `hang` answers nothing (until an
    /// `interrupt` line ends the turn), `deaf` stops reading stdin for good (an
    /// interrupt is never answered), `die` exits mid-turn.
    const SCRIPT: &str = r#"echo "sid:S1"
echo "args:$*"
while IFS= read -r l; do
  case "$l" in
    hang) ;;
    deaf) while :; do sleep 1; done ;;
    interrupt) echo end ;;
    die) exit 3 ;;
    *) echo "got:$l pid:$$"; echo end ;;
  esac
done"#;

    struct LoopBackend;

    impl CliBackend for LoopBackend {
        fn id(&self) -> &'static str {
            "loop-test"
        }
        fn label(&self) -> &'static str {
            "Loop test"
        }
        fn capabilities(&self) -> CliCapabilities {
            CliCapabilities::default()
        }
        fn default_models(&self) -> Vec<String> {
            Vec::new()
        }
        fn binary_names(&self) -> &'static [&'static str] {
            &["sh"]
        }
        fn env_override(&self) -> &'static str {
            "BEBOK_LOOP_TEST_BIN"
        }
        fn build_command(
            &self,
            _spec: &CliSpec,
            req: &CliRequest,
            _probe: &CliProbe,
            _scratch: &mut TurnScratch,
        ) -> Result<(String, Vec<String>), CliError> {
            let mut args = vec!["-c".into(), SCRIPT.into(), "sh".into()];
            if let Some(k) = &req.resume_key {
                args.push("--resume".into());
                args.push(k.clone());
            }
            Ok(("sh".into(), args))
        }
        fn stdin_payload(&self, req: &CliRequest, _probe: &CliProbe) -> Option<Vec<u8>> {
            Some(format!("{}\n", req.prompt).into_bytes())
        }
        fn parse_line(
            &self,
            line: &str,
            _st: &mut CliStreamState,
        ) -> Result<Option<CliEvent>, CliError> {
            Ok(Some(match line.strip_prefix("sid:") {
                Some(k) => CliEvent::SessionKey(k.to_string()),
                None => CliEvent::Text(line.to_string()),
            }))
        }
        fn is_turn_end(&self, ev: &CliEvent) -> bool {
            matches!(ev, CliEvent::Text(t) if t == "end")
        }
        fn supports_persistent(&self, _probe: &CliProbe) -> bool {
            true
        }
        fn interrupt_message(&self, _probe: &CliProbe) -> Option<Vec<u8>> {
            Some(b"interrupt\n".to_vec())
        }
    }

    fn spec() -> CliSpec {
        CliSpec {
            backend: "loop-test".into(),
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

    fn req(prompt: &str, resume: Option<&str>, model: Option<&str>) -> CliRequest {
        CliRequest {
            prompt: prompt.into(),
            blocks: Vec::new(),
            system: None,
            model: model.map(str::to_string),
            cwd: std::env::temp_dir(),
            resume_key: resume.map(str::to_string),
            write: false,
            max_turns: None,
            timeout: Duration::from_secs(30),
            extra_env: Vec::new(),
        }
    }

    fn opts() -> PersistentOpts {
        PersistentOpts {
            enabled: true,
            ..PersistentOpts::default()
        }
    }

    /// Run one turn to its end and return its text lines.
    async fn turn(pool: &SessionPool, r: CliRequest) -> Vec<String> {
        let run = pool
            .run_turn(Arc::new(LoopBackend), &spec(), "s", opts(), r)
            .await
            .expect("turn starts")
            .expect("pooled");
        let items: Vec<_> = tokio::time::timeout(Duration::from_secs(10), run.events.collect())
            .await
            .expect("turn ends");
        items
            .into_iter()
            .filter_map(|i| match i {
                Ok(CliEvent::Text(t)) => Some(t),
                Ok(_) => None,
                Err(e) => Some(format!("ERR {e}")),
            })
            .collect()
    }

    #[tokio::test]
    async fn two_turns_share_one_process() {
        let pool = SessionPool::new();
        let first = turn(&pool, req("a", None, None)).await;
        let pid = pool.pid_of("s").expect("alive");
        assert!(first.contains(&format!("got:a pid:{pid}")), "{first:?}");
        let second = turn(&pool, req("b", Some("S1"), None)).await;
        assert!(second.contains(&format!("got:b pid:{pid}")), "{second:?}");
        assert_eq!(pool.pid_of("s"), Some(pid));
        pool.close_all().await;
    }

    #[tokio::test]
    async fn key_change_restarts_with_resume() {
        let pool = SessionPool::new();
        turn(&pool, req("a", None, None)).await;
        let pid = pool.pid_of("s").expect("alive");
        let out = turn(&pool, req("b", Some("S1"), Some("other-model"))).await;
        let new_pid = pool.pid_of("s").expect("alive");
        assert_ne!(pid, new_pid);
        assert!(out.contains(&"args:--resume S1".to_string()), "{out:?}");
        assert!(out.contains(&format!("got:b pid:{new_pid}")), "{out:?}");
        pool.close_all().await;
    }

    #[tokio::test]
    async fn dead_process_restarts_with_resume() {
        let pool = SessionPool::new();
        turn(&pool, req("a", None, None)).await;
        let pid = pool.pid_of("s").expect("alive");
        let crashed = turn(&pool, req("die", Some("S1"), None)).await;
        assert!(crashed.iter().any(|l| l.starts_with("ERR")), "{crashed:?}");
        let out = turn(&pool, req("b", Some("S1"), None)).await;
        let new_pid = pool.pid_of("s").expect("alive");
        assert_ne!(pid, new_pid);
        assert!(out.contains(&"args:--resume S1".to_string()), "{out:?}");
        pool.close_all().await;
    }

    #[tokio::test]
    async fn dropping_the_stream_interrupts_without_killing() {
        let pool = SessionPool::new();
        turn(&pool, req("a", None, None)).await;
        let pid = pool.pid_of("s").expect("alive");
        let run = pool
            .run_turn(
                Arc::new(LoopBackend),
                &spec(),
                "s",
                opts(),
                req("hang", Some("S1"), None),
            )
            .await
            .expect("starts")
            .expect("pooled");
        drop(run);
        // The next turn waits for the interrupted one to drain, then runs on
        // the same process.
        let out = turn(&pool, req("b", Some("S1"), None)).await;
        assert!(out.contains(&format!("got:b pid:{pid}")), "{out:?}");
        assert_eq!(pool.pid_of("s"), Some(pid));
        pool.close_all().await;
        assert_eq!(pool.pid_of("s"), None);
    }

    #[tokio::test]
    async fn reaper_closes_an_idle_process() {
        let pool = SessionPool::new();
        let short = PersistentOpts {
            idle_secs: 1,
            ..opts()
        };
        let run = pool
            .run_turn(
                Arc::new(LoopBackend),
                &spec(),
                "s",
                short,
                req("a", None, None),
            )
            .await
            .expect("starts")
            .expect("pooled");
        let _: Vec<_> = tokio::time::timeout(Duration::from_secs(10), run.events.collect())
            .await
            .expect("turn ends");
        assert!(pool.pid_of("s").is_some());
        pool.reap().await;
        assert!(pool.pid_of("s").is_some(), "not idle long enough yet");
        tokio::time::sleep(Duration::from_millis(1200)).await;
        pool.reap().await;
        assert_eq!(pool.pid_of("s"), None);
    }

    #[tokio::test]
    async fn turn_timeout_kills_a_cli_that_ignores_the_interrupt() {
        let pool = SessionPool::new();
        // The pool takes the turn timeout from the spec, not the request; all
        // turns share it so the process key never changes.
        let mut quick = spec();
        quick.timeout_secs = 1;
        let start = |prompt: &'static str| {
            let pool = &pool;
            let quick = &quick;
            async move {
                pool.run_turn(
                    Arc::new(LoopBackend),
                    quick,
                    "s",
                    opts(),
                    req(prompt, Some("S1"), None),
                )
                .await
                .expect("starts")
                .expect("pooled")
            }
        };
        let first = start("a").await;
        let _: Vec<_> = tokio::time::timeout(Duration::from_secs(10), first.events.collect())
            .await
            .expect("turn ends");
        let pid = pool.pid_of("s").expect("alive");

        let deaf = start("deaf").await;
        let exit = tokio::time::timeout(Duration::from_secs(5), deaf.exit)
            .await
            .expect("the caller sees the timeout right away")
            .expect("exit task");
        assert!(matches!(exit, Err(CliError::Timeout(_))), "{exit:?}");
        drop(deaf.events);
        assert_eq!(pool.pid_of("s"), Some(pid), "interrupted, not killed yet");

        // The next turn waits out the interrupt grace, by which time the deaf
        // process was tree-killed; it is replaced, with `--resume`.
        let next = tokio::time::timeout(INTERRUPT_GRACE + Duration::from_secs(10), async {
            let run = start("b").await;
            run.events.collect::<Vec<_>>().await
        })
        .await
        .expect("the next turn runs after the kill");
        let out: Vec<String> = next
            .into_iter()
            .filter_map(|e| match e {
                Ok(CliEvent::Text(t)) => Some(t),
                _ => None,
            })
            .collect();
        let new_pid = pool.pid_of("s").expect("alive");
        assert_ne!(pid, new_pid);
        assert!(out.contains(&"args:--resume S1".to_string()), "{out:?}");
        pool.close_all().await;
    }

    #[test]
    fn process_key_ignores_the_per_turn_parts() {
        let s = spec();
        let mut a = req("a", None, None);
        let mut b = req("b", Some("S1"), None);
        a.extra_env = vec![(HOOK_TOKEN_ENV.into(), "t1".into())];
        b.extra_env = vec![(HOOK_TOKEN_ENV.into(), "t2".into())];
        assert_eq!(
            process_key("x", &s, &a, None),
            process_key("x", &s, &b, None)
        );
        let c = req("a", None, Some("m"));
        assert_ne!(
            process_key("x", &s, &a, None),
            process_key("x", &s, &c, None)
        );
        assert_ne!(
            process_key("x", &s, &a, Some("p1")),
            process_key("x", &s, &a, Some("p2"))
        );
    }
}
