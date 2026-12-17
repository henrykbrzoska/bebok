//! `llama-server` process manager: one supervised process per model id.
//!
//! A start picks a free port on 127.0.0.1, spawns `llama-server`, polls
//! `GET /health` until it answers 200 and then marks the model `running`.
//! A crashed server is restarted (bounded, with backoff) on a new port. Stop
//! and shutdown kill the whole process tree (Job Object on Windows, process
//! group on unix). All diagnostics go to stderr through `tracing`; the child's
//! own output goes to a log file, never to the engine's stdout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::{Notify, oneshot};

use crate::error::{CoreError, Result};
use crate::event::{Event, EventBus};

use super::manifest::{LOCAL_PROVIDER, ModelManifest};

/// How long a fresh server may take to load the model and answer `/health`.
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(180);
/// Crash restarts before the model is left in `error`.
pub const MAX_RESTARTS: u32 = 3;
const HEALTH_POLL: Duration = Duration::from_millis(500);
const KILL_WAIT: Duration = Duration::from_secs(5);

/// Lifecycle state of a local model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelState {
    NotDownloaded,
    Downloading,
    Downloaded,
    Starting,
    Running,
    Stopped,
    Error,
}

impl ModelState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotDownloaded => "not_downloaded",
            Self::Downloading => "downloading",
            Self::Downloaded => "downloaded",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Error => "error",
        }
    }
}

/// Runtime status of one model as tracked by the manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelStatus {
    pub state: ModelState,
    pub port: Option<u16>,
    pub error: Option<String>,
}

/// Everything needed to launch one server.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub id: String,
    pub exe: PathBuf,
    pub model: PathBuf,
    pub mmproj: Option<PathBuf>,
    pub flags: Vec<String>,
    pub log_path: PathBuf,
    pub context: u64,
    pub supports_images: bool,
    pub supports_tools: bool,
}

impl LaunchSpec {
    /// Build a launch spec from a manifest and the resolved file paths.
    pub fn from_manifest(
        m: &ModelManifest,
        exe: PathBuf,
        model_dir: &Path,
        log_path: PathBuf,
    ) -> Self {
        Self {
            id: m.id.to_string(),
            exe,
            model: model_dir.join(m.model.file_name()),
            mmproj: m.mmproj.map(|f| model_dir.join(f.file_name())),
            flags: m.run_flags.iter().map(|s| s.to_string()).collect(),
            log_path,
            context: m.context,
            supports_images: m.supports_images,
            supports_tools: m.supports_tools,
        }
    }

    /// Command-line arguments for a given port.
    pub fn args(&self, port: u16) -> Vec<String> {
        let mut args = vec![
            "--host".to_string(),
            "127.0.0.1".to_string(),
            "--port".to_string(),
            port.to_string(),
            "-m".to_string(),
            self.model.to_string_lossy().into_owned(),
        ];
        if let Some(mmproj) = &self.mmproj {
            args.push("--mmproj".to_string());
            args.push(mmproj.to_string_lossy().into_owned());
        }
        args.push("--alias".to_string());
        args.push(self.id.clone());
        args.extend(self.flags.iter().cloned());
        args
    }

    fn qualified_id(&self) -> String {
        format!("{LOCAL_PROVIDER}/{}", self.id)
    }
}

struct Slot {
    status: ModelStatus,
    stop: Option<Arc<Notify>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Slot {
    fn new(state: ModelState) -> Self {
        Self {
            status: ModelStatus {
                state,
                port: None,
                error: None,
            },
            stop: None,
            task: None,
        }
    }
}

/// Process-wide registry of local model servers.
pub struct LocalModelManager {
    slots: Mutex<HashMap<String, Slot>>,
    start_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl LocalModelManager {
    fn new() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            start_locks: Mutex::new(HashMap::new()),
        }
    }

    /// The lazily created process-wide manager.
    pub fn global() -> &'static LocalModelManager {
        static GLOBAL: OnceLock<LocalModelManager> = OnceLock::new();
        GLOBAL.get_or_init(LocalModelManager::new)
    }

    /// Tracked status, `None` when the manager has never seen the model.
    pub fn status(&self, id: &str) -> Option<ModelStatus> {
        self.slots
            .lock()
            .ok()?
            .get(&key(id))
            .map(|s| s.status.clone())
    }

    /// Port of a running (healthy) server for `id`.
    pub fn running_port(&self, id: &str) -> Option<u16> {
        self.status(id)
            .filter(|s| s.state == ModelState::Running)
            .and_then(|s| s.port)
    }

    /// Port of any running server (used when the model name carries no id).
    pub fn any_running_port(&self) -> Option<u16> {
        let slots = self.slots.lock().ok()?;
        slots
            .values()
            .find(|s| s.status.state == ModelState::Running)
            .and_then(|s| s.status.port)
    }

    /// Set the tracked state (used by downloads) and publish `model.state`.
    pub fn set_state(
        &self,
        bus: Option<&EventBus>,
        id: &str,
        state: ModelState,
        port: Option<u16>,
        error: Option<String>,
    ) {
        if let Ok(mut slots) = self.slots.lock() {
            let slot = slots.entry(key(id)).or_insert_with(|| Slot::new(state));
            slot.status = ModelStatus { state, port, error };
        }
        if let Some(bus) = bus {
            bus.publish(Event::model_state("", id, state.as_str(), port));
        }
    }

    /// Whether a server task (starting or running) exists for `id`.
    pub fn is_active(&self, id: &str) -> bool {
        self.status(id)
            .is_some_and(|s| matches!(s.state, ModelState::Starting | ModelState::Running))
    }

    fn start_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.start_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(key(id)).or_default().clone()
    }

    /// Start (or reuse) the server for `spec.id`; resolves once it is healthy.
    /// Concurrent calls for the same model share one process.
    pub async fn ensure_running(&self, spec: LaunchSpec, bus: EventBus) -> Result<u16> {
        let lock = self.start_lock(&spec.id);
        let _guard = lock.lock().await;
        if let Some(port) = self.running_port(&spec.id) {
            return Ok(port);
        }
        if !spec.exe.is_file() {
            return Err(CoreError::BadRequest(format!(
                "llama-server not found at {}",
                spec.exe.display()
            )));
        }
        if !spec.model.is_file() {
            return Err(CoreError::BadRequest(format!(
                "model '{}' is not downloaded",
                spec.id
            )));
        }

        let stop = Arc::new(Notify::new());
        let (tx, rx) = oneshot::channel();
        let id = spec.id.clone();
        self.set_state(Some(&bus), &id, ModelState::Starting, None, None);
        let task = tokio::spawn(supervise(spec, bus.clone(), stop.clone(), tx));
        if let Ok(mut slots) = self.slots.lock() {
            let slot = slots
                .entry(key(&id))
                .or_insert_with(|| Slot::new(ModelState::Starting));
            slot.stop = Some(stop);
            slot.task = Some(task);
        }
        match rx.await {
            Ok(Ok(port)) => Ok(port),
            Ok(Err(e)) => Err(CoreError::Other(e)),
            Err(_) => Err(CoreError::Other(format!(
                "llama-server supervisor for '{id}' ended unexpectedly"
            ))),
        }
    }

    /// Stop the server for `id`. Returns `false` when none was active.
    pub async fn stop(&self, id: &str) -> bool {
        let (stop, task) = match self.slots.lock() {
            Ok(mut slots) => match slots.get_mut(&key(id)) {
                Some(slot) => (slot.stop.take(), slot.task.take()),
                None => (None, None),
            },
            Err(_) => (None, None),
        };
        let Some(stop) = stop else {
            return false;
        };
        stop.notify_one();
        if let Some(task) = task {
            let _ = tokio::time::timeout(KILL_WAIT * 2, task).await;
        }
        true
    }

    /// Stop every server (graceful engine shutdown). Returns the stopped ids.
    pub async fn shutdown_all(&self) -> Vec<String> {
        let ids: Vec<String> = match self.slots.lock() {
            Ok(slots) => slots
                .iter()
                .filter(|(_, s)| s.stop.is_some())
                .map(|(k, _)| k.clone())
                .collect(),
            Err(_) => Vec::new(),
        };
        let mut stopped = Vec::new();
        for id in ids {
            if self.stop(&id).await {
                stopped.push(id);
            }
        }
        stopped
    }
}

fn key(id: &str) -> String {
    id.strip_prefix("local/").unwrap_or(id).to_ascii_lowercase()
}

/// A free TCP port on 127.0.0.1 (bound once and released).
pub fn free_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(CoreError::Io)?;
    Ok(listener.local_addr().map_err(CoreError::Io)?.port())
}

/// Backoff before restart number `n` (1-based): 1 s, 2 s, 4 s, ... capped at 30 s.
pub fn restart_backoff(n: u32) -> Duration {
    Duration::from_secs((1u64 << n.saturating_sub(1).min(5)).min(30))
}

fn register_catalog(spec: &LaunchSpec) {
    bebok_llm::register_local_model(
        &spec.qualified_id(),
        bebok_llm::ModelCapabilities {
            context_window: spec.context,
            supports_images: spec.supports_images,
            supports_tools: spec.supports_tools,
            ..bebok_llm::ModelCapabilities::default()
        },
    );
}

async fn supervise(
    spec: LaunchSpec,
    bus: EventBus,
    stop: Arc<Notify>,
    first: oneshot::Sender<std::result::Result<u16, String>>,
) {
    let manager = LocalModelManager::global();
    let mut first = Some(first);
    let mut restarts = 0u32;
    loop {
        let fail = |manager: &LocalModelManager, msg: String| {
            tracing::warn!(model = %spec.id, "local model server failed: {msg}");
            manager.set_state(Some(&bus), &spec.id, ModelState::Error, None, Some(msg));
            if let Ok(mut slots) = manager.slots.lock()
                && let Some(slot) = slots.get_mut(&key(&spec.id))
            {
                slot.stop = None;
                slot.task = None;
            }
        };

        let port = match free_port() {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("no free port: {e}");
                if let Some(tx) = first.take() {
                    let _ = tx.send(Err(msg.clone()));
                }
                fail(manager, msg);
                return;
            }
        };
        manager.set_state(Some(&bus), &spec.id, ModelState::Starting, Some(port), None);
        tracing::info!(model = %spec.id, port, "starting llama-server");

        let mut proc = match platform::spawn(&spec, port) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("failed to spawn llama-server: {e}");
                if let Some(tx) = first.take() {
                    let _ = tx.send(Err(msg.clone()));
                }
                fail(manager, msg);
                return;
            }
        };

        let health = tokio::select! {
            r = wait_health(port, &mut proc.child) => r,
            _ = stop.notified() => {
                proc.kill().await;
                stopped(manager, &bus, &spec, first.take());
                return;
            }
        };
        if let Err(msg) = health {
            proc.kill().await;
            if let Some(tx) = first.take() {
                let _ = tx.send(Err(msg.clone()));
                fail(manager, msg);
                return;
            }
            restarts += 1;
            if restarts > MAX_RESTARTS {
                fail(
                    manager,
                    format!("gave up after {MAX_RESTARTS} restarts: {msg}"),
                );
                return;
            }
            tokio::time::sleep(restart_backoff(restarts)).await;
            continue;
        }

        register_catalog(&spec);
        manager.set_state(Some(&bus), &spec.id, ModelState::Running, Some(port), None);
        tracing::info!(model = %spec.id, port, "llama-server healthy");
        if let Some(tx) = first.take() {
            let _ = tx.send(Ok(port));
        }

        tokio::select! {
            status = proc.child.wait() => {
                tracing::warn!(model = %spec.id, ?status, "llama-server exited unexpectedly");
                proc.kill().await;
            }
            _ = stop.notified() => {
                proc.kill().await;
                stopped(manager, &bus, &spec, None);
                return;
            }
        }
        bebok_llm::unregister_local_model(&spec.qualified_id());
        restarts += 1;
        if restarts > MAX_RESTARTS {
            fail(manager, format!("llama-server crashed {restarts} times"));
            return;
        }
        manager.set_state(
            Some(&bus),
            &spec.id,
            ModelState::Starting,
            None,
            Some("restarting after crash".to_string()),
        );
        tokio::select! {
            _ = tokio::time::sleep(restart_backoff(restarts)) => {}
            _ = stop.notified() => {
                stopped(manager, &bus, &spec, None);
                return;
            }
        }
    }
}

fn stopped(
    manager: &LocalModelManager,
    bus: &EventBus,
    spec: &LaunchSpec,
    first: Option<oneshot::Sender<std::result::Result<u16, String>>>,
) {
    bebok_llm::unregister_local_model(&spec.qualified_id());
    if let Some(tx) = first {
        let _ = tx.send(Err("stopped before it became healthy".to_string()));
    }
    manager.set_state(Some(bus), &spec.id, ModelState::Stopped, None, None);
    tracing::info!(model = %spec.id, "llama-server stopped");
}

async fn wait_health(
    port: u16,
    child: &mut tokio::process::Child,
) -> std::result::Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("http://127.0.0.1:{port}/health");
    let deadline = tokio::time::Instant::now() + HEALTH_TIMEOUT;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("llama-server exited during startup ({status})"));
        }
        if let Ok(resp) = client.get(&url).send().await
            && resp.status().is_success()
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "llama-server did not become healthy within {}s",
                HEALTH_TIMEOUT.as_secs()
            ));
        }
        tokio::time::sleep(HEALTH_POLL).await;
    }
}

/// A spawned server plus whatever is needed to kill its whole tree.
struct ServerProc {
    child: tokio::process::Child,
    #[cfg(windows)]
    job: Option<platform::JobObject>,
}

impl ServerProc {
    async fn kill(&mut self) {
        platform::kill_tree(self);
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(KILL_WAIT, self.child.wait()).await;
    }
}

fn base_command(spec: &LaunchSpec, port: u16) -> Result<tokio::process::Command> {
    if let Some(parent) = spec.log_path.parent() {
        std::fs::create_dir_all(parent).map_err(CoreError::Io)?;
    }
    let log = std::fs::File::create(&spec.log_path).map_err(CoreError::Io)?;
    let log_err = log.try_clone().map_err(CoreError::Io)?;
    let mut cmd = tokio::process::Command::new(&spec.exe);
    cmd.args(spec.args(port))
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true);
    if let Some(dir) = spec.exe.parent() {
        cmd.current_dir(dir);
    }
    Ok(cmd)
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    use super::{LaunchSpec, ServerProc, base_command};
    use crate::error::{CoreError, Result};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Job Object with `KILL_ON_JOB_CLOSE`; dropping it kills the tree.
    pub struct JobObject(HANDLE);

    // SAFETY: an opaque kernel handle with no thread affinity.
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    impl Drop for JobObject {
        fn drop(&mut self) {
            unsafe {
                let _ = TerminateJobObject(self.0, 1);
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn assign(process: std::os::windows::io::RawHandle) -> Option<JobObject> {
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
            if AssignProcessToJobObject(job, HANDLE(process)).is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(JobObject(job))
        }
    }

    pub(super) fn spawn(spec: &LaunchSpec, port: u16) -> Result<ServerProc> {
        let mut cmd = base_command(spec, port)?;
        cmd.creation_flags(CREATE_NO_WINDOW);
        let child = cmd.spawn().map_err(CoreError::Io)?;
        let job = child.raw_handle().and_then(assign);
        if job.is_none() {
            tracing::warn!(model = %spec.id, "could not assign llama-server to a Job Object");
        }
        Ok(ServerProc { child, job })
    }

    pub(super) fn kill_tree(proc: &mut ServerProc) {
        drop(proc.job.take());
    }
}

#[cfg(unix)]
mod platform {
    use super::{LaunchSpec, ServerProc, base_command};
    use crate::error::{CoreError, Result};

    pub(super) fn spawn(spec: &LaunchSpec, port: u16) -> Result<ServerProc> {
        let mut cmd = base_command(spec, port)?;
        cmd.process_group(0);
        let child = cmd.spawn().map_err(CoreError::Io)?;
        Ok(ServerProc { child })
    }

    pub(super) fn kill_tree(proc: &mut ServerProc) {
        if let Some(pid) = proc.child.id() {
            // SAFETY: plain syscall; the child leads its own process group.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> LaunchSpec {
        LaunchSpec {
            id: "m".into(),
            exe: PathBuf::from("llama-server"),
            model: PathBuf::from("w.gguf"),
            mmproj: Some(PathBuf::from("p.gguf")),
            flags: vec!["-c".into(), "8192".into()],
            log_path: PathBuf::from("log"),
            context: 8192,
            supports_images: true,
            supports_tools: true,
        }
    }

    #[test]
    fn args_include_host_port_and_flags() {
        let args = spec().args(4321);
        assert_eq!(
            args,
            vec![
                "--host",
                "127.0.0.1",
                "--port",
                "4321",
                "-m",
                "w.gguf",
                "--mmproj",
                "p.gguf",
                "--alias",
                "m",
                "-c",
                "8192"
            ]
        );
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(restart_backoff(1), Duration::from_secs(1));
        assert_eq!(restart_backoff(2), Duration::from_secs(2));
        assert_eq!(restart_backoff(3), Duration::from_secs(4));
        assert_eq!(restart_backoff(10), Duration::from_secs(30));
    }

    #[test]
    fn free_port_is_nonzero() {
        assert!(free_port().unwrap() > 0);
    }

    #[test]
    fn state_tracking() {
        let m = LocalModelManager::new();
        assert!(m.status("x").is_none());
        m.set_state(None, "local/X", ModelState::Running, Some(9), None);
        assert_eq!(m.running_port("x"), Some(9));
        assert_eq!(m.any_running_port(), Some(9));
        m.set_state(None, "x", ModelState::Stopped, None, None);
        assert_eq!(m.running_port("x"), None);
        assert_eq!(ModelState::NotDownloaded.as_str(), "not_downloaded");
    }
}
