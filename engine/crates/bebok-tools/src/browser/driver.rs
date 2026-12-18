use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::page::{
    GetNavigationHistoryParams, NavigateToHistoryEntryParams,
};
use chromiumoxide::handler::viewport::Viewport;
use chromiumoxide::page::Page;
use futures::StreamExt;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use super::console::{self, ConsoleBuffer, SharedConsole};
use super::discovery;
use super::frames::{self, Frame, FrameSink};
use super::page::{AnyPage, LocalPage};
use super::remote::{RemoteClient, RemotePage};
use super::settings::{BrowserDisplay, BrowserEngine, BrowserSettings};

/// Default viewport (CSS pixels). Wide enough for desktop layouts, small
/// enough that a screenshot stays well under the model's image size limits.
pub const VIEWPORT_WIDTH: u32 = 1280;
pub const VIEWPORT_HEIGHT: u32 = 800;
/// A browser unused for this long is closed by the reaper.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REAP_INTERVAL: Duration = Duration::from_secs(60);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

struct SessionBrowser {
    browser: Browser,
    page: Page,
    handler: JoinHandle<()>,
    last_used: Instant,
    user_data_dir: PathBuf,
    directory: String,
    headed: bool,
    engine: BrowserEngine,
    seq: u64,
    console: SharedConsole,
    console_task: Option<JoinHandle<()>>,
}

/// Static facts about a session's live browser (for the HTTP API).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BrowserInfo {
    pub headed: bool,
    pub directory: String,
    pub url: String,
    pub title: String,
}

/// User-driven history navigation (viewer window toolbar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryAction {
    Back,
    Forward,
    Reload,
}

#[derive(Default)]
struct Activity {
    active: usize,
    streamer: Option<JoinHandle<()>>,
}

/// Process-wide registry of per-session browsers.
#[derive(Default)]
pub struct BrowserDriver {
    sessions: Mutex<HashMap<String, SessionBrowser>>,
    reaper: OnceLock<JoinHandle<()>>,
    settings: std::sync::RwLock<HashMap<PathBuf, BrowserSettings>>,
    frame_sink: std::sync::RwLock<Option<FrameSink>>,
    viewers: std::sync::Mutex<HashMap<String, Instant>>,
    activity: std::sync::Mutex<HashMap<String, Activity>>,
}

static DRIVER: OnceLock<Arc<BrowserDriver>> = OnceLock::new();

/// Keeps a session's frame streamer alive while a tool call runs. Dropping it
/// ends the activity; the streamer sends one final frame and stops.
pub struct ActivityGuard {
    driver: Weak<BrowserDriver>,
    session_id: String,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        if let Some(driver) = self.driver.upgrade() {
            driver.end_activity(&self.session_id);
        }
    }
}

impl BrowserDriver {
    pub fn global() -> Arc<BrowserDriver> {
        DRIVER
            .get_or_init(|| Arc::new(BrowserDriver::default()))
            .clone()
    }

    pub fn configure(&self, root: &Path, settings: BrowserSettings) {
        self.settings
            .write()
            .unwrap()
            .insert(normalize_root(root), settings);
    }

    pub fn settings_for(&self, root: &Path) -> BrowserSettings {
        self.settings
            .read()
            .unwrap()
            .get(&normalize_root(root))
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_frame_sink(&self, sink: FrameSink) {
        *self.frame_sink.write().unwrap() = Some(sink);
    }

    fn sink(&self) -> Option<FrameSink> {
        self.frame_sink.read().unwrap().clone()
    }

    pub async fn page(self: &Arc<Self>, session_id: &str, root: &Path) -> Result<AnyPage, String> {
        self.page_with_display(session_id, root, None).await
    }

    pub async fn page_with_display(
        self: &Arc<Self>,
        session_id: &str,
        root: &Path,
        forced: Option<BrowserDisplay>,
    ) -> Result<AnyPage, String> {
        self.ensure_reaper();
        let settings = self.settings_for(root);

        if settings.remote.enabled {
            let port = settings.remote.extension_port.ok_or_else(|| {
                "remote browser enabled but no extension port configured; set browser.remote.extensionPort".to_string()
            })?;

            let client = RemoteClient::new(port, session_id)?;
            Ok(Arc::new(RemotePage::new(client)))
        } else {
            let headless = settings.headless_with(forced);
            let mut sessions = self.sessions.lock().await;
            if let Some(mut sb) = sessions.remove(session_id) {
                let dead = matches!(sb.browser.try_wait(), Ok(Some(_)));
                if !dead && session_matches(sb.headed, sb.engine, headless, settings.engine) {
                    sb.last_used = Instant::now();
                    let page = Arc::new(LocalPage::new(sb.page.clone(), sb.headed));
                    sessions.insert(session_id.to_string(), sb);
                    return Ok(page);
                }
                shutdown(sb).await;
            }
            let sb = launch(session_id, root, &settings, headless).await?;
            let page = LocalPage::new(sb.page.clone(), sb.headed);
            sessions.insert(session_id.to_string(), sb);
            Ok(Arc::new(page))
        }
    }

    pub async fn has_session(&self, session_id: &str) -> bool {
        self.sessions.lock().await.contains_key(session_id)
    }

    pub async fn info(&self, session_id: &str) -> Option<BrowserInfo> {
        let (page, headed, directory) = {
            let sessions = self.sessions.lock().await;
            let sb = sessions.get(session_id)?;
            (sb.page.clone(), sb.headed, sb.directory.clone())
        };
        let url = page.url().await.ok().flatten().unwrap_or_default();
        let title = page.get_title().await.ok().flatten().unwrap_or_default();
        Some(BrowserInfo {
            headed,
            directory,
            url,
            title,
        })
    }

    pub async fn console(&self, session_id: &str) -> Option<SharedConsole> {
        self.sessions
            .lock()
            .await
            .get(session_id)
            .map(|sb| sb.console.clone())
    }

    pub async fn is_headed(&self, session_id: &str) -> Option<bool> {
        self.sessions
            .lock()
            .await
            .get(session_id)
            .map(|sb| sb.headed)
    }

    pub async fn navigate_history(
        &self,
        session_id: &str,
        action: HistoryAction,
    ) -> Result<(String, String), String> {
        let page = {
            let mut sessions = self.sessions.lock().await;
            let sb = sessions
                .get_mut(session_id)
                .ok_or_else(|| "no page is open in this session yet".to_string())?;
            sb.last_used = Instant::now();
            sb.page.clone()
        };
        navigate_page_history(&page, action).await?;
        let url = page.url().await.ok().flatten().unwrap_or_default();
        let title = page.get_title().await.ok().flatten().unwrap_or_default();
        Ok((url, title))
    }

    pub async fn capture_frame(self: &Arc<Self>, session_id: &str) -> Result<Frame, String> {
        self.mark_viewer(session_id);
        let (page, directory, headed, seq) = {
            let mut sessions = self.sessions.lock().await;
            let sb = sessions
                .get_mut(session_id)
                .ok_or_else(|| "no page is open in this session yet".to_string())?;
            sb.seq += 1;
            (sb.page.clone(), sb.directory.clone(), sb.headed, sb.seq)
        };
        let capture = frames::capture(&page).await?;
        Ok(frames::frame_from(
            session_id, &directory, seq, headed, capture,
        ))
    }

    pub fn mark_viewer(self: &Arc<Self>, session_id: &str) {
        self.viewers
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Instant::now());
        let active = self
            .activity
            .lock()
            .unwrap()
            .get(session_id)
            .map(|a| a.active)
            .unwrap_or(0);
        if active > 0 {
            self.maybe_start_streamer(session_id);
        }
    }

    pub fn viewer_recent(&self, session_id: &str) -> bool {
        self.viewers
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|t| t.elapsed() < frames::VIEWER_TTL)
    }

    fn should_stream(&self, session_id: &str, directory: &str) -> bool {
        if self.sink().is_none() {
            return false;
        }
        self.settings_for(Path::new(directory)).display == BrowserDisplay::Viewer
            || self.viewer_recent(session_id)
    }

    pub fn activity(self: &Arc<Self>, session_id: &str) -> ActivityGuard {
        {
            let mut activity = self.activity.lock().unwrap();
            activity.entry(session_id.to_string()).or_default().active += 1;
        }
        self.maybe_start_streamer(session_id);
        ActivityGuard {
            driver: Arc::downgrade(self),
            session_id: session_id.to_string(),
        }
    }

    pub fn active_calls(&self, session_id: &str) -> usize {
        self.activity
            .lock()
            .unwrap()
            .get(session_id)
            .map(|a| a.active)
            .unwrap_or(0)
    }

    pub fn is_streaming(&self, session_id: &str) -> bool {
        self.activity
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|a| a.streamer.as_ref())
            .is_some_and(|h| !h.is_finished())
    }

    fn end_activity(&self, session_id: &str) {
        let mut activity = self.activity.lock().unwrap();
        if let Some(a) = activity.get_mut(session_id) {
            a.active = a.active.saturating_sub(1);
        }
    }

    fn maybe_start_streamer(self: &Arc<Self>, session_id: &str) {
        let directory = match self.sessions.try_lock() {
            Ok(sessions) => sessions.get(session_id).map(|sb| sb.directory.clone()),
            Err(_) => None,
        };
        let Some(directory) = directory else {
            return;
        };
        if !self.should_stream(session_id, &directory) {
            return;
        }
        let mut activity = self.activity.lock().unwrap();
        let entry = activity.entry(session_id.to_string()).or_default();
        if entry.streamer.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(self);
        let sid = session_id.to_string();
        entry.streamer = Some(tokio::spawn(async move {
            loop {
                let Some(driver) = weak.upgrade() else {
                    break;
                };
                let active = driver.active_calls(&sid);
                let sink = driver.sink();
                if let (Some(sink), Ok(frame)) = (sink, driver.capture_frame_quiet(&sid).await) {
                    sink(frame);
                }
                if active == 0 || !driver.has_session(&sid).await {
                    break;
                }
                drop(driver);
                tokio::time::sleep(frames::FRAME_INTERVAL).await;
            }
        }));
    }

    async fn capture_frame_quiet(self: &Arc<Self>, session_id: &str) -> Result<Frame, String> {
        let (page, directory, headed, seq) = {
            let mut sessions = self.sessions.lock().await;
            let sb = sessions
                .get_mut(session_id)
                .ok_or_else(|| "no page".to_string())?;
            sb.seq += 1;
            (sb.page.clone(), sb.directory.clone(), sb.headed, sb.seq)
        };
        let capture = frames::capture(&page).await?;
        Ok(frames::frame_from(
            session_id, &directory, seq, headed, capture,
        ))
    }

    pub async fn close(&self, session_id: &str) -> bool {
        let removed = self.sessions.lock().await.remove(session_id);
        self.forget_activity(session_id);
        match removed {
            Some(sb) => {
                shutdown(sb).await;
                true
            }
            None => false,
        }
    }

    pub async fn close_all(&self) {
        let all: Vec<(String, SessionBrowser)> = self.sessions.lock().await.drain().collect();
        for (id, sb) in all {
            self.forget_activity(&id);
            shutdown(sb).await;
        }
    }

    pub async fn reap_idle(&self, max_idle: Duration) -> usize {
        let now = Instant::now();
        let idle: Vec<(String, SessionBrowser)> = {
            let mut sessions = self.sessions.lock().await;
            let ids: Vec<String> = sessions
                .iter()
                .filter(|(_, sb)| now.duration_since(sb.last_used) > max_idle)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| sessions.remove(&id).map(|sb| (id, sb)))
                .collect()
        };
        let n = idle.len();
        for (id, sb) in idle {
            tracing_debug("closing idle browser");
            self.forget_activity(&id);
            shutdown(sb).await;
        }
        n
    }

    fn forget_activity(&self, session_id: &str) {
        if let Some(a) = self.activity.lock().unwrap().remove(session_id)
            && let Some(h) = a.streamer
        {
            h.abort();
        }
        self.viewers.lock().unwrap().remove(session_id);
    }

    fn ensure_reaper(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        self.reaper.get_or_init(|| {
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(REAP_INTERVAL).await;
                    let Some(driver) = me.upgrade() else {
                        break;
                    };
                    driver.reap_idle(IDLE_TIMEOUT).await;
                }
            })
        });
    }
}

/// Back / forward / reload on a raw local page; shared by
/// [`BrowserDriver::navigate_history`] and [`super::page::LocalPage`].
pub async fn navigate_page_history(page: &Page, action: HistoryAction) -> Result<(), String> {
    match action {
        HistoryAction::Reload => {
            tokio::time::timeout(REQUEST_TIMEOUT, page.reload())
                .await
                .map_err(|_| "reload timed out".to_string())?
                .map_err(|e| format!("reload failed: {e}"))?;
        }
        HistoryAction::Back | HistoryAction::Forward => {
            let history = page
                .execute(GetNavigationHistoryParams::default())
                .await
                .map_err(|e| format!("navigation history unavailable: {e}"))?;
            let current = history.current_index;
            let target = match action {
                HistoryAction::Back => current - 1,
                _ => current + 1,
            };
            let entry = usize::try_from(target)
                .ok()
                .and_then(|i| history.entries.get(i))
                .ok_or_else(|| {
                    format!(
                        "cannot go {} from here",
                        if action == HistoryAction::Back {
                            "back"
                        } else {
                            "forward"
                        }
                    )
                })?;
            page.execute(NavigateToHistoryEntryParams::new(entry.id))
                .await
                .map_err(|e| format!("history navigation failed: {e}"))?;
            let _ = tokio::time::timeout(Duration::from_secs(10), page.wait_for_navigation()).await;
        }
    }
    Ok(())
}

/// Close the browser bound to `session_id` (called by `bebok-core` on turn
/// abort and session deletion). No-op when the session never opened one.
pub async fn close_session(session_id: &str) -> bool {
    if DRIVER.get().is_none() {
        return false;
    }
    BrowserDriver::global().close(session_id).await
}

/// Close every browser the process launched.
pub async fn close_all() {
    if DRIVER.get().is_none() {
        return;
    }
    BrowserDriver::global().close_all().await;
}

/// Remember the `browser` config section for an instance root on the global
/// driver (called by `bebok-core` on instance load/reload).
pub fn configure(root: &Path, settings: BrowserSettings) {
    BrowserDriver::global().configure(root, settings);
}

/// Install the global frame sink (called once by `bebok-core`).
pub fn set_frame_sink(sink: FrameSink) {
    BrowserDriver::global().set_frame_sink(sink);
}

fn tracing_debug(msg: &str) {
    let _ = msg;
}

fn normalize_root(root: &Path) -> PathBuf {
    let s = root.to_string_lossy();
    let trimmed = s.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        root.to_path_buf()
    } else {
        PathBuf::from(trimmed)
    }
}

/// Whether an existing session browser already matches the requested mode and
/// engine. `sb_headed` is the stored `headed` flag (the opposite of `headless`).
fn session_matches(
    sb_headed: bool,
    sb_engine: BrowserEngine,
    headless: bool,
    engine: BrowserEngine,
) -> bool {
    sb_headed != headless && sb_engine == engine
}

fn user_data_dir_for(session_id: &str) -> PathBuf {
    let safe: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::env::temp_dir()
        .join("bebok-browser")
        .join(format!("{safe}-{}", std::process::id()))
}

fn cleanup_user_data_dir(dir: &PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

/// The executable to launch, or a descriptive error listing what was probed.
pub fn resolve_executable() -> Result<PathBuf, String> {
    if let Some(p) = discovery::discover_binary() {
        return Ok(p);
    }
    chromiumoxide::detection::default_executable(Default::default()).map_err(|_| {
        format!(
            "no Chromium/Chrome/Edge binary found (probed: {}). Install Google Chrome, \
             Microsoft Edge or Chromium, or set BEBOK_BROWSER to the executable path.",
            discovery::probe_description()
        )
    })
}

/// One Chrome switch for the launch command line, kept as `key` + `values`
/// (no leading dashes) because chromiumoxide's `BrowserConfigBuilder::args`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchArg {
    pub key: String,
    pub values: Vec<String>,
}

impl LaunchArg {
    fn key(key: &str) -> Self {
        Self {
            key: key.to_string(),
            values: Vec::new(),
        }
    }

    fn values<V: ToString>(key: &str, values: impl IntoIterator<Item = V>) -> Self {
        Self {
            key: key.to_string(),
            values: values.into_iter().map(|v| v.to_string()).collect(),
        }
    }

    pub fn render(&self) -> String {
        if self.values.is_empty() {
            format!("--{}", self.key)
        } else {
            format!("--{}={}", self.key, self.values.join(","))
        }
    }
}

/// Everything needed to spawn a browser process, resolved before launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub executable: PathBuf,
    pub args: Vec<LaunchArg>,
    pub user_data_dir: PathBuf,
    pub headless: bool,
    pub env: Vec<(String, String)>,
}

/// Extra Chrome arguments for a launch. Headed: a real window of the nominal
/// viewport size, optionally placed where the desktop client asked, and no
pub fn launch_args(settings: &BrowserSettings, headless: bool) -> Vec<LaunchArg> {
    let mut args = vec![
        LaunchArg::key("disable-gpu"),
        LaunchArg::key("no-first-run"),
        LaunchArg::key("no-default-browser-check"),
    ];
    if !headless {
        args.push(LaunchArg::key("disable-infobars"));
        args.push(LaunchArg::key("disable-session-crashed-bubble"));
        args.push(LaunchArg::key("disable-sync"));
        args.push(LaunchArg::values(
            "disable-features",
            ["Translate", "MediaRouter", "msEdgeWelcomePage"],
        ));
        if let Some((x, y)) = settings.effective_window_position() {
            args.push(LaunchArg::values("window-position", [x, y]));
        }
    }
    args
}

/// Launch arguments for the CloakBrowser backend. Deliberately minimal:
/// CloakBrowser is not Chrome, so Chrome-only switches are not passed.
pub fn cloak_launch_args(settings: &BrowserSettings, headless: bool) -> Vec<LaunchArg> {
    let mut args = vec![
        LaunchArg::key("no-first-run"),
        LaunchArg::key("no-default-browser-check"),
    ];
    if !headless && let Some((x, y)) = settings.effective_window_position() {
        args.push(LaunchArg::values("window-position", [x, y]));
    }
    for raw in &settings.cloak.extra_args {
        if let Some(arg) = parse_extra_arg(raw) {
            args.push(arg);
        }
    }
    args
}

/// Parse one user-supplied extra argument. Trims, strips a single leading
/// `--`, splits on the first `=` into key + single value. Entries with an
/// empty key are skipped.
fn parse_extra_arg(raw: &str) -> Option<LaunchArg> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("--").unwrap_or(trimmed);
    let (key, value) = match stripped.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim().to_string())),
        None => (stripped.trim(), None),
    };
    if key.is_empty() {
        return None;
    }
    Some(match value {
        Some(v) => LaunchArg {
            key: key.to_string(),
            values: vec![v],
        },
        None => LaunchArg::key(key),
    })
}

/// Resolve everything needed to spawn the browser, without spawning it.
pub(crate) fn launch_spec_with<S, C, E>(
    settings: &BrowserSettings,
    session_id: &str,
    headless: bool,
    resolve_system: S,
    resolve_cloak: C,
    license: E,
) -> Result<LaunchSpec, String>
where
    S: Fn() -> Result<PathBuf, String>,
    C: Fn(&super::settings::CloakSettings) -> Result<PathBuf, String>,
    E: Fn() -> Result<String, String>,
{
    let user_data_dir = user_data_dir_for(session_id);
    match settings.engine {
        BrowserEngine::System => Ok(LaunchSpec {
            executable: resolve_system()?,
            args: launch_args(settings, headless),
            user_data_dir,
            headless,
            env: Vec::new(),
        }),
        BrowserEngine::Cloak => {
            if !discovery::cloak_supported_platform() {
                return Err(
                    "browser.engine is \"cloak\" but CloakBrowser is not supported on this \
                     platform (supported: linux, windows, macos)."
                        .to_string(),
                );
            }
            let executable = resolve_cloak(&settings.cloak)?;
            let key = license()?;
            Ok(LaunchSpec {
                executable,
                args: cloak_launch_args(settings, headless),
                user_data_dir,
                headless,
                env: vec![(discovery::CLOAK_LICENSE_ENV.to_string(), key)],
            })
        }
    }
}

/// Resolve the launch spec using the real resolvers.
pub fn launch_spec(
    settings: &BrowserSettings,
    session_id: &str,
    headless: bool,
) -> Result<LaunchSpec, String> {
    launch_spec_with(
        settings,
        session_id,
        headless,
        resolve_executable,
        discovery::cloak_executable,
        discovery::cloak_license_key,
    )
}

async fn launch(
    session_id: &str,
    root: &Path,
    settings: &BrowserSettings,
    headless: bool,
) -> Result<SessionBrowser, String> {
    let spec = launch_spec(settings, session_id, headless).map_err(|e| {
        discovery::redact_secret(
            &e,
            &std::env::var(discovery::CLOAK_LICENSE_ENV).unwrap_or_default(),
        )
    })?;
    let executable = spec.executable.clone();
    let user_data_dir = spec.user_data_dir.clone();
    let secret = spec
        .env
        .iter()
        .find(|(k, _)| k == discovery::CLOAK_LICENSE_ENV)
        .map(|(_, v)| v.clone());
    let redact = |msg: String| match &secret {
        Some(s) => discovery::redact_secret(&msg, s),
        None => msg,
    };
    let _ = std::fs::create_dir_all(&user_data_dir);

    let mut builder = BrowserConfig::builder()
        .chrome_executable(&executable)
        .window_size(VIEWPORT_WIDTH, VIEWPORT_HEIGHT)
        .user_data_dir(&user_data_dir)
        .launch_timeout(LAUNCH_TIMEOUT)
        .request_timeout(REQUEST_TIMEOUT);
    for arg in &spec.args {
        let values = arg.values.iter().map(String::as_str).collect::<Vec<_>>();
        builder = builder.arg((arg.key.as_str(), values.as_slice()));
    }
    for (key, value) in &spec.env {
        builder = builder.env(key.clone(), value.clone());
    }
    if spec.headless {
        builder = builder.new_headless_mode().viewport(Viewport {
            width: VIEWPORT_WIDTH,
            height: VIEWPORT_HEIGHT,
            device_scale_factor: Some(1.0),
            emulating_mobile: false,
            is_landscape: true,
            has_touch: false,
        });
    } else {
        builder = builder.with_head().viewport(None);
    }
    if std::env::var_os("BEBOK_BROWSER_NO_SANDBOX").is_some() {
        builder = builder.no_sandbox();
    }
    let config = builder
        .build()
        .map_err(|e| redact(format!("browser config: {e}")))?;

    let (mut browser, mut handler) =
        match tokio::time::timeout(LAUNCH_TIMEOUT, Browser::launch(config)).await {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => {
                cleanup_user_data_dir(&user_data_dir);
                return Err(redact(format!(
                    "failed to launch {}: {e}",
                    executable.display()
                )));
            }
            Err(_) => {
                cleanup_user_data_dir(&user_data_dir);
                return Err(redact(format!(
                    "timed out launching {} after {}s",
                    executable.display(),
                    LAUNCH_TIMEOUT.as_secs()
                )));
            }
        };
    let handler_task = tokio::spawn(async move {
        while let Some(item) = handler.next().await {
            if item.is_err() {
                break;
            }
        }
    });

    let mut page = None;
    if !spec.headless
        && let Ok(Ok(mut pages)) =
            tokio::time::timeout(Duration::from_secs(5), browser.pages()).await
        && !pages.is_empty()
    {
        page = Some(pages.remove(0));
    }
    let page = match page {
        Some(p) => p,
        None => {
            match tokio::time::timeout(REQUEST_TIMEOUT, browser.new_page("about:blank")).await {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => {
                    handler_task.abort();
                    let _ = browser.kill().await;
                    cleanup_user_data_dir(&user_data_dir);
                    return Err(redact(format!("failed to open a page: {e}")));
                }
                Err(_) => {
                    handler_task.abort();
                    let _ = browser.kill().await;
                    cleanup_user_data_dir(&user_data_dir);
                    return Err(redact("timed out opening the first page".to_string()));
                }
            }
        }
    };

    let console: SharedConsole = Arc::new(std::sync::Mutex::new(ConsoleBuffer::default()));
    let console_task = match console::attach(&page, console.clone()).await {
        Ok(task) => Some(task),
        Err(e) => {
            tracing_debug(&format!("console capture unavailable: {e}"));
            None
        }
    };

    Ok(SessionBrowser {
        browser,
        page,
        handler: handler_task,
        last_used: Instant::now(),
        user_data_dir,
        directory: root.to_string_lossy().into_owned(),
        headed: !spec.headless,
        engine: settings.engine,
        seq: 0,
        console,
        console_task,
    })
}

async fn shutdown(mut sb: SessionBrowser) {
    let _ = tokio::time::timeout(Duration::from_secs(5), sb.browser.close()).await;
    if !matches!(sb.browser.try_wait(), Ok(Some(_))) {
        let _ = sb.browser.kill().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), sb.browser.wait()).await;
    sb.handler.abort();
    if let Some(task) = sb.console_task.take() {
        task.abort();
    }
    cleanup_user_data_dir(&sb.user_data_dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::settings::BrowserRemote;

    #[test]
    fn user_data_dir_is_per_session_and_filesystem_safe() {
        let a = user_data_dir_for("11111111-2222-3333-4444-555555555555");
        let b = user_data_dir_for("weird/id:with*chars");
        assert_ne!(a, b);
        let leaf = b.file_name().unwrap().to_string_lossy().to_string();
        assert!(!leaf.contains('/') && !leaf.contains(':') && !leaf.contains('*'));
        assert!(a.starts_with(std::env::temp_dir().join("bebok-browser")));
    }

    #[test]
    fn settings_are_per_root_and_default_when_unset() {
        let driver = BrowserDriver::default();
        let root = Path::new("C:/projects/a");
        assert_eq!(driver.settings_for(root), BrowserSettings::default());
        driver.configure(
            root,
            BrowserSettings {
                display: BrowserDisplay::Viewer,
                window_position: Some((1, 2)),
                ..BrowserSettings::default()
            },
        );
        assert_eq!(driver.settings_for(root).display, BrowserDisplay::Viewer);
        assert_eq!(
            driver.settings_for(Path::new("C:/projects/a/")).display,
            BrowserDisplay::Viewer
        );
        assert_eq!(
            driver.settings_for(Path::new("C:/projects/b")).display,
            BrowserDisplay::Headed
        );
    }

    #[test]
    fn launch_args_differ_between_headed_and_headless() {
        let settings = BrowserSettings {
            display: BrowserDisplay::Headed,
            window_position: Some((1300, 40)),
            ..BrowserSettings::default()
        };
        let headed: Vec<String> = launch_args(&settings, false)
            .iter()
            .map(LaunchArg::render)
            .collect();
        assert!(headed.iter().any(|a| a == "--window-position=1300,40"));
        assert!(headed.iter().any(|a| a == "--disable-infobars"));
        assert!(headed.iter().any(|a| a == "--no-first-run"));
        assert!(
            headed
                .iter()
                .any(|a| a == "--disable-features=Translate,MediaRouter,msEdgeWelcomePage")
        );
        let headless: Vec<String> = launch_args(&settings, true)
            .iter()
            .map(LaunchArg::render)
            .collect();
        assert!(!headless.iter().any(|a| a.starts_with("--window-position")));
        assert!(!headless.iter().any(|a| a == "--disable-infobars"));
        assert!(headless.iter().any(|a| a == "--no-first-run"));
        let none = launch_args(&BrowserSettings::default(), false);
        if std::env::var_os("BEBOK_BROWSER_WINDOW_POS").is_none() {
            assert!(!none.iter().any(|a| a.key == "window-position"));
        }
    }

    #[test]
    fn launch_args_are_prefixed_exactly_once() {
        let settings = BrowserSettings {
            display: BrowserDisplay::Headed,
            window_position: Some((10, 20)),
            ..BrowserSettings::default()
        };
        for headless in [false, true] {
            for arg in launch_args(&settings, headless) {
                assert!(
                    !arg.key.starts_with('-'),
                    "key must not carry its own dashes: {}",
                    arg.key
                );
                assert!(
                    !arg.key.contains('='),
                    "values go in `values`, not the key: {}",
                    arg.key
                );
                let rendered = arg.render();
                assert!(rendered.starts_with("--"), "{rendered}");
                assert!(!rendered.starts_with("---"), "double prefix: {rendered}");
                assert_eq!(rendered.matches("--").count(), 1, "{rendered}");
            }
        }
    }

    #[tokio::test]
    async fn viewer_marks_expire_and_close_forgets_them() {
        let driver = Arc::new(BrowserDriver::default());
        assert!(!driver.viewer_recent("s"));
        driver.mark_viewer("s");
        assert!(driver.viewer_recent("s"));
        driver.close("s").await;
        assert!(!driver.viewer_recent("s"));
        let err = driver.capture_frame("s").await.unwrap_err();
        assert!(err.contains("no page is open"), "{err}");
        let err = driver
            .navigate_history("s", HistoryAction::Back)
            .await
            .unwrap_err();
        assert!(err.contains("no page is open"), "{err}");
    }

    #[test]
    fn should_stream_requires_a_sink_and_a_watcher() {
        let driver = Arc::new(BrowserDriver::default());
        let root = "C:/projects/x";
        driver.configure(
            Path::new(root),
            BrowserSettings {
                display: BrowserDisplay::Viewer,
                window_position: None,
                ..BrowserSettings::default()
            },
        );
        assert!(!driver.should_stream("s", root));
        driver.set_frame_sink(Arc::new(|_f| {}));
        assert!(driver.should_stream("s", root));
        driver.configure(Path::new(root), BrowserSettings::default());
        assert!(!driver.should_stream("s", root));
        driver.mark_viewer("s");
        assert!(driver.should_stream("s", root));
    }

    #[test]
    fn remote_enabled_without_port_returns_error() {
        let driver = BrowserDriver::default();
        let root = Path::new("C:/projects/b");
        driver.configure(
            root,
            BrowserSettings {
                display: BrowserDisplay::Headed,
                window_position: None,
                remote: BrowserRemote {
                    enabled: true,
                    extension_port: None,
                    tab_id: None,
                },
                ..BrowserSettings::default()
            },
        );
        let settings = driver.settings_for(root);
        assert!(settings.remote.enabled);
        assert!(settings.remote.extension_port.is_none());
    }
}

#[cfg(test)]
mod cloak_tests {
    use super::*;
    use crate::browser::settings::{BrowserEngine, CloakSettings};

    fn cloak_settings() -> BrowserSettings {
        BrowserSettings {
            engine: BrowserEngine::Cloak,
            cloak: CloakSettings {
                executable_path: Some(PathBuf::from("/opt/cloak/cloak")),
                extra_args: vec!["--foo=bar".to_string(), "baz".to_string()],
            },
            ..BrowserSettings::default()
        }
    }

    #[test]
    fn session_matches_requires_same_mode_and_engine() {
        assert!(session_matches(
            false,
            BrowserEngine::System,
            true,
            BrowserEngine::System
        ));
        assert!(session_matches(
            true,
            BrowserEngine::System,
            false,
            BrowserEngine::System
        ));
        assert!(!session_matches(
            false,
            BrowserEngine::System,
            false,
            BrowserEngine::System
        ));
        assert!(session_matches(
            true,
            BrowserEngine::Cloak,
            false,
            BrowserEngine::Cloak
        ));
        assert!(!session_matches(
            false,
            BrowserEngine::System,
            true,
            BrowserEngine::Cloak
        ));
    }

    #[test]
    fn system_launch_spec_keeps_existing_args_and_no_cloak_env() {
        let settings = BrowserSettings::default();
        let spec = launch_spec_with(
            &settings,
            "sess",
            true,
            || Ok(PathBuf::from("/usr/bin/chrome")),
            |_| -> Result<PathBuf, String> {
                panic!("cloak resolver must not be called for system engine")
            },
            || -> Result<String, String> { panic!("license must not be read for system engine") },
        )
        .unwrap();
        assert_eq!(spec.executable, PathBuf::from("/usr/bin/chrome"));
        assert_eq!(spec.args, launch_args(&settings, true));
        assert!(spec.env.is_empty());
        assert!(spec.headless);
        assert!(
            spec.user_data_dir
                .starts_with(std::env::temp_dir().join("bebok-browser"))
        );
    }

    #[test]
    fn cloak_launch_spec_uses_cloak_executable_and_license_env() {
        let settings = cloak_settings();
        let spec = launch_spec_with(
            &settings,
            "sess",
            true,
            || -> Result<PathBuf, String> {
                panic!("system resolver must not be called for cloak engine")
            },
            |c| {
                assert_eq!(
                    c.executable_path.as_deref(),
                    Some(Path::new("/opt/cloak/cloak"))
                );
                Ok(PathBuf::from("/opt/cloak/cloak"))
            },
            || Ok("super-secret-key".to_string()),
        )
        .unwrap();
        assert_eq!(spec.executable, PathBuf::from("/opt/cloak/cloak"));
        let rendered: Vec<String> = spec.args.iter().map(LaunchArg::render).collect();
        assert!(
            !rendered.iter().any(|a| a == "--disable-gpu"),
            "{rendered:?}"
        );
        assert!(rendered.iter().any(|a| a == "--foo=bar"), "{rendered:?}");
        assert!(rendered.iter().any(|a| a == "--baz"), "{rendered:?}");
        assert!(rendered.iter().any(|a| a == "--no-first-run"));
        assert_eq!(
            spec.env,
            vec![(
                discovery::CLOAK_LICENSE_ENV.to_string(),
                "super-secret-key".to_string()
            )]
        );
    }

    #[test]
    fn cloak_missing_executable_propagates_error() {
        let settings = cloak_settings();
        let err = launch_spec_with(
            &settings,
            "sess",
            true,
            || -> Result<PathBuf, String> { unreachable!() },
            |_| Err("no cloak binary at /opt/cloak/cloak".to_string()),
            || Ok("super-secret-key".to_string()),
        )
        .unwrap_err();
        assert!(err.contains("/opt/cloak/cloak"), "{err}");
    }

    #[test]
    fn cloak_missing_license_propagates_error_without_leaking_secret() {
        let settings = cloak_settings();
        let err = launch_spec_with(
            &settings,
            "sess",
            true,
            || -> Result<PathBuf, String> { unreachable!() },
            |_| Ok(PathBuf::from("/opt/cloak/cloak")),
            || Err("BEBOK_CLOAK_LICENSE_KEY is not set".to_string()),
        )
        .unwrap_err();
        assert!(err.contains("BEBOK_CLOAK_LICENSE_KEY"), "{err}");
        assert!(!err.contains("super-secret-key"), "{err}");
    }

    #[test]
    fn cloak_launch_args_headed_includes_window_position_headless_omits_it() {
        let mut settings = cloak_settings();
        settings.window_position = Some((100, 200));
        let headed: Vec<String> = cloak_launch_args(&settings, false)
            .iter()
            .map(LaunchArg::render)
            .collect();
        assert!(headed.iter().any(|a| a == "--window-position=100,200"));
        let headless: Vec<String> = cloak_launch_args(&settings, true)
            .iter()
            .map(LaunchArg::render)
            .collect();
        assert!(!headless.iter().any(|a| a.starts_with("--window-position")));
        for banned in [
            "--disable-gpu",
            "--disable-infobars",
            "--disable-session-crashed-bubble",
            "--disable-sync",
            "--disable-features",
        ] {
            assert!(!headed.iter().any(|a| a == banned), "{banned}");
            assert!(!headless.iter().any(|a| a == banned), "{banned}");
        }
    }

    #[test]
    fn extra_args_parse_flag_and_key_value() {
        let mut settings = cloak_settings();
        settings.cloak.extra_args = vec![
            "--foo=bar".to_string(),
            "foo".to_string(),
            "  --spaced=1  ".to_string(),
            "--=novalue".to_string(),
            "".to_string(),
            "   ".to_string(),
            "--flag".to_string(),
        ];
        let rendered: Vec<String> = cloak_launch_args(&settings, true)
            .iter()
            .map(LaunchArg::render)
            .collect();
        assert!(rendered.contains(&"--foo=bar".to_string()), "{rendered:?}");
        assert!(rendered.contains(&"--foo".to_string()), "{rendered:?}");
        assert!(rendered.contains(&"--spaced=1".to_string()), "{rendered:?}");
        assert!(rendered.contains(&"--flag".to_string()), "{rendered:?}");
        assert!(
            !rendered.iter().any(|a| a.starts_with("--=")),
            "{rendered:?}"
        );
    }
}
