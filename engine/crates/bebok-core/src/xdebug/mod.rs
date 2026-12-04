//! Xdebug (DBGp) debugger: the engine plays the IDE.
//!
//! [`XdebugManager::global`] keeps per-project state: the TCP listener
//! (PhpStorm's "Start Listening for PHP Debug Connections"), live debug
//! sessions, the breakpoint list (persisted in
//! `<project>/.bebok/xdebug-breakpoints.json`) and SSH reverse tunnels for
//! remote servers. The REST routes (`/xdebug/*`), the Debug panel and the
//! agent tools (`xdebug_*`) all drive this one object.
//!
//! Events (`directory` = project, `sessionID` empty; the debug session id is
//! `properties.debugSessionId`):
//! - `xdebug.listening` `{ listening, port, bind, error? }`
//! - `xdebug.session.started` `{ debugSessionId, session }`
//! - `xdebug.running` `{ debugSessionId, command }`
//! - `xdebug.break` `{ debugSessionId, file, remoteFile, line, reason, exception, frames }`
//! - `xdebug.output` `{ debugSessionId, stream, text }`
//! - `xdebug.session.ended` `{ debugSessionId }`
//! - `xdebug.breakpoints.changed` `{ breakpoints }`
//! - `xdebug.tunnel` `{ server, target, remote_port, state, error? }`

pub mod config;
pub mod dbgp;
pub mod run;
pub mod session;
pub mod tunnel;
pub mod xml;

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

pub use config::{Mapper, PathMapping, SshTunnel, XdebugConfig, XdebugServer};
pub use dbgp::Property;
pub use session::{Breakpoint, ContextName, DebugSession, Frame, SessionInfo, SessionState};

use crate::event::{Event, EventBus};

const BREAKPOINTS_FILE: &str = "xdebug-breakpoints.json";
/// Ended sessions kept for the panel (most recent first).
const MAX_SESSIONS: usize = 20;

struct Listener {
    port: u16,
    bind: String,
    cancel: CancellationToken,
}

struct Project {
    root: PathBuf,
    directory: String,
    config: XdebugConfig,
    listener: Option<Listener>,
    tunnels: Vec<tunnel::Tunnel>,
    sessions: Vec<Arc<DebugSession>>,
    breakpoints: Vec<Breakpoint>,
    /// Last request / command started by [`XdebugManager::run`].
    last_run: Option<Value>,
}

impl Project {
    fn load(root: &Path) -> Self {
        let directory = crate::util::normalize_path(root);
        Self {
            root: PathBuf::from(&directory),
            breakpoints: load_breakpoints(Path::new(&directory)),
            directory,
            config: XdebugConfig::default(),
            listener: None,
            tunnels: Vec::new(),
            sessions: Vec::new(),
            last_run: None,
        }
    }
}

fn breakpoints_path(root: &Path) -> PathBuf {
    root.join(".bebok").join(BREAKPOINTS_FILE)
}

fn load_breakpoints(root: &Path) -> Vec<Breakpoint> {
    std::fs::read_to_string(breakpoints_path(root))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_breakpoints(root: &Path, bps: &[Breakpoint]) {
    let path = breakpoints_path(root);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_string_pretty(bps) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&path, text) {
                tracing::warn!("xdebug: cannot save breakpoints: {e}");
            }
        }
        Err(e) => tracing::warn!("xdebug: cannot serialise breakpoints: {e}"),
    }
}

/// Clean a project-relative file path; rejects absolute paths and `..`.
pub fn clean_relative(file: &str) -> Result<String, String> {
    let s = file.trim().replace('\\', "/");
    let s = s.trim_start_matches("./");
    if s.is_empty() {
        return Err("file is required".into());
    }
    let p = Path::new(s);
    if p.is_absolute() || s.starts_with('/') || s.contains(':') {
        return Err("file must be relative to the project root".into());
    }
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(x) => parts.push(x.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return Err("file must stay inside the project".into()),
        }
    }
    Ok(parts.join("/"))
}

pub struct XdebugManager {
    bus: OnceLock<EventBus>,
    projects: Mutex<HashMap<String, Project>>,
}

impl XdebugManager {
    pub fn global() -> &'static XdebugManager {
        static GLOBAL: OnceLock<XdebugManager> = OnceLock::new();
        GLOBAL.get_or_init(|| XdebugManager {
            bus: OnceLock::new(),
            projects: Mutex::new(HashMap::new()),
        })
    }

    /// Hook up the event bus (first caller wins; the engine has one bus).
    pub fn set_bus(&self, bus: EventBus) {
        let _ = self.bus.set(bus);
    }

    fn bus(&self) -> Option<EventBus> {
        self.bus.get().cloned()
    }

    fn emit(&self, directory: &str, kind: &str, props: Value) {
        if let Some(bus) = self.bus.get() {
            bus.publish(Event::new(kind, directory, "").with_properties(props));
        }
    }

    fn key(root: &Path) -> String {
        crate::util::normalize_path(root)
    }

    fn with_project<T>(&self, root: &Path, f: impl FnOnce(&mut Project) -> T) -> T {
        let key = Self::key(root);
        let mut map = self.projects.lock().unwrap();
        let project = map.entry(key).or_insert_with(|| Project::load(root));
        f(project)
    }

    pub fn config(&self, root: &Path) -> XdebugConfig {
        self.with_project(root, |p| p.config.clone())
    }

    /// Apply the project's resolved `xdebug` section (instance create /
    /// reload). A disabled config stops the listener; a changed port, bind
    /// address or tunnel list restarts it.
    pub fn configure(&self, root: &Path, cfg: XdebugConfig) {
        let (restart, stop) = self.with_project(root, |p| {
            let changed = p.config.port != cfg.port
                || p.config.bind != cfg.bind
                || tunnels_of(&p.config) != tunnels_of(&cfg);
            p.config = cfg.clone();
            let listening = p.listener.is_some();
            (
                listening && cfg.enabled && changed,
                listening && !cfg.enabled,
            )
        });
        if !(restart || stop) {
            return;
        }
        self.unlisten(root);
        if restart && let Ok(handle) = tokio::runtime::Handle::try_current() {
            let root = root.to_path_buf();
            handle.spawn(async move {
                if let Err(e) = XdebugManager::global().listen(&root).await {
                    tracing::warn!("xdebug: restart listening failed: {e}");
                }
            });
        }
    }

    // -- listening ----------------------------------------------------------

    pub fn is_listening(&self, root: &Path) -> bool {
        self.with_project(root, |p| p.listener.is_some())
    }

    /// Start accepting DBGp connections (and open configured SSH tunnels).
    pub async fn listen(&self, root: &Path) -> Result<Value, String> {
        let (cfg, directory, already) = self.with_project(root, |p| {
            (p.config.clone(), p.directory.clone(), p.listener.is_some())
        });
        if !cfg.enabled {
            return Err(
                "Xdebug is disabled for this project (Settings → Xdebug, `xdebug.enabled`)".into(),
            );
        }
        if already {
            return Ok(self.status(root));
        }
        let addr = format!("{}:{}", cfg.bind.trim(), cfg.port);
        let listener = match TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(e) => {
                let msg = format!("cannot listen on {addr}: {e}");
                self.emit(
                    &directory,
                    "xdebug.listening",
                    json!({ "listening": false, "port": cfg.port, "bind": cfg.bind, "error": msg }),
                );
                return Err(msg);
            }
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
        let cancel = CancellationToken::new();
        let tunnels: Vec<tunnel::Tunnel> = cfg
            .servers
            .iter()
            .filter_map(|s| {
                s.tunnel
                    .as_ref()
                    .filter(|t| t.enabled)
                    .map(|t| tunnel::spawn(&s.name, t, port, self.bus(), directory.clone()))
            })
            .collect();
        self.with_project(root, |p| {
            p.listener = Some(Listener {
                port,
                bind: cfg.bind.clone(),
                cancel: cancel.clone(),
            });
            p.tunnels = tunnels;
        });
        let root_buf = PathBuf::from(&directory);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, peer)) => {
                            let root = root_buf.clone();
                            tokio::spawn(async move {
                                XdebugManager::global().accept(&root, stream, peer.to_string()).await;
                            });
                        }
                        Err(e) => {
                            tracing::warn!("xdebug accept failed: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            }
        });
        tracing::info!("xdebug: listening on {}:{port} for {directory}", cfg.bind);
        self.emit(
            &directory,
            "xdebug.listening",
            json!({ "listening": true, "port": port, "bind": cfg.bind }),
        );
        Ok(self.status(root))
    }

    /// Stop accepting new connections and close tunnels (live sessions continue).
    pub fn unlisten(&self, root: &Path) {
        let (directory, stopped) = self.with_project(root, |p| {
            let l = p.listener.take();
            if let Some(l) = &l {
                l.cancel.cancel();
            }
            for t in p.tunnels.drain(..) {
                t.close();
            }
            (p.directory.clone(), l.map(|l| (l.port, l.bind)))
        });
        if let Some((port, bind)) = stopped {
            self.emit(
                &directory,
                "xdebug.listening",
                json!({ "listening": false, "port": port, "bind": bind }),
            );
        }
    }

    async fn accept(&self, root: &Path, stream: TcpStream, peer: String) {
        let _ = stream.set_nodelay(true);
        let (read, write) = stream.into_split();
        let mut reader = BufReader::new(read);
        let init =
            match tokio::time::timeout(Duration::from_secs(10), dbgp::read_packet(&mut reader))
                .await
            {
                Ok(Ok(Some(el))) if el.local() == "init" => el,
                other => {
                    tracing::warn!(
                        "xdebug: connection from {peer} sent no init packet ({other:?})"
                    );
                    return;
                }
            };
        let (cfg, directory, root, breakpoints) = self.with_project(root, |p| {
            (
                p.config.clone(),
                p.directory.clone(),
                p.root.clone(),
                p.breakpoints.clone(),
            )
        });
        let idekey = init.attr("idekey").unwrap_or("").to_string();
        if !cfg.idekey.trim().is_empty() && cfg.idekey.trim() != idekey {
            tracing::info!("xdebug: ignoring session with idekey {idekey:?} from {peer}");
            return; // dropping the socket detaches Xdebug
        }
        let file_uri = init.attr("fileuri").unwrap_or("").to_string();
        let server = config::select_server(&root, &cfg.servers, &file_uri)
            .or_else(|| config::fallback_server(&cfg.servers, &peer));
        let mapper = match server {
            Some(s) => Mapper::new(&root, &s.mappings),
            None => Mapper::identity(&root),
        };
        let info = SessionInfo {
            id: uuid::Uuid::new_v4().to_string(),
            idekey,
            language: init.attr("language").unwrap_or("PHP").to_string(),
            entry: mapper.uri_to_relative(&file_uri),
            file_uri,
            server: server.map(|s| s.name.clone()),
            peer,
            state: SessionState::Starting,
            file: None,
            remote_file: None,
            line: None,
            reason: None,
            exception: None,
            started_at: chrono::Utc::now().timestamp_millis(),
        };
        let session = Arc::new(DebugSession::new(
            info.clone(),
            directory.clone(),
            self.bus(),
            mapper,
            write,
        ));
        self.with_project(&root, |p| {
            p.sessions.insert(0, session.clone());
            p.sessions.truncate(MAX_SESSIONS);
        });
        tracing::info!(
            "xdebug: session {} for {} ({:?})",
            info.id,
            info.file_uri,
            info.server
        );
        self.emit(
            &directory,
            "xdebug.session.started",
            json!({ "debugSessionId": info.id, "session": info }),
        );
        // Reader loop.
        let reader_session = session.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = reader_session.closed.cancelled() => break,
                    packet = dbgp::read_packet(&mut reader) => match packet {
                        Ok(Some(el)) => reader_session.on_packet(el),
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!("xdebug: read error: {e}");
                            break;
                        }
                    }
                }
            }
            reader_session.on_closed();
        });
        session.initialize(&cfg, &breakpoints).await;
    }

    // -- sessions -----------------------------------------------------------

    pub fn sessions(&self, root: &Path) -> Vec<Arc<DebugSession>> {
        self.with_project(root, |p| p.sessions.clone())
    }

    /// A session by id, or (no id) the most relevant live one: paused first,
    /// then any live session.
    pub fn session(&self, root: &Path, id: Option<&str>) -> Result<Arc<DebugSession>, String> {
        let sessions = self.sessions(root);
        match id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => sessions
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| format!("no debug session {id}")),
            None => sessions
                .iter()
                .find(|s| s.state() == SessionState::Break)
                .or_else(|| sessions.iter().find(|s| !s.closed.is_cancelled()))
                .cloned()
                .ok_or_else(|| "no active debug session".to_string()),
        }
    }

    /// Drop ended sessions from the list.
    pub fn clear_ended(&self, root: &Path) {
        self.with_project(root, |p| p.sessions.retain(|s| !s.closed.is_cancelled()));
    }

    pub fn status(&self, root: &Path) -> Value {
        self.with_project(root, |p| {
            json!({
                "enabled": p.config.enabled,
                "listening": p.listener.is_some(),
                "port": p.listener.as_ref().map(|l| l.port).unwrap_or(p.config.port),
                "bind": p.listener.as_ref().map(|l| l.bind.clone()).unwrap_or_else(|| p.config.bind.clone()),
                "breakAtFirstLine": p.config.break_at_first_line,
                "servers": p.config.servers.iter().map(|s| json!({
                    "name": s.name,
                    "host": s.host,
                    "mappings": s.mappings,
                    "tunnel": s.tunnel.as_ref().map(|t| t.target.clone()),
                    "auto": s.name == config::DDEV_SERVER,
                    "trigger": !s.trigger_value.trim().is_empty(),
                })).collect::<Vec<_>>(),
                "lastRun": p.last_run,
                "tunnels": p.tunnels.iter().map(|t| t.snapshot()).collect::<Vec<_>>(),
                "sessions": p.sessions.iter().map(|s| s.info()).collect::<Vec<_>>(),
                "breakpoints": p.breakpoints,
            })
        })
    }

    // -- breakpoints --------------------------------------------------------

    pub fn breakpoints(&self, root: &Path) -> Vec<Breakpoint> {
        self.with_project(root, |p| p.breakpoints.clone())
    }

    /// Mutate the list, persist it, announce it and push it to live sessions.
    fn change_breakpoints<T>(&self, root: &Path, f: impl FnOnce(&mut Vec<Breakpoint>) -> T) -> T {
        let (out, all, directory, root_buf, sessions) = self.with_project(root, |p| {
            let out = f(&mut p.breakpoints);
            p.breakpoints
                .sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
            (
                out,
                p.breakpoints.clone(),
                p.directory.clone(),
                p.root.clone(),
                p.sessions.clone(),
            )
        });
        save_breakpoints(&root_buf, &all);
        self.emit(
            &directory,
            "xdebug.breakpoints.changed",
            json!({ "breakpoints": all }),
        );
        for s in sessions.into_iter().filter(|s| !s.closed.is_cancelled()) {
            let all = all.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move { s.sync_breakpoints(all).await });
            }
        }
        out
    }

    /// Add (or update the condition of) a breakpoint at `file:line`.
    pub fn add_breakpoint(
        &self,
        root: &Path,
        file: &str,
        line: u32,
        condition: Option<String>,
    ) -> Result<Breakpoint, String> {
        let file = clean_relative(file)?;
        if line == 0 {
            return Err("line must be >= 1".into());
        }
        let line = executable_line(root, &file, line);
        let condition = condition
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        Ok(self.change_breakpoints(root, |bps| {
            if let Some(bp) = bps.iter_mut().find(|b| b.file == file && b.line == line) {
                bp.condition = condition;
                bp.enabled = true;
                return bp.clone();
            }
            let bp = Breakpoint {
                id: uuid::Uuid::new_v4().to_string(),
                file,
                line,
                condition,
                enabled: true,
            };
            bps.push(bp.clone());
            bp
        }))
    }

    /// Gutter click: remove the breakpoint at `file:line`, or add one.
    /// Returns the new breakpoint, or `None` when one was removed.
    pub fn toggle_breakpoint(
        &self,
        root: &Path,
        file: &str,
        line: u32,
    ) -> Result<Option<Breakpoint>, String> {
        let file = clean_relative(file)?;
        let line = executable_line(root, &file, line.max(1));
        let exists = self
            .breakpoints(root)
            .iter()
            .any(|b| b.file == file && b.line == line);
        if exists {
            self.change_breakpoints(root, |bps| {
                bps.retain(|b| !(b.file == file && b.line == line))
            });
            Ok(None)
        } else {
            self.add_breakpoint(root, &file, line, None).map(Some)
        }
    }

    pub fn update_breakpoint(
        &self,
        root: &Path,
        id: &str,
        enabled: Option<bool>,
        condition: Option<String>,
    ) -> Result<Breakpoint, String> {
        self.change_breakpoints(root, |bps| {
            let bp = bps
                .iter_mut()
                .find(|b| b.id == id)
                .ok_or_else(|| format!("no breakpoint {id}"))?;
            if let Some(e) = enabled {
                bp.enabled = e;
            }
            if let Some(c) = condition {
                let c = c.trim().to_string();
                bp.condition = (!c.is_empty()).then_some(c);
            }
            Ok(bp.clone())
        })
    }

    pub fn remove_breakpoint(&self, root: &Path, id: &str) -> bool {
        self.change_breakpoints(root, |bps| {
            let before = bps.len();
            bps.retain(|b| b.id != id);
            bps.len() != before
        })
    }

    /// Remove breakpoints by file:line (agent convenience). The line is
    /// snapped the same way [`Self::add_breakpoint`] snaps it.
    pub fn remove_breakpoint_at(&self, root: &Path, file: &str, line: u32) -> Result<bool, String> {
        let file = clean_relative(file)?;
        let snapped = executable_line(root, &file, line.max(1));
        Ok(self.change_breakpoints(root, |bps| {
            let before = bps.len();
            bps.retain(|b| !(b.file == file && (b.line == line || b.line == snapped)));
            bps.len() != before
        }))
    }

    pub fn clear_breakpoints(&self, root: &Path) {
        self.change_breakpoints(root, |bps| bps.clear());
    }
}

/// True for a PHP source line Xdebug can never stop on: blank, braces only,
/// comments, `<?php` / `?>`, `else` / `try` / `finally` openers and
/// declaration heads (`class`, `function`, `namespace`, `use`).
pub fn is_non_executable_php_line(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    if t.chars()
        .all(|c| matches!(c, '{' | '}' | '(' | ')' | ']' | ';' | ','))
    {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if ["//", "#", "/*", "*", "*/", "<?php", "?>"]
        .iter()
        .any(|p| lower.starts_with(p))
        && !lower.starts_with("#[")
    {
        return true;
    }
    let head = lower.trim_start_matches('}').trim_start();
    if matches!(
        head,
        "else" | "else {" | "try {" | "try" | "finally {" | "do {"
    ) {
        return true;
    }
    let words: Vec<&str> = head.split_whitespace().take(4).collect();
    let decl = words
        .iter()
        .position(|w| {
            !matches!(
                *w,
                "abstract" | "final" | "public" | "protected" | "private" | "static" | "readonly"
            )
        })
        .and_then(|i| words.get(i).copied());
    matches!(
        decl,
        Some(
            "class"
                | "interface"
                | "trait"
                | "enum"
                | "namespace"
                | "use"
                | "declare(strict_types=1);"
        )
    ) || (decl == Some("function") && !head.contains("=>") && !head.contains(" use ("))
}

/// `line`, or the next line (within 30) Xdebug can stop on when `line` is
/// not executable (PhpStorm refuses such lines; Xdebug silently skips them).
/// PHP files only; an unreadable file keeps the line as is.
pub fn executable_line(root: &Path, file: &str, line: u32) -> u32 {
    let is_php = Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            let e = e.to_ascii_lowercase();
            e.starts_with("php")
                || matches!(e.as_str(), "phtml" | "inc" | "module" | "install" | "theme")
        });
    if !is_php || line == 0 {
        return line;
    }
    let Ok(text) = std::fs::read_to_string(root.join(file)) else {
        return line;
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut in_comment = false;
    // Track block comments from the top so lines inside `/* ... */` count as comments.
    let mut comment_at = vec![false; lines.len()];
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if in_comment {
            comment_at[i] = true;
            if t.contains("*/") {
                in_comment = false;
            }
        } else if t.starts_with("/*") && !t.contains("*/") {
            comment_at[i] = true;
            in_comment = true;
        }
    }
    let start = line as usize - 1;
    if start >= lines.len() {
        return line;
    }
    for i in start..lines.len().min(start + 30) {
        if !comment_at[i] && !is_non_executable_php_line(lines[i]) {
            return i as u32 + 1;
        }
    }
    line
}

fn tunnels_of(cfg: &XdebugConfig) -> Vec<(String, SshTunnel)> {
    cfg.servers
        .iter()
        .filter_map(|s| {
            s.tunnel
                .clone()
                .filter(|t| t.enabled)
                .map(|t| (s.name.clone(), t))
        })
        .collect()
}

#[cfg(test)]
mod tests;
