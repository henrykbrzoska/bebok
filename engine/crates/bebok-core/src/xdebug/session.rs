//! One live DBGp connection (one PHP request / CLI run under Xdebug).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::config::Mapper;
use super::dbgp::{self, Property};
use super::xml::Element;
use crate::event::{Event, EventBus};

/// Timeout for non-continuation commands (stack, variables, eval).
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    Starting,
    Running,
    Break,
    Stopping,
    Stopped,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub idekey: String,
    pub language: String,
    /// Entry script as the server sees it.
    pub file_uri: String,
    /// Entry script, project-relative (when it maps into the project).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Matched `xdebug.servers[].name`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    pub peer: String,
    pub state: SessionState,
    /// Current location (while paused): project-relative file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Current location as the server path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Why the last stop happened (`ok`, `exception`, `error`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Exception message when stopped on one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception: Option<String>,
    pub started_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    pub level: u32,
    #[serde(rename = "where")]
    pub function: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub remote_file: String,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextName {
    pub id: u32,
    pub name: String,
}

/// A breakpoint as Bebok stores it (project-relative file, 1-based line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Breakpoint {
    pub id: String,
    pub file: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

pub struct DebugSession {
    pub id: String,
    directory: String,
    bus: Option<EventBus>,
    pub mapper: Mapper,
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    tid: AtomicU32,
    pending: Mutex<HashMap<u32, oneshot::Sender<Element>>>,
    info: watch::Sender<SessionInfo>,
    /// Bebok breakpoint id -> (breakpoint as set, Xdebug breakpoint id).
    applied: Mutex<HashMap<String, (Breakpoint, String)>>,
    /// Breakpoint list to apply at the next pause (changed while running).
    desired: Mutex<Option<Vec<Breakpoint>>>,
    pub closed: CancellationToken,
}

impl DebugSession {
    pub(super) fn new(
        info: SessionInfo,
        directory: String,
        bus: Option<EventBus>,
        mapper: Mapper,
        writer: OwnedWriteHalf,
    ) -> Self {
        let id = info.id.clone();
        let (tx, _) = watch::channel(info);
        Self {
            id,
            directory,
            bus,
            mapper,
            writer: tokio::sync::Mutex::new(writer),
            tid: AtomicU32::new(1),
            pending: Mutex::new(HashMap::new()),
            info: tx,
            applied: Mutex::new(HashMap::new()),
            desired: Mutex::new(None),
            closed: CancellationToken::new(),
        }
    }

    pub fn info(&self) -> SessionInfo {
        self.info.borrow().clone()
    }

    pub fn state(&self) -> SessionState {
        self.info.borrow().state
    }

    fn update(&self, f: impl FnOnce(&mut SessionInfo)) {
        self.info.send_modify(f);
    }

    fn emit(&self, kind: &str, props: serde_json::Value) {
        if let Some(bus) = &self.bus {
            bus.publish(Event::new(kind, &self.directory, "").with_properties(props));
        }
    }

    // -- transport ----------------------------------------------------------

    /// Route an incoming packet (called by the reader loop).
    pub(super) fn on_packet(&self, el: Element) {
        match el.local() {
            "response" => {
                let tid = el
                    .attr("transaction_id")
                    .and_then(|t| t.parse::<u32>().ok());
                if let Some(tid) = tid
                    && let Some(tx) = self.pending.lock().unwrap().remove(&tid)
                {
                    let _ = tx.send(el);
                }
            }
            "stream" => {
                let text = dbgp::decode_text(&el);
                self.emit(
                    "xdebug.output",
                    json!({
                        "debugSessionId": self.id,
                        "stream": el.attr("type").unwrap_or("stdout"),
                        "text": text,
                    }),
                );
            }
            "notify" => {
                tracing::debug!("xdebug notify: {:?}", el.attr("name"));
            }
            other => tracing::debug!("xdebug: unexpected packet <{other}>"),
        }
    }

    /// Connection gone: fail waiters, mark stopped, announce.
    pub(super) fn on_closed(&self) {
        if self.closed.is_cancelled() {
            return;
        }
        self.closed.cancel();
        self.pending.lock().unwrap().clear();
        self.update(|i| {
            i.state = SessionState::Stopped;
        });
        self.emit("xdebug.session.ended", json!({ "debugSessionId": self.id }));
    }

    async fn send_raw(
        &self,
        cmd: &str,
        args: &str,
        data: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Element, String> {
        if self.closed.is_cancelled() {
            return Err("debug session has ended".into());
        }
        let tid = self.tid.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(tid, tx);
        let bytes = dbgp::encode_command(cmd, tid, args, data);
        {
            let mut w = self.writer.lock().await;
            if let Err(e) = w.write_all(&bytes).await {
                self.pending.lock().unwrap().remove(&tid);
                return Err(format!("write failed: {e}"));
            }
            let _ = w.flush().await;
        }
        let wait = async {
            tokio::select! {
                r = rx => r.map_err(|_| "debug session has ended".to_string()),
                _ = self.closed.cancelled() => Err("debug session has ended".to_string()),
            }
        };
        let res = match timeout {
            Some(t) => match tokio::time::timeout(t, wait).await {
                Ok(r) => r,
                Err(_) => {
                    self.pending.lock().unwrap().remove(&tid);
                    Err(format!("`{cmd}` timed out"))
                }
            },
            None => wait.await,
        }?;
        if let Some(err) = dbgp::error_of(&res) {
            return Err(err);
        }
        Ok(res)
    }

    async fn send(&self, cmd: &str, args: &str, data: Option<&str>) -> Result<Element, String> {
        self.send_raw(cmd, args, data, Some(COMMAND_TIMEOUT)).await
    }

    fn require_paused(&self) -> Result<(), String> {
        match self.state() {
            SessionState::Break | SessionState::Starting => Ok(()),
            SessionState::Running => Err("the script is running; wait for it to pause".into()),
            SessionState::Stopping | SessionState::Stopped => Err("debug session has ended".into()),
        }
    }

    // -- setup --------------------------------------------------------------

    /// Negotiate features, mirror stdout, push breakpoints, then start.
    pub(super) async fn initialize(
        self: &Arc<Self>,
        cfg: &super::config::XdebugConfig,
        breakpoints: &[Breakpoint],
    ) {
        for (name, value) in [
            ("max_children", cfg.max_children.to_string()),
            ("max_data", cfg.max_data.to_string()),
            ("max_depth", cfg.max_depth.to_string()),
            ("resolved_breakpoints", "1".to_string()),
        ] {
            let _ = self
                .send("feature_set", &format!("-n {name} -v {value}"), None)
                .await;
        }
        let _ = self.send("stdout", "-c 1", None).await;
        self.apply_breakpoints(breakpoints).await;
        let first = if cfg.break_at_first_line {
            "step_into"
        } else {
            "run"
        };
        let _ = self.resume(first);
    }

    // -- execution control --------------------------------------------------

    /// `run` / `step_into` / `step_over` / `step_out`: returns immediately;
    /// the stop arrives as an `xdebug.break` event (or the session ends).
    pub fn resume(self: &Arc<Self>, cmd: &str) -> Result<(), String> {
        if !matches!(cmd, "run" | "step_into" | "step_over" | "step_out") {
            return Err(format!("unknown command {cmd}"));
        }
        self.require_paused()?;
        self.update(|i| {
            i.state = SessionState::Running;
            i.file = None;
            i.remote_file = None;
            i.line = None;
            i.reason = None;
            i.exception = None;
        });
        self.emit(
            "xdebug.running",
            json!({ "debugSessionId": self.id, "command": cmd }),
        );
        let me = self.clone();
        let cmd = cmd.to_string();
        tokio::spawn(async move {
            match me.send_raw(&cmd, "", None, None).await {
                Ok(el) => me.on_status(&el).await,
                Err(e) => {
                    tracing::debug!("xdebug {cmd}: {e}");
                    me.on_closed();
                }
            }
        });
        Ok(())
    }

    async fn on_status(self: &Arc<Self>, el: &Element) {
        let status = el.attr("status").unwrap_or("");
        match status {
            "break" => {
                let msg = el.child("message");
                let mut remote = msg
                    .and_then(|m| m.attr("filename"))
                    .map(super::config::uri_to_path);
                let mut line = msg
                    .and_then(|m| m.attr("lineno"))
                    .and_then(|l| l.parse::<u32>().ok());
                let exception = msg.and_then(|m| m.attr("exception")).map(|e| {
                    let text = dbgp::decode_text(msg.unwrap());
                    if text.trim().is_empty() {
                        e.to_string()
                    } else {
                        format!("{e}: {}", text.trim())
                    }
                });
                if remote.is_none() || line.is_none() {
                    // Older engines: ask the stack for the top frame.
                    self.update(|i| i.state = SessionState::Break);
                    if let Ok(frames) = self.stack().await
                        && let Some(top) = frames.first()
                    {
                        remote = Some(top.remote_file.clone());
                        line = Some(top.line);
                    }
                }
                let file = remote.as_deref().and_then(|r| {
                    self.mapper
                        .to_local(r)
                        .and_then(|p| self.mapper.relative(&p))
                });
                let reason = el.attr("reason").map(str::to_string);
                self.update(|i| {
                    i.state = SessionState::Break;
                    i.file = file.clone();
                    i.remote_file = remote.clone();
                    i.line = line;
                    i.reason = reason.clone();
                    i.exception = exception.clone();
                });
                let pending = self.desired.lock().unwrap().take();
                if let Some(all) = pending {
                    self.apply_breakpoints(&all).await;
                }
                let frames = self.stack().await.unwrap_or_default();
                self.emit(
                    "xdebug.break",
                    json!({
                        "debugSessionId": self.id,
                        "file": file,
                        "remoteFile": remote,
                        "line": line,
                        "reason": reason,
                        "exception": exception,
                        "frames": frames,
                    }),
                );
            }
            "stopping" => {
                // Script finished; let Xdebug end the request.
                self.update(|i| i.state = SessionState::Stopping);
                let _ = self
                    .send_raw("stop", "", None, Some(Duration::from_secs(3)))
                    .await;
                self.shutdown().await;
            }
            _ => {
                self.shutdown().await;
            }
        }
    }

    /// End the session: `stop` the script (aborts it) and close the socket.
    pub async fn stop(self: &Arc<Self>) {
        if !self.closed.is_cancelled() {
            if self.state() == SessionState::Running {
                // Xdebug does not read commands while running; closing the
                // socket detaches and lets the request complete.
                self.shutdown().await;
                return;
            }
            let _ = self
                .send_raw("stop", "", None, Some(Duration::from_secs(3)))
                .await;
        }
        self.shutdown().await;
    }

    /// Let the script run to completion without the debugger.
    pub async fn detach(self: &Arc<Self>) {
        if !self.closed.is_cancelled() && self.state() != SessionState::Running {
            let _ = self
                .send_raw("detach", "", None, Some(Duration::from_secs(3)))
                .await;
        }
        self.shutdown().await;
    }

    async fn shutdown(&self) {
        {
            let mut w = self.writer.lock().await;
            let _ = w.shutdown().await;
        }
        self.on_closed();
    }

    /// Wait until the session is no longer running (paused or ended).
    pub async fn wait_paused(&self, timeout: Duration) -> SessionInfo {
        let mut rx = self.info.subscribe();
        let _ = tokio::time::timeout(timeout, async {
            loop {
                if rx.borrow_and_update().state != SessionState::Running {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        self.info()
    }

    // -- inspection ---------------------------------------------------------

    pub async fn stack(&self) -> Result<Vec<Frame>, String> {
        let el = self.send("stack_get", "", None).await?;
        Ok(el
            .children_named("stack")
            .map(|s| {
                let remote = super::config::uri_to_path(s.attr("filename").unwrap_or(""));
                let file = self
                    .mapper
                    .to_local(&remote)
                    .and_then(|p| self.mapper.relative(&p));
                Frame {
                    level: s.attr("level").and_then(|v| v.parse().ok()).unwrap_or(0),
                    function: s.attr("where").unwrap_or("").to_string(),
                    file,
                    remote_file: remote,
                    line: s.attr("lineno").and_then(|v| v.parse().ok()).unwrap_or(0),
                }
            })
            .collect())
    }

    pub async fn context_names(&self, depth: u32) -> Result<Vec<ContextName>, String> {
        self.require_paused()?;
        let el = self
            .send("context_names", &format!("-d {depth}"), None)
            .await?;
        Ok(el
            .children_named("context")
            .map(|c| ContextName {
                id: c.attr("id").and_then(|v| v.parse().ok()).unwrap_or(0),
                name: c.attr("name").unwrap_or("").to_string(),
            })
            .collect())
    }

    pub async fn context(&self, depth: u32, context: u32) -> Result<Vec<Property>, String> {
        self.require_paused()?;
        let el = self
            .send("context_get", &format!("-d {depth} -c {context}"), None)
            .await?;
        Ok(el
            .children_named("property")
            .map(dbgp::parse_property)
            .collect())
    }

    /// Expand one variable (`fullname` as returned by Xdebug).
    pub async fn property(
        &self,
        fullname: &str,
        depth: u32,
        context: u32,
        page: u32,
    ) -> Result<Property, String> {
        self.require_paused()?;
        let el = self
            .send(
                "property_get",
                &format!(
                    "-d {depth} -c {context} -p {page} -n {}",
                    dbgp::quote(fullname)
                ),
                None,
            )
            .await?;
        el.child("property")
            .map(dbgp::parse_property)
            .ok_or_else(|| format!("no such variable: {fullname}"))
    }

    /// Evaluate a PHP expression in the current frame.
    pub async fn eval(&self, expression: &str) -> Result<Option<Property>, String> {
        self.require_paused()?;
        let el = self.send("eval", "", Some(expression)).await?;
        Ok(el.child("property").map(dbgp::parse_property))
    }

    // -- breakpoints --------------------------------------------------------

    /// Bring the engine's breakpoints in line with `all`. While the script
    /// runs Xdebug does not read commands, so the list is applied at the next
    /// pause instead.
    pub async fn sync_breakpoints(&self, all: Vec<Breakpoint>) {
        if self.closed.is_cancelled() {
            return;
        }
        if self.state() == SessionState::Running {
            *self.desired.lock().unwrap() = Some(all);
            return;
        }
        self.apply_breakpoints(&all).await;
    }

    async fn apply_breakpoints(&self, all: &[Breakpoint]) {
        let current: Vec<(String, Breakpoint)> = self
            .applied
            .lock()
            .unwrap()
            .iter()
            .map(|(id, (bp, _))| (id.clone(), bp.clone()))
            .collect();
        for (id, bp) in current {
            if !all.iter().any(|b| b.enabled && *b == bp) {
                self.remove_breakpoint(&id).await;
            }
        }
        for bp in all.iter().filter(|b| b.enabled) {
            let known = self.applied.lock().unwrap().contains_key(&bp.id);
            if !known && let Err(e) = self.set_breakpoint(bp).await {
                tracing::warn!("xdebug: breakpoint {}:{} not set: {e}", bp.file, bp.line);
            }
        }
    }

    async fn set_breakpoint(&self, bp: &Breakpoint) -> Result<(), String> {
        let uri = self.mapper.relative_to_uri(&bp.file);
        let cond = bp
            .condition
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let kind = if cond.is_some() {
            "conditional"
        } else {
            "line"
        };
        let el = self
            .send(
                "breakpoint_set",
                &format!("-t {kind} -f {} -n {}", dbgp::quote(&uri), bp.line),
                cond,
            )
            .await?;
        if let Some(id) = el.attr("id") {
            self.applied
                .lock()
                .unwrap()
                .insert(bp.id.clone(), (bp.clone(), id.to_string()));
        }
        Ok(())
    }

    async fn remove_breakpoint(&self, local_id: &str) {
        let xid = self
            .applied
            .lock()
            .unwrap()
            .remove(local_id)
            .map(|(_, x)| x);
        if let Some(xid) = xid
            && !self.closed.is_cancelled()
        {
            let _ = self
                .send("breakpoint_remove", &format!("-d {xid}"), None)
                .await;
        }
    }
}
