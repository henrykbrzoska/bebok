//! TUI probe: ask a CLI (Claude Code) for its model list through its own
//! interactive `/model` picker, in a throwaway PTY.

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

const COLS: u16 = 120;
const ROWS: u16 = 40;
const GLOBAL_TIMEOUT: Duration = Duration::from_secs(20);
const TRUST_TIMEOUT: Duration = Duration::from_secs(6);
const INPUT_TIMEOUT: Duration = Duration::from_secs(8);
const PICKER_TIMEOUT: Duration = Duration::from_secs(8);
const MODEL_TYPE_PAUSE: Duration = Duration::from_millis(300);
const TRUST_RESEND: Duration = Duration::from_millis(500);
const PICKER_STABLE: Duration = Duration::from_millis(300);
const CTRL_C_INTERVAL: Duration = Duration::from_millis(150);
const CTRL_C_COUNT: usize = 4;
const EXIT_GRACE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(25);
const READ_CHUNK: usize = 8192;

/// What the probe is looking for on screen. Configurable so WP4 (and tests)
/// can drive the same engine against a fake binary without touching the
#[derive(Debug, Clone)]
pub struct TuiModelProbe {
    pub trust_markers: Vec<String>,
    pub input_markers: Vec<String>,
    pub picker_markers: Vec<String>,
    pub abort_markers: Vec<String>,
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
pub fn parse_model_picker(screen: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in screen.lines() {
        let line = raw.trim();
        let line = line.trim_start_matches(['❯', '>', '•', '*', ' ']);
        let line = line.trim();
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

    #[cfg(windows)]
    let job = child.as_raw_handle().and_then(win::assign_process);

    let mut writer = pair.master.take_writer().ok()?;
    let mut reader = pair.master.try_clone_reader().ok()?;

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

    shutdown(&mut guard).await;
    guard.done = true;
    outcome
}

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

#[cfg(windows)]
mod platform {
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

#[cfg(windows)]
mod win {
    use std::os::windows::io::RawHandle;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    pub struct JobObject(pub HANDLE);

    // SAFETY: `HANDLE` is an opaque kernel handle, not a pointer to memory.
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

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

    /// Live check: launches the real `claude` from PATH, opens `/model` and
    /// reads what this account can actually pick. Needs an installed,
    /// logged-in Claude Code, so it is opt-in:
    /// `cargo test -p bebok-cli-agents live_claude -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs a logged-in `claude` on PATH"]
    async fn live_claude_model_picker_lists_available_models() {
        let binary = crate::discovery::which_on_path("claude").expect("`claude` not found on PATH");
        static SCREEN: Mutex<String> = Mutex::new(String::new());
        fn capture(screen: &str) -> Vec<String> {
            *SCREEN.lock().unwrap() = screen.to_string();
            screens::parse_model_picker(screen)
        }
        let probe = TuiModelProbe {
            parse: Some(capture),
            ..TuiModelProbe::claude()
        };
        let models = probe_models(&binary, &probe).await;
        println!("--- claude /model screen ---\n{}", SCREEN.lock().unwrap());
        let models = models.expect("could not read the /model picker from claude");
        println!("claude /model -> {models:?}");
        assert!(
            models
                .iter()
                .any(|m| m.starts_with("claude-") && m.ends_with(|c: char| c.is_ascii_digit())),
            "picker yielded no versioned model ids: {models:?}"
        );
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
