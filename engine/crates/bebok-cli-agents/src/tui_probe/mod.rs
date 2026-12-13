//! TUI probe: ask a CLI (Claude Code) for its model list through its own
//! interactive `/model` picker, in a throwaway PTY.
//!
//! Wired into `provider.rs::list_cli_models` (WP4) through
//! [`probe_models_cached`]. The probe is mode-independent: it receives only the
//! binary path and the backend's static screen description, never a spec or a
//! profile, so `bebok`, `user` and `isolated` providers read the same picker.
//!
//! The contract is deliberately narrow:
//!
//! - [`probe_models`] returns `Some(models)` only when the picker was seen,
//!   stayed stable, and parsed into a non-empty list. **Every** anomaly —
//!   login wall, theme picker, update nag, unknown screen, timeout, spawn
//!   failure, child exit — is `None`, never an error. A probe that cannot
//!   recognise the screen must not guess.
//! - The child runs in an empty temp dir, so Claude's trust-folder prompt
//!   (if any) is answered there, never against the user's project.
//! - The child is always cleaned up: graceful `Ctrl-C` ×4, then a hard
//!   tree-kill. Dropping/cancelling the future also kills it (see
//!   [`ProbeGuard`]).
//!
//! State machine: `TrustPrompt` → `\r` → `InputReady` → `/model` + pause +
//! `\r` → `ModelPicker` (stable ~300 ms) → snapshot + parse.

#![cfg(not(target_os = "android"))]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use portable_pty::{Child, CommandBuilder, PtySize};

use crate::runner::{build_env, prepare_command};

pub mod screens;

/// Terminal geometry for the probe PTY.
const COLS: u16 = 120;
const ROWS: u16 = 40;
/// Hard ceiling for the whole probe.
const GLOBAL_TIMEOUT: Duration = Duration::from_secs(20);
/// Per-step ceilings (each step restarts its own clock).
const TRUST_TIMEOUT: Duration = Duration::from_secs(6);
const INPUT_TIMEOUT: Duration = Duration::from_secs(8);
const PICKER_TIMEOUT: Duration = Duration::from_secs(8);
/// Pause between typing `/model` and pressing Enter.
const MODEL_TYPE_PAUSE: Duration = Duration::from_millis(300);
/// Resend the trust answer while the trust screen is unchanged (cold starts
/// can drop the first keys).
const TRUST_RESEND: Duration = Duration::from_millis(500);
/// The picker must not change for this long before we snapshot it.
const PICKER_STABLE: Duration = Duration::from_millis(300);
/// Graceful shutdown: `Ctrl-C` every this long, up to this many times.
const CTRL_C_INTERVAL: Duration = Duration::from_millis(150);
const CTRL_C_COUNT: usize = 4;
/// After the last `Ctrl-C`, wait this long for exit before the hard kill.
const EXIT_GRACE: Duration = Duration::from_secs(3);
/// Poll cadence of the async state machine.
const POLL: Duration = Duration::from_millis(25);
/// Reader chunk size.
const READ_CHUNK: usize = 8192;

/// What the probe is looking for on screen. Configurable so WP4 (and tests)
/// can drive the same engine against a fake binary without touching the
/// Claude-specific strings.
#[derive(Debug, Clone)]
pub struct TuiModelProbe {
    /// Substrings (case-insensitive) that mark the trust-folder prompt.
    pub trust_markers: Vec<String>,
    /// Substrings (case-insensitive) that mark the ready input box.
    pub input_markers: Vec<String>,
    /// Substrings (case-insensitive) that mark the model picker.
    pub picker_markers: Vec<String>,
    /// Substrings (case-insensitive) that abort the probe immediately
    /// (login wall, theme picker, update nag, …).
    pub abort_markers: Vec<String>,
    /// How to extract model ids from a picker snapshot. `None` keeps the
    /// built-in Claude-style parser ([`parse_model_picker`]).
    pub parse: Option<fn(&str) -> Vec<String>>,
}

impl Default for TuiModelProbe {
    fn default() -> Self {
        Self {
            trust_markers: vec![
                "do you trust the files in this folder".into(),
                "trust this folder".into(),
                "is this a project you created".into(),
            ],
            // Real 2.1.330 chat screen has no "> " prompt and no "try / type
            // /help" hints: the input box is a `───❯` rule plus the
            // "auto mode on (shift+tab to cycle) · ← for agents" status line.
            input_markers: vec![
                "auto mode on".into(),
                "for agents".into(),
                "shift+tab".into(),
            ],
            picker_markers: vec![
                "select model".into(),
                "choose a model".into(),
                "your pick is the default".into(),
            ],
            abort_markers: vec![
                "please log in".into(),
                "login to continue".into(),
                "choose a theme".into(),
                "select a theme".into(),
                "update available".into(),
                "new version available".into(),
            ],
            parse: None,
        }
    }
}

impl TuiModelProbe {
    /// Claude Code defaults.
    pub fn claude() -> Self {
        Self::default()
    }

    fn parse_snapshot(&self, screen: &str) -> Vec<String> {
        match self.parse {
            Some(f) => f(screen),
            None => screens::parse_model_picker(screen),
        }
    }
}

/// Extract model ids from a `/model` picker snapshot.
///
/// Claude's picker lists one model per line, e.g.
/// `❯ 1. Default (recommended)`, `2. claude-sonnet-4-5`, `3. claude-opus-4-1`.
/// We keep lines that look like a numbered entry and take the first
/// whitespace-separated token after the number/marker that contains a `-`
/// or starts with `claude-`/`gpt-`/`o`… — deliberately conservative: a line
/// we cannot read is skipped, and an empty result is `None` upstream.
pub fn parse_model_picker(screen: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in screen.lines() {
        let line = raw.trim();
        // Strip the selection cursor and box-drawing noise.
        let line = line.trim_start_matches(['❯', '>', '•', '*', ' ']);
        let line = line.trim();
        // Numbered entry: "1. foo", "2) foo", "3: foo".
        let rest = match line.split_once(['.', ')', ':']) {
            Some((num, rest)) if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) => {
                rest.trim()
            }
            _ => continue,
        };
        let Some(token) = rest.split_whitespace().next() else {
            continue;
        };
        let token = token.trim_matches(|c| matches!(c, '(' | ')' | ',' | ';'));
        if is_model_token(token) && !out.iter().any(|m| m == token) {
            out.push(token.to_string());
        }
    }
    out
}

fn is_model_token(token: &str) -> bool {
    // Model ids are single tokens with a dash or a known vendor prefix;
    // prose words ("Default", "recommended") never qualify.
    token.contains('-')
        || token.starts_with("claude-")
        || token.starts_with("gpt-")
        || token.starts_with("o1")
        || token.starts_with("o3")
        || token.starts_with("o4")
}

/// Probe `binary`'s interactive model list. See the module docs: `Some` only
/// on a recognised, stable picker; `None` on every anomaly. Never errors.
pub async fn probe_models(binary: &Path, probe: &TuiModelProbe) -> Option<Vec<String>> {
    let result = probe_inner(binary, probe).await;
    match &result {
        Some(models) if !models.is_empty() => result,
        _ => None,
    }
}

/// How long a successful picker read stays valid. Same cadence as the code
/// map refresh (`code_map_gen.rs`).
const MODEL_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

struct CachedModels {
    mtime: SystemTime,
    at: Instant,
    models: Vec<String>,
}

static MODEL_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedModels>>> = OnceLock::new();

fn model_cache() -> &'static Mutex<HashMap<PathBuf, CachedModels>> {
    MODEL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// [`probe_models`] behind a cache keyed by binary path and mtime (as
/// `probe.rs` does for `--help`), valid for [`MODEL_CACHE_TTL`]. Only `Some`
/// results are stored: a miss or an anomaly is retried on the next call. A
/// binary upgrade replaces the file, so its new mtime misses the cache at once.
pub async fn probe_models_cached(binary: &Path, probe: &TuiModelProbe) -> Option<Vec<String>> {
    let mtime = std::fs::metadata(binary).and_then(|m| m.modified()).ok();
    if let Some(mtime) = mtime
        && let Ok(map) = model_cache().lock()
        && let Some(hit) = map.get(binary)
        && hit.mtime == mtime
        && hit.at.elapsed() < MODEL_CACHE_TTL
    {
        return Some(hit.models.clone());
    }

    let models = probe_models(binary, probe).await?;
    if let Some(mtime) = mtime
        && let Ok(mut map) = model_cache().lock()
    {
        map.insert(
            binary.to_path_buf(),
            CachedModels {
                mtime,
                at: Instant::now(),
                models: models.clone(),
            },
        );
    }
    Some(models)
}

async fn probe_inner(binary: &Path, probe: &TuiModelProbe) -> Option<Vec<String>> {
    // Empty temp dir as cwd: a trust prompt here never touches the project.
    let scratch = tempfile::tempdir().ok()?;
    let cwd = scratch.path().to_path_buf();

    let pty_system = portable_pty::native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: ROWS,
            cols: COLS,
            pixel_width: 0,
            pixel_height: 0,
        })
        .ok()?;

    let (program, args) = prepare_command(&binary.to_string_lossy(), Vec::new());
    let mut cmd = CommandBuilder::new(program);
    cmd.args(&args);
    cmd.cwd(&cwd);
    // Scrubbed inherited env (runner's rules) minus any Bebok hook vars,
    // plus the probe's own settings. `env_clear` makes the scrubbing
    // authoritative, mirroring the runner.
    cmd.env_clear();
    for (key, value) in build_env(&[]) {
        if key.starts_with("BEBOK_HOOK_") {
            continue;
        }
        cmd.env(key, value);
    }
    cmd.env("NO_COLOR", "1");
    cmd.env("TERM", "xterm-256color");
    cmd.env_remove("BEBOK_HOOK_URL");
    cmd.env_remove("BEBOK_HOOK_TOKEN");

    let child = pair.slave.spawn_command(cmd).ok()?;
    let pid = child.process_id();

    // Windows: Job Object tree-kill, mirroring bebok-pty/src/win.rs.
    #[cfg(windows)]
    let job = child.as_raw_handle().and_then(win::assign_process);

    let mut writer = pair.master.take_writer().ok()?;
    let mut reader = pair.master.try_clone_reader().ok()?;

    // Reader thread → vt100 parser. The parser lives behind a mutex; the
    // async loop snapshots it. `exited` flips when the reader hits EOF.
    let parser = Arc::new(Mutex::new(vt100::Parser::new(ROWS, COLS, 0)));
    let exited = Arc::new(AtomicBool::new(false));
    {
        let parser = Arc::clone(&parser);
        let exited = Arc::clone(&exited);
        std::thread::Builder::new()
            .name("tui-probe-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut p) = parser.lock() {
                                p.process(&buf[..n]);
                            }
                        }
                    }
                }
                exited.store(true, Ordering::Release);
            })
            .ok()?;
    }

    // Guard owns cleanup: dropping this future (cancel) kills the tree.
    let mut guard = ProbeGuard {
        pid,
        #[cfg(windows)]
        job,
        child: Some(child),
        writer: None,
        done: false,
    };
    guard.writer = Some(&mut writer);

    let outcome = {
        let writer = guard.writer.as_deref_mut().expect("writer set above");
        run_state_machine(probe, &parser, &exited, writer).await
    };

    // Graceful shutdown, then hard kill if needed. `guard` also does this
    // on drop, but doing it explicitly here keeps the normal path ordered.
    shutdown(&mut guard).await;
    guard.done = true;
    outcome
}

/// Owns the child + writer so that drop (including future cancellation)
/// always terminates the tree.
struct ProbeGuard<'a> {
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<win::JobObject>,
    child: Option<Box<dyn Child + Send + Sync>>,
    writer: Option<&'a mut Box<dyn Write + Send>>,
    done: bool,
}

impl ProbeGuard<'_> {
    fn hard_kill(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            win::terminate(job);
        }
        if let Some(pid) = self.pid {
            platform::kill_tree_blocking(pid);
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ProbeGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            // Best-effort graceful attempt, then the hard kill. Blocking is
            // correct here: drop may run on a thread without a runtime.
            if let Some(writer) = self.writer.as_deref_mut() {
                for _ in 0..CTRL_C_COUNT {
                    let _ = writer.write_all(b"\x03");
                    let _ = writer.flush();
                    std::thread::sleep(CTRL_C_INTERVAL);
                }
            }
            self.hard_kill();
        }
    }
}

/// Graceful `Ctrl-C` ×4 (150 ms apart), up to 3 s for exit, then hard kill.
async fn shutdown(guard: &mut ProbeGuard<'_>) {
    if let Some(writer) = guard.writer.as_deref_mut() {
        for _ in 0..CTRL_C_COUNT {
            if writer.write_all(b"\x03").is_err() {
                break;
            }
            let _ = writer.flush();
            tokio::time::sleep(CTRL_C_INTERVAL).await;
        }
    }
    let deadline = tokio::time::Instant::now() + EXIT_GRACE;
    loop {
        let exited = match guard.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => true,
        };
        if exited || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    guard.hard_kill();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    TrustPrompt,
    InputReady,
    ModelPicker,
}

fn snapshot(parser: &Arc<Mutex<vt100::Parser>>) -> String {
    match parser.lock() {
        // No trim_end: the input-box marker ("> ") ends in a space.
        Ok(p) => p.screen().contents(),
        Err(_) => String::new(),
    }
}

fn contains_ci(haystack: &str, needles: &[String]) -> bool {
    let lower = haystack.to_ascii_lowercase();
    needles
        .iter()
        .any(|n| lower.contains(&n.to_ascii_lowercase()))
}

async fn run_state_machine(
    probe: &TuiModelProbe,
    parser: &Arc<Mutex<vt100::Parser>>,
    exited: &Arc<AtomicBool>,
    writer: &mut Box<dyn Write + Send>,
) -> Option<Vec<String>> {
    let global_deadline = tokio::time::Instant::now() + GLOBAL_TIMEOUT;
    let mut state = State::TrustPrompt;
    let mut step_deadline = tokio::time::Instant::now() + TRUST_TIMEOUT;
    let mut picker_since: Option<tokio::time::Instant> = None;
    let mut picker_snapshot = String::new();
    // The trust answer is sent once per selection state; the state only
    // advances after the trust screen actually disappears (Down+Enter needs
    // a beat to re-render, and a cold-started claude can drop keys pressed
    // before its input is ready).
    let mut last_trust_send: Option<tokio::time::Instant> = None;

    loop {
        if exited.load(Ordering::Acquire) {
            return None;
        }
        let now = tokio::time::Instant::now();
        if now >= global_deadline || now >= step_deadline {
            return None;
        }

        let screen = snapshot(parser);
        if contains_ci(&screen, &probe.abort_markers) {
            return None;
        }

        match state {
            State::TrustPrompt => {
                if contains_ci(&screen, &probe.trust_markers) {
                    // "No, exit" is selected by default, so the answer is
                    // Down+Enter ("Yes, I trust this folder"). Resent while
                    // the screen is unchanged: a cold-started claude can drop
                    // keys pressed before its input is ready. Once the cursor
                    // sits on "Yes", only Enter is resent (a second Down
                    // would move back to "No, exit").
                    let on_yes = screen
                        .lines()
                        .any(|l| l.contains("Yes, I trust this folder") && l.contains('❯'));
                    let keys: &[u8] = if on_yes { b"\r" } else { b"\x1b[B\r" };
                    let resend = last_trust_send.is_none_or(|t| now - t >= TRUST_RESEND);
                    if resend {
                        if writer.write_all(keys).is_err() {
                            return None;
                        }
                        let _ = writer.flush();
                        last_trust_send = Some(now);
                    }
                } else if contains_ci(&screen, &probe.input_markers) {
                    // No trust prompt on this build/dir: go straight in.
                    state = State::InputReady;
                    step_deadline = now + INPUT_TIMEOUT;
                }
            }
            State::InputReady => {
                if contains_ci(&screen, &probe.input_markers) {
                    if writer.write_all(b"/model").is_err() {
                        return None;
                    }
                    let _ = writer.flush();
                    tokio::time::sleep(MODEL_TYPE_PAUSE).await;
                    if writer.write_all(b"\r").is_err() {
                        return None;
                    }
                    let _ = writer.flush();
                    state = State::ModelPicker;
                    step_deadline = now + PICKER_TIMEOUT;
                    picker_since = None;
                }
            }
            State::ModelPicker => {
                if contains_ci(&screen, &probe.picker_markers) {
                    match picker_since {
                        None => {
                            picker_since = Some(now);
                            picker_snapshot = screen;
                        }
                        Some(since) => {
                            if screen != picker_snapshot {
                                picker_snapshot = screen;
                                picker_since = Some(now);
                            } else if now - since >= PICKER_STABLE {
                                let models = probe.parse_snapshot(&picker_snapshot);
                                return if models.is_empty() {
                                    None
                                } else {
                                    Some(models)
                                };
                            }
                        }
                    }
                } else {
                    picker_since = None;
                }
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Platform tree-kill. Each branch is a self-contained module (see the
/// `platform` modules in `runner.rs`): an item referenced from only one
/// branch cannot exist by accident on the other target.
#[cfg(windows)]
mod platform {
    /// `taskkill /T` fallback when the Job Object is unavailable.
    pub(super) fn kill_tree_blocking(pid: u32) {
        if pid <= 1 {
            return;
        }
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[cfg(unix)]
mod platform {
    /// SIGKILL the child's process group (portable-pty children are session
    /// leaders, so pgid == pid). Never signals pgid 0 or 1.
    pub(super) fn kill_tree_blocking(pid: u32) {
        if pid <= 1 {
            return;
        }
        // SAFETY: plain kill(2) on a pgid we spawned; the kernel validates it.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    pub(super) fn kill_tree_blocking(_pid: u32) {}
}

/// Windows Job Object, mirroring `bebok-pty/src/win.rs`: assign the child to
/// a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so terminating the job
/// kills the whole tree (the `claude.cmd` shim's `node` grandchild included).
#[cfg(windows)]
mod win {
    use std::os::windows::io::RawHandle;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// A Job Object handle, safe to share across threads (opaque kernel handle).
    pub struct JobObject(pub HANDLE);

    // SAFETY: `HANDLE` is an opaque kernel handle, not a pointer to memory.
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    /// Create the job and assign `process_handle` to it. `None` on failure
    /// (the caller keeps the `taskkill /T` fallback).
    pub fn assign_process(process_handle: RawHandle) -> Option<JobObject> {
        unsafe {
            let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                size,
            )
            .is_err()
            {
                let _ = CloseHandle(job);
                return None;
            }
            if AssignProcessToJobObject(job, HANDLE(process_handle)).is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(JobObject(job))
        }
    }

    /// Terminate every process in the job and close the handle.
    pub fn terminate(job: JobObject) {
        unsafe {
            let _ = TerminateJobObject(job.0, 1);
            let _ = CloseHandle(job.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICKER_FIXTURE: &str = "\
Select model\n\
❯ 1. Default (recommended)\n\
  2. claude-sonnet-4-5\n\
  3. claude-opus-4-1\n\
  4. claude-haiku-4-5-20251001\n";

    #[test]
    fn parses_numbered_picker_lines_and_skips_prose() {
        let models = parse_model_picker(PICKER_FIXTURE);
        assert_eq!(
            models,
            vec![
                "claude-sonnet-4-5",
                "claude-opus-4-1",
                "claude-haiku-4-5-20251001"
            ]
        );
    }

    #[test]
    fn empty_or_prose_only_screen_parses_to_nothing() {
        assert!(parse_model_picker("hello world\nno models here").is_empty());
        assert!(parse_model_picker("").is_empty());
    }

    #[test]
    fn markers_match_case_insensitively() {
        let probe = TuiModelProbe::claude();
        assert!(contains_ci(
            "Do You Trust The Files In This Folder?",
            &probe.trust_markers
        ));
        assert!(contains_ci("PLEASE LOG IN", &probe.abort_markers));
    }
}
