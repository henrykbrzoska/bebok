//! `xdebug_*` agent tools over [`crate::xdebug::XdebugManager`]: the agent
//! debugs alongside the user (same listener, sessions and breakpoints as the
//! Debug panel). Registered while Xdebug is enabled for the project (on by
//! default for PHP projects, see `XdebugConfig::resolve`).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bebok_tools::{Tool, ToolCtx, ToolOutput};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::xdebug::run::RunSpec;
use crate::xdebug::{DebugSession, SessionInfo, SessionState, XdebugManager, dbgp};

fn out(tool: &str, text: impl Into<String>) -> ToolOutput {
    ToolOutput::new(text, tool)
}

fn parse<T: for<'de> Deserialize<'de>>(tool: &str, args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("{tool}: invalid arguments: {e}"))
}

/// `file:line` with ±3 lines of source (when the file maps into the project).
fn location(root: &Path, info: &SessionInfo) -> String {
    let line = info.line.unwrap_or(0);
    let Some(file) = info.file.as_deref() else {
        return match (&info.remote_file, info.line) {
            (Some(r), Some(l)) => format!("{r}:{l} (server path, not mapped into the project)"),
            _ => "unknown location".to_string(),
        };
    };
    let mut s = format!("{file}:{line}");
    if let Some(ex) = &info.exception {
        s.push_str(&format!("\nException: {ex}"));
    }
    if let Ok(text) = std::fs::read_to_string(root.join(file)) {
        let lines: Vec<&str> = text.lines().collect();
        let from = line.saturating_sub(4) as usize;
        let to = ((line + 3) as usize).min(lines.len());
        s.push('\n');
        for (i, l) in lines.iter().enumerate().take(to).skip(from) {
            let n = i + 1;
            let mark = if n as u32 == line { "→" } else { " " };
            s.push_str(&format!("{mark}{n:>5} | {l}\n"));
        }
    }
    s
}

fn describe(root: &Path, info: &SessionInfo) -> String {
    let mut s = format!(
        "session {} [{}]",
        info.id,
        serde_json::to_value(info.state)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    );
    if let Some(server) = &info.server {
        s.push_str(&format!(" server={server}"));
    }
    s.push_str(&format!(
        " entry={}",
        info.entry.as_deref().unwrap_or(&info.file_uri)
    ));
    if info.state == SessionState::Break {
        s.push_str("\nPaused at ");
        s.push_str(&location(root, info));
    }
    s
}

fn session_for(root: &Path, id: Option<&str>) -> Result<Arc<DebugSession>, String> {
    XdebugManager::global().session(root, id)
}

// ---------------------------------------------------------------------------
// xdebug_status
// ---------------------------------------------------------------------------

pub struct XdebugStatusTool;

#[async_trait]
impl Tool for XdebugStatusTool {
    fn name(&self) -> &str {
        "xdebug_status"
    }

    fn description(&self) -> &str {
        "PHP Xdebug debugger status: whether Bebok listens for debug connections, \
         live debug sessions (with the paused location and source around it), \
         breakpoints and SSH tunnels."
    }

    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "required": [] })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, _args: Value) -> ToolOutput {
        let m = XdebugManager::global();
        let status = m.status(&ctx.root);
        let mut s = format!(
            "Listening: {} ({}:{})\n",
            if status["listening"] == true {
                "yes"
            } else {
                "no"
            },
            status["bind"].as_str().unwrap_or(""),
            status["port"]
        );
        let sessions = m.sessions(&ctx.root);
        if sessions.is_empty() {
            s.push_str("Sessions: none\n");
        } else {
            s.push_str("Sessions:\n");
            for sess in sessions {
                s.push_str(&format!("- {}\n", describe(&ctx.root, &sess.info())));
            }
        }
        let bps = m.breakpoints(&ctx.root);
        if bps.is_empty() {
            s.push_str("Breakpoints: none\n");
        } else {
            s.push_str("Breakpoints:\n");
            for b in bps {
                s.push_str(&format!(
                    "- {}:{}{}{}\n",
                    b.file,
                    b.line,
                    b.condition
                        .as_deref()
                        .map(|c| format!(" if {c}"))
                        .unwrap_or_default(),
                    if b.enabled { "" } else { " (disabled)" }
                ));
            }
        }
        if !status["lastRun"].is_null() {
            let r = &status["lastRun"];
            s.push_str(&format!(
                "Last run: {} {} [{}]{}\n",
                r["kind"].as_str().unwrap_or(""),
                r["target"].as_str().unwrap_or(""),
                r["state"].as_str().unwrap_or(""),
                r.get("status")
                    .or(r.get("exitCode"))
                    .map(|v| format!(" -> {v}"))
                    .unwrap_or_default()
            ));
        }
        if let Some(t) = status["tunnels"].as_array().filter(|t| !t.is_empty()) {
            s.push_str(&format!("Tunnels: {}\n", Value::Array(t.clone())));
        }
        out("xdebug_status", s)
    }
}

// ---------------------------------------------------------------------------
// xdebug_breakpoint
// ---------------------------------------------------------------------------

pub struct XdebugBreakpointTool;

#[derive(Deserialize)]
struct BreakpointArgs {
    action: String,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    condition: Option<String>,
}

#[async_trait]
impl Tool for XdebugBreakpointTool {
    fn name(&self) -> &str {
        "xdebug_breakpoint"
    }

    fn description(&self) -> &str {
        "Manage PHP Xdebug line breakpoints (shared with the user's editor): \
         `set` (file, line, optional PHP `condition`), `remove` (file, line), \
         `list`, `clear`. `file` is relative to the project root; live debug \
         sessions pick changes up immediately (or at their next pause)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["set", "remove", "list", "clear"] },
                "file": { "type": "string", "description": "Project-relative PHP file." },
                "line": { "type": "integer", "description": "1-based line number." },
                "condition": { "type": "string", "description": "Optional PHP expression; break only when true." }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        const T: &str = "xdebug_breakpoint";
        let a: BreakpointArgs = match parse(T, args) {
            Ok(a) => a,
            Err(e) => return out(T, e),
        };
        let m = XdebugManager::global();
        let need = || -> Result<(String, u32), String> {
            match (a.file.as_deref(), a.line) {
                (Some(f), Some(l)) => Ok((f.to_string(), l)),
                _ => Err(format!("{T}: `file` and `line` are required")),
            }
        };
        let res: Result<String, String> = match a.action.as_str() {
            "set" => match need().and_then(|(f, l)| {
                if !ctx.root.join(crate::xdebug::clean_relative(&f)?).is_file() {
                    return Err(format!("{T}: no such file {f}"));
                }
                m.add_breakpoint(&ctx.root, &f, l, a.condition.clone())
                    .map(|b| (b, l))
            }) {
                Err(e) => Err(e),
                Ok((b, asked)) => {
                    let mut msg = format!("Breakpoint set at {}:{}", b.file, b.line);
                    if b.line != asked {
                        msg.push_str(&format!(
                            " (line {asked} is not executable - blank, brace, comment or a \
                             declaration - so it moved to the next statement)"
                        ));
                    }
                    if !m.is_listening(&ctx.root) {
                        match m.listen(&ctx.root).await {
                            Ok(st) => msg.push_str(&format!(
                                "\nListening for Xdebug on {}:{}.",
                                st["bind"].as_str().unwrap_or(""),
                                st["port"]
                            )),
                            Err(e) => msg.push_str(&format!("\nNot listening: {e}")),
                        }
                    }
                    msg.push_str(
                        "\nTrigger the code with xdebug_run (url or command); do not use \
                         fetch/bash for it - they block while the script is paused.",
                    );
                    Ok(msg)
                }
            },
            "remove" => need().and_then(|(f, l)| {
                m.remove_breakpoint_at(&ctx.root, &f, l).map(|removed| {
                    if removed {
                        format!("Breakpoint removed from {f}:{l}")
                    } else {
                        format!("No breakpoint at {f}:{l}")
                    }
                })
            }),
            "clear" => {
                m.clear_breakpoints(&ctx.root);
                Ok("All breakpoints removed".into())
            }
            "list" => {
                Ok(serde_json::to_string_pretty(&m.breakpoints(&ctx.root)).unwrap_or_default())
            }
            other => Err(format!("{T}: unknown action {other}")),
        };
        out(T, res.unwrap_or_else(|e| e))
    }
}

// ---------------------------------------------------------------------------
// xdebug_control
// ---------------------------------------------------------------------------

pub struct XdebugControlTool;

#[derive(Deserialize)]
struct ControlArgs {
    action: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[async_trait]
impl Tool for XdebugControlTool {
    fn name(&self) -> &str {
        "xdebug_control"
    }

    fn description(&self) -> &str {
        "Control the PHP Xdebug debugger. `listen` / `stop_listening` toggle the \
         DBGp listener. `wait` blocks until a debug session is paused (e.g. the \
         user triggered a request from the browser; to start one yourself use \
         xdebug_run). `run`, \
         `step_over`, `step_into`, `step_out` resume and wait for the next \
         pause, returning the new location. `stop` aborts the script, `detach` \
         lets it finish without the debugger."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["listen", "stop_listening", "wait", "run", "step_over",
                             "step_into", "step_out", "stop", "detach"]
                },
                "session_id": { "type": "string", "description": "Debug session id (default: the paused / latest one)." },
                "timeout_secs": { "type": "integer", "description": "How long to wait for a pause (default 30, max 300)." }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        const T: &str = "xdebug_control";
        let a: ControlArgs = match parse(T, args) {
            Ok(a) => a,
            Err(e) => return out(T, e),
        };
        let m = XdebugManager::global();
        let timeout = Duration::from_secs(a.timeout_secs.unwrap_or(30).clamp(1, 300));
        let id = a.session_id.as_deref();
        let text = match a.action.as_str() {
            "listen" => match m.listen(&ctx.root).await {
                Ok(s) => format!(
                    "Listening for Xdebug on {}:{}",
                    s["bind"].as_str().unwrap_or(""),
                    s["port"]
                ),
                Err(e) => e,
            },
            "stop_listening" => {
                m.unlisten(&ctx.root);
                "Stopped listening".into()
            }
            "wait" => {
                if !m.is_listening(&ctx.root) {
                    return out(
                        T,
                        "Not listening; call xdebug_control with action `listen` first",
                    );
                }
                let wait = async {
                    loop {
                        if let Ok(s) = m.session(&ctx.root, id)
                            && s.state() == SessionState::Break
                        {
                            return s;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                };
                tokio::select! {
                    _ = ctx.abort.cancelled() => "aborted".into(),
                    r = tokio::time::timeout(timeout, wait) => match r {
                        Ok(s) => describe(&ctx.root, &s.info()),
                        Err(_) => format!("No paused debug session within {}s", timeout.as_secs()),
                    }
                }
            }
            cmd @ ("run" | "step_over" | "step_into" | "step_out") => {
                match session_for(&ctx.root, id) {
                    Err(e) => e,
                    Ok(s) => match s.resume(cmd) {
                        Err(e) => e,
                        Ok(()) => {
                            // Give the resume a moment to register as running.
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            let info = tokio::select! {
                                _ = ctx.abort.cancelled() => return out(T, "aborted"),
                                i = s.wait_paused(timeout) => i,
                            };
                            match info.state {
                                SessionState::Running => format!(
                                    "Still running after {}s (no breakpoint hit yet); use `wait`",
                                    timeout.as_secs()
                                ),
                                SessionState::Break => describe(&ctx.root, &info),
                                _ => format!("Session {} ended (script finished)", info.id),
                            }
                        }
                    },
                }
            }
            "stop" | "detach" => match session_for(&ctx.root, id) {
                Err(e) => e,
                Ok(s) => {
                    if a.action == "stop" {
                        s.stop().await;
                    } else {
                        s.detach().await;
                    }
                    format!("Session {} ended", s.id)
                }
            },
            other => format!("{T}: unknown action {other}"),
        };
        out(T, text)
    }
}

// ---------------------------------------------------------------------------
// xdebug_inspect
// ---------------------------------------------------------------------------

pub struct XdebugInspectTool;

#[derive(Deserialize)]
struct InspectArgs {
    what: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    frame: Option<u32>,
    #[serde(default)]
    context: Option<u32>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    page: Option<u32>,
}

#[async_trait]
impl Tool for XdebugInspectTool {
    fn name(&self) -> &str {
        "xdebug_inspect"
    }

    fn description(&self) -> &str {
        "Inspect a paused PHP debug session: `stack` (call frames), `variables` \
         (of `frame`, default 0; `context` 0 = locals, 1 = superglobals, \
         2 = constants), `property` (expand one variable by its `name`/fullname, \
         e.g. `$order->items[0]`, with `page` for long arrays), `contexts`."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "what": { "type": "string", "enum": ["stack", "variables", "property", "contexts"] },
                "session_id": { "type": "string" },
                "frame": { "type": "integer", "description": "Stack depth (0 = current frame)." },
                "context": { "type": "integer", "description": "0 locals, 1 superglobals, 2 constants." },
                "name": { "type": "string", "description": "Variable fullname for `property`." },
                "page": { "type": "integer", "description": "Page of children for `property`." }
            },
            "required": ["what"]
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        const T: &str = "xdebug_inspect";
        let a: InspectArgs = match parse(T, args) {
            Ok(a) => a,
            Err(e) => return out(T, e),
        };
        let s = match session_for(&ctx.root, a.session_id.as_deref()) {
            Ok(s) => s,
            Err(e) => return out(T, e),
        };
        let frame = a.frame.unwrap_or(0);
        let context = a.context.unwrap_or(0);
        let text = match a.what.as_str() {
            "stack" => s.stack().await.map(|frames| {
                frames
                    .iter()
                    .map(|f| {
                        format!(
                            "#{} {} at {}:{}",
                            f.level,
                            f.function,
                            f.file.as_deref().unwrap_or(&f.remote_file),
                            f.line
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
            "contexts" => s.context_names(frame).await.map(|c| {
                c.iter()
                    .map(|c| format!("{} = {}", c.id, c.name))
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
            "variables" => s.context(frame, context).await.map(|props| {
                let mut t = String::new();
                for p in &props {
                    dbgp::render_property(p, 0, &mut t);
                }
                if t.is_empty() {
                    "(no variables)".into()
                } else {
                    t
                }
            }),
            "property" => match a.name.as_deref().filter(|n| !n.trim().is_empty()) {
                None => Err(format!("{T}: `name` is required for `property`")),
                Some(n) => s
                    .property(n, frame, context, a.page.unwrap_or(0))
                    .await
                    .map(|p| {
                        let mut t = String::new();
                        dbgp::render_property(&p, 0, &mut t);
                        t
                    }),
            },
            other => Err(format!("{T}: unknown `what` {other}")),
        };
        out(T, text.unwrap_or_else(|e| e))
    }
}

// ---------------------------------------------------------------------------
// xdebug_eval
// ---------------------------------------------------------------------------

pub struct XdebugEvalTool;

#[derive(Deserialize)]
struct EvalArgs {
    expression: String,
    #[serde(default)]
    session_id: Option<String>,
}

#[async_trait]
impl Tool for XdebugEvalTool {
    fn name(&self) -> &str {
        "xdebug_eval"
    }

    fn description(&self) -> &str {
        "Evaluate a PHP expression in the current frame of a paused debug \
         session (like PhpStorm's Evaluate). It runs inside the debugged \
         request and can change its state."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "expression": { "type": "string" },
                "session_id": { "type": "string" }
            },
            "required": ["expression"]
        })
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        const T: &str = "xdebug_eval";
        let a: EvalArgs = match parse(T, args) {
            Ok(a) => a,
            Err(e) => return out(T, e),
        };
        let s = match session_for(&ctx.root, a.session_id.as_deref()) {
            Ok(s) => s,
            Err(e) => return out(T, e),
        };
        let text = match s.eval(&a.expression).await {
            Ok(Some(p)) => {
                let mut t = String::new();
                dbgp::render_property(&p, 0, &mut t);
                t
            }
            Ok(None) => "(no value)".into(),
            Err(e) => e,
        };
        out(T, text)
    }
}

// ---------------------------------------------------------------------------
// xdebug_run
// ---------------------------------------------------------------------------

/// Location, call stack and locals of a paused session (one report the agent
/// can act on without three more calls).
async fn pause_report(root: &Path, s: &DebugSession) -> String {
    let mut text = describe(root, &s.info());
    if let Ok(frames) = s.stack().await {
        text.push_str("\nStack:\n");
        for f in frames.iter().take(15) {
            text.push_str(&format!(
                "#{} {} at {}:{}\n",
                f.level,
                f.function,
                f.file.as_deref().unwrap_or(&f.remote_file),
                f.line
            ));
        }
        if frames.len() > 15 {
            text.push_str(&format!("… {} more frames\n", frames.len() - 15));
        }
    }
    if let Ok(props) = s.context(0, 0).await {
        let mut vars = String::new();
        for p in &props {
            dbgp::render_property(p, 0, &mut vars);
        }
        if vars.len() > 6000 {
            let mut cut = 6000;
            while !vars.is_char_boundary(cut) {
                cut -= 1;
            }
            vars.truncate(cut);
            vars.push_str("\n… (use xdebug_inspect for more)");
        }
        text.push_str("Locals:\n");
        text.push_str(if vars.is_empty() { "(none)\n" } else { &vars });
    }
    text.push_str(
        "\nNext: xdebug_inspect / xdebug_eval to look closer, xdebug_control \
         step_over|step_into|step_out|run to move on, stop or detach to end.",
    );
    text
}

pub struct XdebugRunTool;

#[derive(Deserialize)]
struct RunArgs {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    headers: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    condition: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[async_trait]
impl Tool for XdebugRunTool {
    fn name(&self) -> &str {
        "xdebug_run"
    }

    fn description(&self) -> &str {
        "Debug PHP code in one step: Bebok starts listening, optionally sets a \
         breakpoint (`file` + `line`, optional `condition`), then itself runs \
         the code with the Xdebug trigger in the background - an HTTP request \
         (`url`, optional `method`/`body`/`headers`; e.g. the ddev site URL) \
         or a CLI `command` run in the project root (e.g. `ddev exec php \
         bin/job.php`, `php script.php`, or on a remote server `ssh <alias> \
         'cd /var/www/app && php script.php'`; the trigger is injected into \
         the ddev container / the ssh session). It waits until the script pauses and returns the \
         location, call stack and local variables; if the script finishes \
         without pausing it returns the HTTP status / exit code and output. \
         Use this instead of fetch/curl/bash, which block while the script is \
         paused. Existing breakpoints (the user's too) apply."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "URL to request (Xdebug trigger cookie added)." },
                "command": { "type": "string", "description": "CLI command to run instead of a URL." },
                "method": { "type": "string", "description": "HTTP method (default GET, POST with body)." },
                "body": { "type": "string" },
                "headers": { "type": "object", "additionalProperties": { "type": "string" } },
                "file": { "type": "string", "description": "Optional breakpoint: project-relative PHP file." },
                "line": { "type": "integer", "description": "Optional breakpoint line (moved to the next statement when not executable)." },
                "condition": { "type": "string", "description": "Optional breakpoint condition (PHP expression)." },
                "timeout_secs": { "type": "integer", "description": "How long to wait for a pause (default 60, max 600)." }
            },
            "required": []
        })
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        const T: &str = "xdebug_run";
        let a: RunArgs = match parse(T, args) {
            Ok(a) => a,
            Err(e) => return out(T, e),
        };
        let m = XdebugManager::global();
        let mut notes = String::new();
        if let (Some(f), Some(l)) = (a.file.as_deref(), a.line) {
            match crate::xdebug::clean_relative(f) {
                Ok(rel) if ctx.root.join(&rel).is_file() => {
                    match m.add_breakpoint(&ctx.root, &rel, l, a.condition.clone()) {
                        Ok(b) if b.line != l => notes.push_str(&format!(
                            "Breakpoint {}:{} (line {l} is not executable, moved).\n",
                            b.file, b.line
                        )),
                        Ok(b) => notes.push_str(&format!("Breakpoint {}:{}.\n", b.file, b.line)),
                        Err(e) => return out(T, e),
                    }
                }
                Ok(_) => return out(T, format!("{T}: no such file {f}")),
                Err(e) => return out(T, e),
            }
        }
        let spec = RunSpec {
            url: a.url,
            method: a.method,
            body: a.body,
            headers: a.headers.unwrap_or_default().into_iter().collect(),
            command: a.command,
        };
        let handle = match m.run(&ctx.root, spec).await {
            Ok(h) => h,
            Err(e) => return out(T, format!("{T}: {e}")),
        };
        let timeout = Duration::from_secs(a.timeout_secs.unwrap_or(60).clamp(1, 600));
        let started = handle.started_ms - 1000;
        let ours = |s: &Arc<DebugSession>| s.info().started_at >= started;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let sessions: Vec<_> = m.sessions(&ctx.root).into_iter().filter(ours).collect();
            if let Some(s) = sessions.iter().find(|s| s.state() == SessionState::Break) {
                return out(T, format!("{notes}{}", pause_report(&ctx.root, s).await));
            }
            let live = sessions.iter().any(|s| !s.closed.is_cancelled());
            if handle.is_done() && !live {
                let r = handle.snapshot();
                let mut text = notes.clone();
                text.push_str(&format!(
                    "Finished without pausing ({}): {}\n",
                    r["state"].as_str().unwrap_or("?"),
                    r.get("status")
                        .or(r.get("exitCode"))
                        .map(|v| v.to_string())
                        .or_else(|| r["error"].as_str().map(str::to_string))
                        .unwrap_or_default()
                ));
                if r["blocked"] == "cloudflare" {
                    text.push_str(
                        "Cloudflare answered with a bot challenge (cf-mitigated: challenge), \
                         so the request never reached PHP. Run the code on the server \
                         instead: `command`: `ssh <host alias> 'cd <docroot> && php \
                         script.php'` (the trigger is injected remotely and Xdebug \
                         connects back through the tunnel), or ask the user to open the \
                         page in their browser with the XDEBUG_TRIGGER cookie and call \
                         xdebug_control wait.\n",
                    );
                } else if sessions.is_empty() {
                    text.push_str(
                        "Xdebug never connected. Check: ddev - `ddev xdebug on` (or \
                         xdebug_enabled: true in .ddev/config.yaml); php.ini - \
                         xdebug.mode=debug, xdebug.start_with_request=trigger|yes, \
                         xdebug.client_host (host.docker.internal for Docker, \
                         127.0.0.1 with an SSH tunnel) and xdebug.client_port = the \
                         Bebok listener port (see xdebug_status).\n",
                    );
                } else if sessions
                    .iter()
                    .any(|s| s.info().file_uri.starts_with("dbgp://"))
                {
                    text.push_str(
                        "Xdebug connected but the entry code had no file (`php -r` / stdin): \
                         Xdebug does not stop on breakpoints in code reached from `php -r`. \
                         Put the code in a script file and run `php script.php` instead.\n",
                    );
                } else {
                    text.push_str(
                        "Xdebug connected but no breakpoint was hit: the code path \
                         did not reach a breakpoint line (check xdebug_status for the \
                         list) or the file is cached/compiled elsewhere.\n",
                    );
                }
                if let Some(o) = r["output"].as_str().filter(|o| !o.trim().is_empty()) {
                    let head: String = o.chars().take(1500).collect();
                    text.push_str(&format!("Output:\n{head}\n"));
                }
                return out(T, text);
            }
            if tokio::time::Instant::now() >= deadline {
                return out(
                    T,
                    format!(
                        "{notes}Still running after {}s without a pause (run {}). The \
                         request continues in the background; use xdebug_control wait \
                         or xdebug_status.",
                        timeout.as_secs(),
                        handle.id
                    ),
                );
            }
            tokio::select! {
                _ = ctx.abort.cancelled() => return out(T, "aborted"),
                _ = tokio::time::sleep(Duration::from_millis(150)) => {}
            }
        }
    }
}

/// Names of every xdebug tool (registration / unregistration).
pub const XDEBUG_TOOL_NAMES: [&str; 6] = [
    "xdebug_status",
    "xdebug_breakpoint",
    "xdebug_control",
    "xdebug_inspect",
    "xdebug_eval",
    "xdebug_run",
];

/// All xdebug tools, ready to register.
pub fn xdebug_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(XdebugStatusTool),
        Arc::new(XdebugBreakpointTool),
        Arc::new(XdebugControlTool),
        Arc::new(XdebugInspectTool),
        Arc::new(XdebugEvalTool),
        Arc::new(XdebugRunTool),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn breakpoint_tool_sets_and_lists() {
        let root = std::env::temp_dir().join(format!("bebok-xdt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.php"), "<?php\necho 1;\n").unwrap();
        let ctx = || ToolCtx {
            root: root.clone(),
            session_id: "t".into(),
            abort: CancellationToken::new(),
        };
        let o = XdebugBreakpointTool
            .execute(
                ctx(),
                json!({ "action": "set", "file": "a.php", "line": 2 }),
            )
            .await;
        assert!(o.text.contains("set at a.php:2"), "{}", o.text);
        let o = XdebugBreakpointTool
            .execute(
                ctx(),
                json!({ "action": "set", "file": "nope.php", "line": 2 }),
            )
            .await;
        assert!(o.text.contains("no such file"), "{}", o.text);
        let o = XdebugStatusTool.execute(ctx(), json!({})).await;
        assert!(o.text.contains("- a.php:2"), "{}", o.text);
        let o = XdebugInspectTool
            .execute(ctx(), json!({ "what": "stack" }))
            .await;
        assert!(o.text.contains("no active debug session"), "{}", o.text);
        let _ = std::fs::remove_dir_all(&root);
    }
}
