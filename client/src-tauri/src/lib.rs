//! Bebok desktop shell (Tauri 2) - M3.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{Emitter, Manager};
use tauri_plugin_shell::process::{CommandChild, CommandEvent};
use tauri_plugin_shell::ShellExt;

#[derive(Debug, Clone, Serialize)]
struct EngineConnectionInfo {
    #[serde(rename = "baseUrl")]
    base_url: String,
}

#[derive(Debug, Clone, Serialize)]
struct DesktopInfo {
    version: String,
    debug: bool,
    os: &'static str,
    arch: &'static str,
}

#[derive(Debug, Clone, Serialize)]
struct UpdateInfo {
    version: String,
    #[serde(rename = "currentVersion")]
    current_version: String,
    notes: Option<String>,
    date: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

#[cfg(desktop)]
#[derive(Default)]
struct PendingUpdate(Mutex<Option<tauri_plugin_updater::Update>>);

#[derive(Default)]
struct EngineState {
    ready: Mutex<Option<EngineConnectionInfo>>,
    child: Mutex<Option<CommandChild>>,
}

impl EngineState {
    fn mark_ready(&self, info: EngineConnectionInfo) {
        *self.ready.lock().unwrap() = Some(info);
    }

    fn kill_child(&self) {
        if let Some(child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
        }
    }
}

#[derive(Default)]
struct DeepLinks(Mutex<Vec<String>>);

const DEEP_LINK_SCHEME: &str = "bebok";

const DEEP_LINK_EVENT: &str = "deep-link://pending";

#[cfg(desktop)]
fn queue_deep_links<I: IntoIterator<Item = String>>(app: &tauri::AppHandle, urls: I) {
    let accepted: Vec<String> = urls.into_iter().filter(|u| is_bebok_link(u)).collect();
    if accepted.is_empty() {
        return;
    }
    app.state::<DeepLinks>().0.lock().unwrap().extend(accepted);
    let _ = app.emit(DEEP_LINK_EVENT, ());
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.set_focus();
    }
}

fn is_bebok_link(url: &str) -> bool {
    url.split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(DEEP_LINK_SCHEME))
}

#[tauri::command]
fn deep_link_take(links: tauri::State<'_, DeepLinks>) -> Vec<String> {
    std::mem::take(&mut *links.0.lock().unwrap())
}

#[tauri::command]
async fn engine_info(
    state: tauri::State<'_, Arc<EngineState>>,
) -> Result<EngineConnectionInfo, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(info) = state.ready.lock().unwrap().clone() {
            return Ok(info);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("engine sidecar did not become ready in time".to_string());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tauri::command]
fn desktop_info(app: tauri::AppHandle) -> DesktopInfo {
    DesktopInfo {
        version: app.package_info().version.to_string(),
        debug: cfg!(debug_assertions),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    }
}

#[tauri::command]
fn relaunch_after_update(app: tauri::AppHandle, state: tauri::State<'_, Arc<EngineState>>) {
    state.kill_child();
    app.restart();
}

#[cfg(desktop)]
#[tauri::command]
async fn update_check(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Arc<EngineState>>,
    pending: tauri::State<'_, PendingUpdate>,
) -> Result<Option<UpdateInfo>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let state_for_exit = engine.inner().clone();
    let update = app
        .updater_builder()
        .on_before_exit(move || state_for_exit.kill_child())
        .build()
        .map_err(|err| err.to_string())?
        .check()
        .await
        .map_err(|err| err.to_string())?;

    let info = update.as_ref().map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone(),
        date: u.date.map(|d| d.to_string()),
    });
    *pending.0.lock().unwrap() = update;
    Ok(info)
}

#[cfg(desktop)]
#[tauri::command]
async fn update_install(
    window: tauri::Window,
    pending: tauri::State<'_, PendingUpdate>,
) -> Result<(), String> {
    let update = pending
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "no pending update - run update_check first".to_string())?;

    let mut downloaded: u64 = 0;
    let progress_window = window.clone();
    update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ =
                    progress_window.emit("update://progress", UpdateProgress { downloaded, total });
            },
            || {},
        )
        .await
        .map_err(|err| err.to_string())
}

fn viewer_label(session_id: &str) -> String {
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
    format!("browser-viewer-{safe}")
}

fn viewer_url(session_id: &str) -> String {
    route_with_session("browser-view", session_id)
}

fn route_with_session(route: &str, session_id: &str) -> String {
    let mut encoded = String::new();
    for b in session_id.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(b as char)
            }
            _ => encoded.push_str(&format!("%{b:02X}")),
        }
    }
    format!("{route}?session={encoded}")
}

const BROWSER_TOOLBAR_HEIGHT: f64 = 44.0;
const BROWSER_WINDOW_SIZE: (f64, f64) = (1280.0, 900.0);
const BROWSER_PAGE_EVENT: &str = "browser-page-url";

fn browser_window_label(session_id: &str) -> String {
    format!("browser-window-{}", safe_label(session_id))
}

fn browser_toolbar_label(session_id: &str) -> String {
    format!("browser-toolbar-{}", safe_label(session_id))
}

fn browser_page_label(session_id: &str) -> String {
    format!("browser-page-{}", safe_label(session_id))
}

fn safe_label(session_id: &str) -> String {
    session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Pages in the real browser window: plain http(s) only, typed by the user.
fn parse_page_url(raw: &str) -> Result<tauri::Url, String> {
    let url = tauri::Url::parse(raw.trim()).map_err(|err| format!("invalid url: {err}"))?;
    match url.scheme() {
        "http" | "https" => Ok(url),
        other => Err(format!("unsupported url scheme: {other}")),
    }
}

#[derive(Debug, Clone, Serialize)]
struct BrowserPageEvent {
    #[serde(rename = "sessionID")]
    session_id: String,
    url: String,
}

/// Lays out the toolbar on top and the page below it, for a window of `width x height` logical px.
fn layout_browser_window(app: &tauri::AppHandle, session_id: &str, width: f64, height: f64) {
    if let Some(toolbar) = app.get_webview(&browser_toolbar_label(session_id)) {
        let _ = toolbar.set_position(tauri::LogicalPosition::new(0.0, 0.0));
        let _ = toolbar.set_size(tauri::LogicalSize::new(width, BROWSER_TOOLBAR_HEIGHT));
    }
    if let Some(page) = app.get_webview(&browser_page_label(session_id)) {
        let _ = page.set_position(tauri::LogicalPosition::new(0.0, BROWSER_TOOLBAR_HEIGHT));
        let _ = page.set_size(tauri::LogicalSize::new(
            width,
            (height - BROWSER_TOOLBAR_HEIGHT).max(0.0),
        ));
    }
}

/// Opens a real browser window (own WebView2 with the page; the agent's Chromium is separate).
/// Async for the same WebView2 reason as `open_browser_viewer`.
#[tauri::command]
async fn open_browser_window(
    app: tauri::AppHandle,
    session_id: String,
    url: Option<String>,
) -> Result<(), String> {
    if session_id.trim().is_empty() {
        return Err("session_id must not be empty".to_string());
    }
    let requested = url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_page_url)
        .transpose()?;

    let window_label = browser_window_label(&session_id);
    if let Some(existing) = app.get_window(&window_label) {
        let _ = existing.unminimize();
        let _ = existing.set_focus();
        if let (Some(target), Some(page)) =
            (requested, app.get_webview(&browser_page_label(&session_id)))
        {
            page.navigate(target).map_err(|err| err.to_string())?;
        }
        return Ok(());
    }

    let start = match requested {
        Some(target) => target,
        None => tauri::Url::parse("about:blank").map_err(|err| err.to_string())?,
    };
    let window = tauri::window::WindowBuilder::new(&app, &window_label)
        .title("Bebok - Browser")
        .inner_size(BROWSER_WINDOW_SIZE.0, BROWSER_WINDOW_SIZE.1)
        .min_inner_size(640.0, 480.0)
        .build()
        .map_err(|err| format!("failed to open the browser window: {err}"))?;

    let (width, height) = BROWSER_WINDOW_SIZE;
    // Toolbar: the Bebok UI (route `browser-toolbar`), only it gets IPC (see capabilities).
    let toolbar = tauri::webview::WebviewBuilder::new(
        browser_toolbar_label(&session_id),
        tauri::WebviewUrl::App(route_with_session("browser-toolbar", &session_id).into()),
    );
    window
        .add_child(
            toolbar,
            tauri::LogicalPosition::new(0.0, 0.0),
            tauri::LogicalSize::new(width, BROWSER_TOOLBAR_HEIGHT),
        )
        .map_err(|err| format!("failed to add browser toolbar: {err}"))?;

    // Page: external site, no Tauri IPC. Navigations are reported to the toolbar.
    let page_label = browser_page_label(&session_id);
    let nav_app = app.clone();
    let nav_session = session_id.clone();
    let new_window_app = app.clone();
    let new_window_label = page_label.clone();
    let page = tauri::webview::WebviewBuilder::new(page_label, tauri::WebviewUrl::External(start))
        .on_navigation(move |url| {
            let _ = nav_app.emit(
                BROWSER_PAGE_EVENT,
                BrowserPageEvent {
                    session_id: nav_session.clone(),
                    url: url.to_string(),
                },
            );
            true
        })
        .on_new_window(move |url, _| {
            // Pop-ups stay in the same page instead of spawning uncontrolled windows.
            if let Some(page) = new_window_app.get_webview(&new_window_label) {
                let _ = page.navigate(url);
            }
            tauri::webview::NewWindowResponse::Deny
        });
    window
        .add_child(
            page,
            tauri::LogicalPosition::new(0.0, BROWSER_TOOLBAR_HEIGHT),
            tauri::LogicalSize::new(width, height - BROWSER_TOOLBAR_HEIGHT),
        )
        .map_err(|err| format!("failed to add browser page: {err}"))?;

    let resize_app = app.clone();
    let resize_session = session_id.clone();
    let resize_window = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Resized(size) = event {
            let scale = resize_window.scale_factor().unwrap_or(1.0);
            let logical = size.to_logical::<f64>(scale);
            layout_browser_window(&resize_app, &resize_session, logical.width, logical.height);
        }
    });
    Ok(())
}

/// Toolbar actions on the real browser page.
#[tauri::command]
async fn browser_page_action(
    app: tauri::AppHandle,
    session_id: String,
    action: String,
    url: Option<String>,
) -> Result<(), String> {
    let page = app
        .get_webview(&browser_page_label(&session_id))
        .ok_or_else(|| "browser window is not open".to_string())?;
    match action.as_str() {
        "navigate" => {
            let target = parse_page_url(url.as_deref().unwrap_or(""))?;
            page.navigate(target).map_err(|err| err.to_string())
        }
        "back" => page.eval("history.back()").map_err(|err| err.to_string()),
        "forward" => page
            .eval("history.forward()")
            .map_err(|err| err.to_string()),
        "reload" => page.reload().map_err(|err| err.to_string()),
        other => Err(format!("unknown browser action: {other}")),
    }
}

/// Current URL of the real browser page (the toolbar asks once on load).
#[tauri::command]
async fn browser_page_url(app: tauri::AppHandle, session_id: String) -> Result<String, String> {
    let page = app
        .get_webview(&browser_page_label(&session_id))
        .ok_or_else(|| "browser window is not open".to_string())?;
    page.url()
        .map(|u| u.to_string())
        .map_err(|err| err.to_string())
}

const VIEWER_SIZE: (f64, f64) = (1360.0, 980.0);
const VIEWER_GAP: f64 = 8.0;

fn position_right_of(
    outer_position: Option<(i32, i32)>,
    outer_size: Option<(u32, u32)>,
    scale_factor: f64,
) -> Option<(f64, f64)> {
    let (x, y) = outer_position?;
    let (w, _) = outer_size?;
    let scale = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    Some(((x as f64 + w as f64) / scale + VIEWER_GAP, y as f64 / scale))
}

// Must stay `async`: on Windows a synchronous command creating a WebView2 window
// deadlocks the main thread (tauri-apps/wry#583) - white window, app frozen.
#[tauri::command]
async fn open_browser_viewer(app: tauri::AppHandle, session_id: String) -> Result<(), String> {
    if session_id.trim().is_empty() {
        return Err("session_id must not be empty".to_string());
    }
    let label = viewer_label(&session_id);
    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.unminimize();
        let _ = existing.set_focus();
        return Ok(());
    }
    let mut builder = tauri::WebviewWindowBuilder::new(
        &app,
        &label,
        tauri::WebviewUrl::App(viewer_url(&session_id).into()),
    )
    .title("Bebok - Browser")
    .inner_size(VIEWER_SIZE.0, VIEWER_SIZE.1)
    .min_inner_size(640.0, 480.0);
    if let Some(main) = app.get_webview_window("main") {
        let position = position_right_of(
            main.outer_position().ok().map(|p| (p.x, p.y)),
            main.outer_size().ok().map(|s| (s.width, s.height)),
            main.scale_factor().unwrap_or(1.0),
        );
        if let Some((x, y)) = position {
            builder = builder.position(x, y);
        }
    }
    builder
        .build()
        .map(|_| ())
        .map_err(|err| format!("failed to open the browser viewer window: {err}"))
}

#[cfg(desktop)]
fn invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        engine_info,
        open_browser_viewer,
        desktop_info,
        relaunch_after_update,
        update_check,
        update_install,
        deep_link_take,
        open_browser_window,
        browser_page_action,
        browser_page_url
    ]
}

#[cfg(not(desktop))]
fn invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        engine_info,
        open_browser_viewer,
        desktop_info,
        relaunch_after_update,
        deep_link_take,
        open_browser_window,
        browser_page_action,
        browser_page_url
    ]
}

fn parse_ready(line: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(line);
    let prefix = "BEBOK_READY ";
    text.strip_prefix(prefix)
        .map(|rest| rest.trim().to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let engine_state = Arc::new(EngineState::default());

    let builder = tauri::Builder::default();

    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.unminimize();
            let _ = main.set_focus();
        }
    }));

    let builder = builder
        .manage(engine_state.clone())
        .manage(DeepLinks::default())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init());

    #[cfg(desktop)]
    let builder = builder
        .manage(PendingUpdate::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_deep_link::init());

    builder
        .setup(move |app| {
            #[cfg(desktop)]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                #[cfg(any(windows, target_os = "linux"))]
                if let Err(err) = app.deep_link().register_all() {
                    tracing_log_to_stderr(&format!("deep link: cannot register bebok:// ({err})"));
                }
                let handle = app.handle().clone();
                app.deep_link().on_open_url(move |event| {
                    queue_deep_links(&handle, event.urls().into_iter().map(|u| u.to_string()));
                });
                if let Ok(Some(urls)) = app.deep_link().get_current() {
                    queue_deep_links(app.handle(), urls.into_iter().map(|u| u.to_string()));
                }
            }

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let sidecar = match handle.shell().sidecar("bebok-server") {
                    Ok(command) => command,
                    Err(err) => {
                        eprintln!("failed to resolve bebok-server sidecar: {err}");
                        return;
                    }
                };

                let mut port_arg = "0".to_string();
                if let Ok(pinned) = std::env::var("BEBOK_PORT") {
                    let pinned = pinned.trim().to_string();
                    if !pinned.is_empty() {
                        if pinned.parse::<u16>().is_ok() {
                            eprintln!("engine sidecar: pinned port {pinned} (BEBOK_PORT)");
                            port_arg = pinned;
                        } else {
                            eprintln!(
                                "engine sidecar: ignoring invalid BEBOK_PORT={pinned:?}, using random port"
                            );
                        }
                    }
                }
                if port_arg == "0" {
                    eprintln!("engine sidecar: random port (--port 0)");
                }

                let (mut rx, child) = match sidecar.args(["--port", &port_arg]).spawn() {
                    Ok(pair) => pair,
                    Err(err) => {
                        eprintln!("failed to spawn bebok-server sidecar: {err}");
                        return;
                    }
                };

                engine_state.child.lock().unwrap().replace(child);

                while let Some(event) = rx.recv().await {
                    match event {
                        CommandEvent::Stdout(line) => {
                            if engine_state.ready.lock().unwrap().is_none() {
                                if let Some(url) = parse_ready(&line) {
                                    tracing_log_to_stderr(&format!(
                                        "engine ready at {url} (sidecar)"
                                    ));
                                    engine_state.mark_ready(EngineConnectionInfo { base_url: url });
                                }
                            }
                        }
                        CommandEvent::Stderr(line) => {
                            tracing_log_to_stderr(&String::from_utf8_lossy(&line));
                        }
                        CommandEvent::Error(err) => {
                            tracing_log_to_stderr(&format!("engine sidecar error: {err}"));
                        }
                        CommandEvent::Terminated(payload) => {
                            tracing_log_to_stderr(&format!(
                                "engine sidecar exited: code={:?} signal={:?}",
                                payload.code, payload.signal
                            ));
                            break;
                        }
                        _ => {}
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(invoke_handler())
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if matches!(
                event,
                tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }
            ) {
                let state = app_handle.state::<Arc<EngineState>>();
                state.kill_child();
            }
        });
}

fn tracing_log_to_stderr(line: &str) {
    eprintln!("{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ready_extracts_the_url() {
        assert_eq!(
            parse_ready(
                b"BEBOK_READY http://127.0.0.1:8787/?token=abc
"
            ),
            Some("http://127.0.0.1:8787/?token=abc".to_string())
        );
        assert_eq!(parse_ready(b"something else"), None);
    }

    #[test]
    fn only_bebok_scheme_is_a_deep_link() {
        assert!(is_bebok_link("bebok://join/https%3A%2F%2Fx%2Fj%2Fa%23b"));
        assert!(is_bebok_link("BEBOK://join/x"));
        assert!(!is_bebok_link("https://example.com"));
        assert!(!is_bebok_link("bebokx://join"));
        assert!(!is_bebok_link("no-scheme"));
    }

    #[test]
    fn viewer_label_is_per_session_and_label_safe() {
        assert_eq!(
            viewer_label("11111111-2222-3333-4444-555555555555"),
            "browser-viewer-11111111-2222-3333-4444-555555555555"
        );
        assert_eq!(viewer_label("a/b:c d"), "browser-viewer-a_b_c_d");
    }

    #[test]
    fn viewer_url_targets_the_bare_route_with_an_encoded_session() {
        assert_eq!(viewer_url("abc-123"), "browser-view?session=abc-123");
        assert_eq!(viewer_url("a b&c"), "browser-view?session=a%20b%26c");
    }

    #[test]
    fn viewer_position_is_right_of_the_main_window_in_logical_px() {
        assert_eq!(
            position_right_of(Some((100, 50)), Some((1280, 860)), 1.0),
            Some((1388.0, 50.0))
        );
        assert_eq!(
            position_right_of(Some((200, 100)), Some((2560, 1720)), 2.0),
            Some((1388.0, 50.0))
        );
        assert_eq!(position_right_of(None, Some((1, 1)), 1.0), None);
        assert_eq!(position_right_of(Some((0, 0)), None, 1.0), None);
        assert_eq!(
            position_right_of(Some((0, 0)), Some((100, 100)), 0.0),
            Some((108.0, 0.0))
        );
    }
}
