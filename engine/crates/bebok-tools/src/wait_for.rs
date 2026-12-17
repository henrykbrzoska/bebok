use std::time::{Duration, Instant};

use async_trait::async_trait;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::processes::{ProcessEvent, ProcessInfo, ProcessRegistry, relative_log_path};
use crate::tool::{Tool, ToolCtx, ToolOutput};

const DEFAULT_SECONDS: f64 = 60.0;
const MAX_SECONDS: f64 = 600.0;
/// Log bytes scanned before waiting starts, so output printed earlier counts.
const PRELOAD_BYTES: usize = 256 * 1024;
/// Rolling window of recent output matched against the pattern, so a match
/// split across two output chunks is still found.
const WINDOW_BYTES: usize = 8 * 1024;
/// Log bytes shown to the model when the wait ends.
const TAIL_BYTES: usize = 3000;
/// Longest matched line echoed back to the model.
const MAX_LINE_CHARS: usize = 500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OnTimeout {
    Return,
    Kill,
}

enum Reason {
    Pattern(String),
    Exited,
    Timeout,
    Aborted,
    Closed,
}

impl Reason {
    fn key(&self) -> &'static str {
        match self {
            Reason::Pattern(_) => "pattern",
            Reason::Exited => "exited",
            Reason::Timeout => "timeout",
            Reason::Aborted => "aborted",
            Reason::Closed => "closed",
        }
    }
}

/// Blocks until a background process prints a matching line, exits, or the
/// time limit passes, then returns control to the model with the reason.
pub struct WaitFor;

#[async_trait]
impl Tool for WaitFor {
    fn name(&self) -> &str {
        "wait_for"
    }

    fn description(&self) -> &str {
        "Wait until the first of these happens, then return control to you with the reason: \
         (1) `pattern` (regex) appears in the output of background process `process_id` \
         (output already in its log counts), (2) that process exits, (3) `seconds` pass. \
         Without process_id it is a plain sleep. The wait does NOT resume by itself: read the \
         result and decide the next step (read the log, wait again, or stop the process). \
         Set on_timeout:\"kill\" to stop the process when the time limit is hit. Get a \
         process_id by starting a command with `bash` background:true."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "process_id": {
                    "type": "string",
                    "description": "Id of a background process returned by `bash` with background:true. Enables pattern matching and exit detection."
                },
                "pattern": {
                    "type": "string",
                    "description": "Regex matched against the process output (case-sensitive; use (?i) for case-insensitive). Needs process_id. Example: \"ready on|listening on\"."
                },
                "seconds": {
                    "type": "number",
                    "minimum": 0,
                    "maximum": MAX_SECONDS,
                    "description": "Time limit in seconds (default 60, max 600). Without process_id this is a plain sleep."
                },
                "on_timeout": {
                    "type": "string",
                    "enum": ["return", "kill"],
                    "description": "What to do when the time limit is reached: \"return\" (default) leaves the process running, \"kill\" stops it. Needs process_id."
                }
            }
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn is_read_only_for(&self, args: &Value) -> bool {
        args.get("on_timeout").and_then(Value::as_str) != Some("kill")
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        match run(&ctx, &args).await {
            Ok(output) => output,
            Err(message) => ToolOutput::new(format!("error: {message}"), "wait_for"),
        }
    }
}

async fn run(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, String> {
    let seconds = args
        .get("seconds")
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_SECONDS);
    if !seconds.is_finite() || !(0.0..=MAX_SECONDS).contains(&seconds) {
        return Err(format!("seconds must be between 0 and {MAX_SECONDS}"));
    }
    let limit = Duration::from_secs_f64(seconds);

    let process_id = args
        .get("process_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let on_timeout = match args
        .get("on_timeout")
        .and_then(Value::as_str)
        .unwrap_or("return")
    {
        "return" => OnTimeout::Return,
        "kill" => OnTimeout::Kill,
        other => {
            return Err(format!(
                "on_timeout must be \"return\" or \"kill\", got {other:?}"
            ));
        }
    };
    if process_id.is_none() && (pattern.is_some() || on_timeout == OnTimeout::Kill) {
        return Err(
            "pattern and on_timeout:\"kill\" need process_id (from `bash` with background:true)"
                .into(),
        );
    }
    let regex = match pattern {
        Some(p) => Some(Regex::new(p).map_err(|e| format!("invalid pattern: {e}"))?),
        None => None,
    };

    let Some(id) = process_id else {
        let started = Instant::now();
        let cancelled = tokio::select! {
            _ = ctx.abort.cancelled() => true,
            _ = tokio::time::sleep(limit) => false,
        };
        let elapsed = started.elapsed().as_secs_f64();
        let (reason, headline) = if cancelled {
            ("aborted", format!("wait cancelled after {elapsed:.1}s"))
        } else {
            ("timeout", format!("slept {seconds}s"))
        };
        return Ok(
            ToolOutput::new(headline, "wait_for").with_structured(json!({
                "reason": reason,
                "elapsed_ms": (elapsed * 1000.0) as u64,
                "killed": false,
                "matched": null,
                "process": null,
            })),
        );
    };

    let registry = ProcessRegistry::global();
    if registry.get(&id).is_none() {
        return Err(format!(
            "no background process with id {id} (only processes started by `bash` with background:true can be watched)"
        ));
    }

    let started = Instant::now();
    let deadline = started + limit;
    // Subscribe before scanning the log so no chunk can fall between the two.
    let mut rx = registry.subscribe();
    let mut window = String::new();

    let mut reason = match &regex {
        Some(re) => scan_log(registry, &id, re),
        None => None,
    };
    if reason.is_none() && !is_running(registry, &id) {
        reason = Some(Reason::Exited);
    }

    while reason.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            reason = Some(Reason::Timeout);
            break;
        }
        tokio::select! {
            _ = ctx.abort.cancelled() => reason = Some(Reason::Aborted),
            _ = tokio::time::sleep(remaining) => reason = Some(Reason::Timeout),
            event = rx.recv() => match event {
                Ok(ProcessEvent::Output(out)) if out.id == id => {
                    if let Some(re) = &regex {
                        window.push_str(&out.chunk);
                        trim_window(&mut window);
                        reason = find_match(re, &window).map(Reason::Pattern);
                    }
                }
                Ok(ProcessEvent::Exited(done)) if done.id == id => {
                    // Output written just before exit may still be unread.
                    reason = regex
                        .as_ref()
                        .and_then(|re| scan_log(registry, &id, re))
                        .or(Some(Reason::Exited));
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // Missed some events: rescan the log and the process state.
                    reason = regex
                        .as_ref()
                        .and_then(|re| scan_log(registry, &id, re))
                        .or_else(|| (!is_running(registry, &id)).then_some(Reason::Exited));
                }
                Err(broadcast::error::RecvError::Closed) => reason = Some(Reason::Closed),
            }
        }
    }

    let reason = reason.unwrap_or(Reason::Timeout);
    let mut killed = false;
    if matches!(reason, Reason::Timeout)
        && on_timeout == OnTimeout::Kill
        && is_running(registry, &id)
    {
        killed = registry.kill(&id).await.is_ok();
    }

    let elapsed = started.elapsed();
    let current: ProcessInfo = registry
        .get(&id)
        .ok_or_else(|| format!("process {id} disappeared"))?;
    let status = if current.is_running() {
        "running".to_string()
    } else {
        format!("exited ({})", exit_code_text(current.exit_code))
    };
    let elapsed_secs = elapsed.as_secs_f64();
    let headline = match &reason {
        Reason::Pattern(line) => {
            format!("pattern matched in {id} after {elapsed_secs:.1}s: {line}")
        }
        Reason::Exited => format!(
            "process {id} exited after {elapsed_secs:.1}s (exit code {})",
            exit_code_text(current.exit_code)
        ),
        Reason::Timeout if killed => {
            format!("timed out after {seconds}s; stopped process {id}")
        }
        Reason::Timeout => format!("timed out after {seconds}s; process {id} is still running"),
        Reason::Aborted => format!("wait cancelled after {elapsed_secs:.1}s"),
        Reason::Closed => "process event channel closed".to_string(),
    };
    let tail = registry.read_log(&id, Some(TAIL_BYTES)).unwrap_or_default();
    let text = format!(
        "{headline}\nstatus: {status} · log: {}\n--- last output ---\n{}",
        relative_log_path(&id),
        tail.trim_end()
    );
    let matched = match &reason {
        Reason::Pattern(line) => Some(line.clone()),
        _ => None,
    };
    let structured = json!({
        "reason": reason.key(),
        "elapsed_ms": elapsed.as_millis() as u64,
        "killed": killed,
        "matched": matched,
        "process": serde_json::to_value(&current).unwrap_or(Value::Null),
    });
    Ok(ToolOutput::new(text, format!("wait_for {id}")).with_structured(structured))
}

fn is_running(registry: &ProcessRegistry, id: &str) -> bool {
    registry.get(id).is_some_and(|p| p.is_running())
}

fn exit_code_text(code: Option<i32>) -> String {
    code.map(|c| c.to_string())
        .unwrap_or_else(|| "signal/terminated".to_string())
}

/// Matches the pattern against the tail of the process log. Returns `Pattern`
/// on a hit only.
fn scan_log(registry: &ProcessRegistry, id: &str, re: &Regex) -> Option<Reason> {
    let log = registry.read_log(id, Some(PRELOAD_BYTES)).ok()?;
    find_match(re, &log).map(Reason::Pattern)
}

/// The full line containing the first match, truncated for the model.
fn find_match(re: &Regex, text: &str) -> Option<String> {
    let m = re.find(text)?;
    let start = text[..m.start()].rfind('\n').map_or(0, |i| i + 1);
    let end = text[m.start()..]
        .find('\n')
        .map_or(text.len(), |i| m.start() + i);
    let line = text[start..end].trim_end_matches('\r');
    Some(line.chars().take(MAX_LINE_CHARS).collect())
}

fn trim_window(window: &mut String) {
    if window.len() <= WINDOW_BYTES {
        return;
    }
    let mut cut = window.len() - WINDOW_BYTES / 2;
    while !window.is_char_boundary(cut) {
        cut += 1;
    }
    window.drain(..cut);
}

#[cfg(test)]
mod tests {
    use super::WaitFor;
    use crate::processes::ProcessRegistry;
    use crate::tool::{Tool, tool_ctx};
    use serde_json::json;
    use std::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    fn ctx() -> crate::tool::ToolCtx {
        tool_ctx(
            std::env::temp_dir(),
            "wait-session".into(),
            CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn plain_sleep_returns_after_the_limit() {
        let started = Instant::now();
        let out = WaitFor.execute(ctx(), json!({"seconds": 0.2})).await;
        assert!(started.elapsed() >= Duration::from_millis(190));
        assert_eq!(out.structured.unwrap()["reason"], "timeout");
    }

    #[tokio::test]
    async fn pattern_already_in_log_returns_immediately() {
        let root = std::env::temp_dir().join(format!("bebok-wait-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let registry = ProcessRegistry::global();
        let info = registry
            .spawn_background("wait-session", &root, "echo server-ready-42")
            .await
            .unwrap();
        for _ in 0..200 {
            if !registry.get(&info.id).unwrap().is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let out = WaitFor
            .execute(
                ctx(),
                json!({"process_id": info.id, "pattern": "ready-\\d+", "seconds": 30}),
            )
            .await;
        let structured = out.structured.unwrap();
        assert_eq!(structured["reason"], "pattern");
        assert!(
            structured["matched"]
                .as_str()
                .unwrap()
                .contains("server-ready-42")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn timeout_with_kill_stops_the_process() {
        let root = std::env::temp_dir().join(format!("bebok-wait-kill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let long = if cfg!(windows) {
            "ping -n 30 127.0.0.1"
        } else {
            "sleep 30"
        };
        let registry = ProcessRegistry::global();
        let info = registry
            .spawn_background("wait-session", &root, long)
            .await
            .unwrap();
        let out = WaitFor
            .execute(
                ctx(),
                json!({"process_id": info.id, "seconds": 0.3, "on_timeout": "kill"}),
            )
            .await;
        let structured = out.structured.unwrap();
        assert_eq!(structured["reason"], "timeout");
        assert_eq!(structured["killed"], true);
        assert!(!registry.get(&info.id).unwrap().is_running());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn rejects_pattern_without_process() {
        let out = WaitFor.execute(ctx(), json!({"pattern": "x"})).await;
        assert!(out.text.starts_with("error:"), "{}", out.text);
    }
}
