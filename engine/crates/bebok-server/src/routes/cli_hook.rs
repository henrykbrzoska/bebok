//! CLI hook bridge: `POST /cli-hook/{session}/{pre|post|stop}`.
//!
//! A CLI provider (Claude Code, see `crates/bebok-cli-agents`) is configured —
//! by the managed profile generated elsewhere — to run
//!
//! ```text
//! "<bebok-server>" cli-hook pre
//! ```
//!
//! before every tool call, `post` after it and `stop` when the turn ends. The
//! `cli-hook` subcommand (see [`crate::cli`]) reads the CLI's hook JSON from
//! stdin, POSTs it here and prints our answer on stdout, which is exactly the
//! contract a Claude Code hook speaks.
//!
//! Why the detour: CLI tool use never touches Bebok's permission engine, so a
//! `claude` that runs `rm -rf` would do it unasked, and its edits would be
//! invisible to the Changes panel. This route closes that hole without
//! rewriting the CLI's tools into MCP servers — the CLI keeps using its own
//! tools, but every call passes through Bebok's gate, popup and tracker.
//!
//! Authorisation (see `bebok_core::cli_turn_token`):
//!
//! - **turn token** — `Authorization: Bearer <token>`, issued per turn to the
//!   CLI provider, revocable, scoped to one session. Missing/unknown → `401`,
//!   token of another session → `403`.
//! - **loopback only** — the route is exempt from the engine capability token
//!   (a hook command line cannot carry it), so it additionally refuses
//!   non-loopback peers whenever the transport reports one.
//!
//! Fail-closed: every failure path answers `deny` (never a silent allow) — the
//! handler's answer is what `cli-hook` prints, and `cli-hook` itself denies when
//! the engine is unreachable.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use bebok_cli_agents::CliToolAdapter;
use bebok_core::SessionState;
use bebok_core::agent::Agent;
use bebok_core::agent::tool_host::{self, Authorization, ToolCall, ToolHostCtx};
use bebok_core::change_tracking::Tracker;
use bebok_core::cli_turn_token::TurnTokenStore;
use bebok_core::config::ResolvedConfig;
use bebok_core::permission::CompiledLayer;
use bebok_core::store::Instance;

use crate::state::AppState;

/// How long Bebok waits for a user decision on a `pre` hook.
pub const PRE_ANSWER_TIMEOUT: Duration = Duration::from_secs(595);

/// Environment variable overriding [`PRE_ANSWER_TIMEOUT`] (whole seconds).
pub const PRE_TIMEOUT_ENV: &str = "BEBOK_CLI_HOOK_TIMEOUT_SECS";

/// The engine's own listening URL, e.g. `http://127.0.0.1:8787`. Set once by
/// `server::serve` after binding (the desktop sidecar binds a random port).
pub fn set_engine_base_url(url: impl Into<String>) {
    bebok_core::cli_turn_token::set_engine_base_url(url);
}

/// Issue the per-turn hook environment for a CLI session.
pub fn issue_hook_env(session: &str) -> Option<(String, Vec<(String, String)>)> {
    bebok_core::cli_turn_token::issue_hook_env(session)
}

/// Revoke a turn token issued by [`issue_hook_env`].
pub fn revoke_hook_token(token: &str) {
    bebok_core::cli_turn_token::revoke_hook_token(token);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookEvent {
    Pre,
    Post,
    Stop,
    Ask,
    Delegate,
    Tool,
}

impl HookEvent {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pre" => Some(Self::Pre),
            "post" => Some(Self::Post),
            "stop" => Some(Self::Stop),
            "ask" => Some(Self::Ask),
            "delegate" => Some(Self::Delegate),
            "tool" => Some(Self::Tool),
            _ => None,
        }
    }
}

/// Built-in tools the MCP bridge may run in the engine through
/// `POST /cli-hook/{session}/tool`. Kept deliberately tiny: this route
/// executes without a permission prompt (the CLI's `pre` hook already gated
/// the `mcp__bebok__*` call), so only tools that *must* live in the engine
/// process belong here — `ssh` needs the engine's `SshRegistry` and its
/// password popup.
const ENGINE_TOOLS: &[&str] = &["ssh"];

/// Backend id (`extra.backend`) of a CLI provider addressed by `model_or_provider`
/// (`claude-cli/sonnet` or just `claude-cli`). `None` for HTTP providers and
/// unknown names.
fn cli_backend_id(config: &ResolvedConfig, model_or_provider: &str) -> Option<String> {
    let name = bebok_core::config::provider_from_model(model_or_provider);
    let spec = config.provider_spec(&name)?;
    if spec.kind != bebok_llm::ProviderKind::Cli {
        return None;
    }
    spec.extra
        .get("backend")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Tool adapter of a backend id; unknown/absent backends use the default
/// (Claude Code) adapter.
fn adapter_for_backend(backend: Option<&str>) -> &'static dyn CliToolAdapter {
    backend
        .and_then(bebok_cli_agents::backend_for)
        .map(|b| b.tool_adapter())
        .unwrap_or_else(bebok_cli_agents::tool_adapter::default_adapter)
}

/// The adapter for the CLI backend a session runs on, derived from the
/// session's model (`meta.model`, the recorded CLI session, then the
/// effective model) and the provider config.
async fn session_adapter(
    session: &SessionState,
    instance: &Instance,
    config: &ResolvedConfig,
) -> &'static dyn CliToolAdapter {
    let meta = session.meta_snapshot().await;
    let mut candidates: Vec<String> = Vec::new();
    candidates.extend(meta.model.clone().filter(|m| !m.trim().is_empty()));
    if let Some(cli) = session.cli_session().await {
        candidates.push(cli.model);
        candidates.push(cli.provider);
    }
    candidates.push(bebok_core::store::effective_model(&meta, instance, config));
    let backend = candidates.iter().find_map(|m| cli_backend_id(config, m));
    adapter_for_backend(backend.as_deref())
}

/// Everything `pre` and `post` need about one hook call.
struct Prepared {
    session: Arc<SessionState>,
    instance: Arc<Instance>,
    config: ResolvedConfig,
    agent: Agent,
    agent_layer: Option<CompiledLayer>,
    call: ToolCall,
}

async fn prepare(
    state: &AppState,
    session_id: Uuid,
    tool_name: &str,
    input: &Value,
) -> Result<Prepared, String> {
    let session = state
        .store
        .open_session(session_id)
        .await
        .map_err(|e| format!("session {session_id} is not open: {e}"))?;
    let instance = state
        .store
        .get_or_create_instance(session.directory())
        .await
        .map_err(|e| format!("no instance for the session directory: {e}"))?;
    let config = instance.config_snapshot();
    let adapter = session_adapter(&session, &instance, &config).await;
    let invocation = adapter.adapt(tool_name, input, std::path::Path::new(session.directory()));
    let call = ToolCall::from_invocation(invocation, &instance.tools);
    let meta = session.meta_snapshot().await;
    let agent = instance.resolve_agent(&meta.agent);
    let agent_layer = if agent.permissions.is_empty() {
        None
    } else {
        Some(CompiledLayer::compile(&agent.permissions))
    };
    Ok(Prepared {
        session,
        instance,
        config,
        agent,
        agent_layer,
        call,
    })
}

fn decision_answer(decision: &str, reason: &str) -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": reason,
        }
    })
}

fn allow(reason: &str) -> Value {
    decision_answer("allow", reason)
}

fn deny(reason: &str) -> Value {
    decision_answer("deny", reason)
}

fn status_json(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn is_loopback(addr: &SocketAddr) -> bool {
    addr.ip().is_loopback()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

fn pre_answer_timeout() -> Duration {
    std::env::var(PRE_TIMEOUT_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
        .unwrap_or(PRE_ANSWER_TIMEOUT)
}

const MAX_HOOK_BODY: usize = 32 * 1024 * 1024;

/// `POST /cli-hook/{session}/{event}`.
pub async fn hook(
    State(state): State<AppState>,
    Path((session, event)): Path<(String, String)>,
    req: Request,
) -> Response {
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>()
        && !is_loopback(addr)
    {
        tracing::warn!(addr = %addr, "rejected CLI hook from a non-loopback peer");
        return status_json(StatusCode::FORBIDDEN, "CLI hooks are loopback only");
    }

    let token_str = bearer(req.headers()).map(str::to_string);
    let Some(scope) = token_str
        .as_deref()
        .and_then(|t| TurnTokenStore::global().validate(t))
    else {
        return status_json(StatusCode::UNAUTHORIZED, "unknown or expired hook token");
    };
    if scope.session != session {
        return status_json(
            StatusCode::FORBIDDEN,
            "hook token is scoped to another session",
        );
    }
    let event_for_gate = HookEvent::parse(&event);
    if event_for_gate == Some(HookEvent::Pre)
        && let Some(tok) = token_str.as_deref()
        && !TurnTokenStore::global().is_active(tok)
    {
        tracing::warn!(%session, "CLI pre hook denied: no active turn for token");
        return (StatusCode::OK, Json(deny("no active turn — denied"))).into_response();
    }
    if event_for_gate == Some(HookEvent::Tool)
        && let Some(tok) = token_str.as_deref()
        && !TurnTokenStore::global().is_active(tok)
    {
        tracing::warn!(%session, "CLI tool call refused: no active turn for token");
        return status_json(StatusCode::CONFLICT, "no active turn — tool call refused");
    }

    let Some(event) = HookEvent::parse(&event) else {
        return status_json(StatusCode::NOT_FOUND, "unknown hook event");
    };

    let Ok(session_id) = Uuid::parse_str(&session) else {
        return status_json(StatusCode::BAD_REQUEST, "invalid session id");
    };

    let body = match axum::body::to_bytes(req.into_body(), MAX_HOOK_BODY).await {
        Ok(bytes) => bytes,
        Err(_) => return status_json(StatusCode::PAYLOAD_TOO_LARGE, "hook payload too large"),
    };
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);

    match event {
        HookEvent::Pre => match run_pre(&state, session_id, &payload).await {
            Ok(answer) => (StatusCode::OK, Json(answer)).into_response(),
            Err(reason) => {
                tracing::warn!(%session_id, %reason, "CLI pre hook denied");
                (StatusCode::OK, Json(deny(&reason))).into_response()
            }
        },
        HookEvent::Post => match run_post(&state, session_id, &payload).await {
            Ok(value) => (StatusCode::OK, Json(value)).into_response(),
            Err(reason) => status_json(StatusCode::BAD_REQUEST, &reason),
        },
        HookEvent::Stop => match run_stop(&state, session_id, &payload).await {
            Ok(value) => (StatusCode::OK, Json(value)).into_response(),
            Err(reason) => status_json(StatusCode::BAD_REQUEST, &reason),
        },
        HookEvent::Ask => match run_ask(&state, session_id, payload).await {
            Ok(value) => (StatusCode::OK, Json(value)).into_response(),
            Err(reason) => status_json(StatusCode::BAD_REQUEST, &reason),
        },
        HookEvent::Delegate => match run_delegate(&state, session_id, payload).await {
            Ok(value) => (StatusCode::OK, Json(value)).into_response(),
            Err(reason) => status_json(StatusCode::BAD_REQUEST, &reason),
        },
        HookEvent::Tool => match run_tool(&state, session_id, payload).await {
            Ok(value) => (StatusCode::OK, Json(value)).into_response(),
            Err(reason) => status_json(StatusCode::BAD_REQUEST, &reason),
        },
    }
}

/// `POST /cli-hook/{session}/tool` — run one allowlisted built-in tool
/// (`ENGINE_TOOLS`) in the engine on behalf of the MCP bridge. Body:
/// `{"name": "ssh", "arguments": {...}}`. Answers `{"text", "title"}` plus
/// `structured` / `image` when the tool produced them.
async fn run_tool(state: &AppState, session_id: Uuid, args: Value) -> Result<Value, String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "tool: missing tool name".to_string())?
        .to_string();
    if !ENGINE_TOOLS.contains(&name.as_str()) {
        return Err(format!(
            "tool: {name} cannot be run through the engine bridge"
        ));
    }
    let arguments = args.get("arguments").cloned().unwrap_or(json!({}));
    let session = state
        .store
        .open_session(session_id)
        .await
        .map_err(|e| format!("session {session_id} is not open: {e}"))?;
    let instance = state
        .store
        .get_or_create_instance(session.directory())
        .await
        .map_err(|e| format!("no instance for the session directory: {e}"))?;
    if name == "ssh" && !instance.config_snapshot().ssh.enabled {
        return Err("ssh is disabled for this project (ssh.enabled = false)".to_string());
    }
    let tool = instance
        .tools
        .get(&name)
        .ok_or_else(|| format!("{name} is not registered in this project"))?;
    let parent = session
        .abort_token()
        .await
        .unwrap_or_else(CancellationToken::new);
    let abort = parent.child_token();
    let _cancel_on_drop = abort.clone().drop_guard();

    // Single permission gate for engine-hosted tools (`pre` defers to it).
    // No `after_tool` here: the CLI's PostToolUse hook already runs it.
    let config = instance.config_snapshot();
    let call = ToolCall::native(&name, arguments.clone(), &instance.tools);
    let meta = session.meta_snapshot().await;
    let agent = instance.resolve_agent(&meta.agent);
    let agent_layer = if agent.permissions.is_empty() {
        None
    } else {
        Some(CompiledLayer::compile(&agent.permissions))
    };
    let bus = state.store.bus();
    let host = ToolHostCtx {
        state: &session,
        bus: &bus,
        tools: &instance.tools,
        permission: &instance.permission,
        agent: &agent,
        agent_layer: agent_layer.as_ref(),
        abort: &abort,
        config: &config,
        assistant_idx: 0,
        tool_output_cap: config.tool_output_cap,
    };
    let call_id = format!("cli-tool-{name}-{}", Uuid::new_v4());
    match tool_host::authorize(&host, &call_id, &call).await {
        Authorization::Allowed => {}
        Authorization::Denied(message) => return Err(message),
        Authorization::Aborted => return Err("denied: the turn was aborted".to_string()),
    }

    let ctx = bebok_tools::ToolCtx {
        root: instance.root.clone(),
        session_id: session_id.to_string(),
        abort: abort.clone(),
    };
    let out = tokio::spawn(async move { tool.execute(ctx, arguments).await })
        .await
        .map_err(|e| format!("{name} failed: {e}"))?;
    let text = tool_host::process_output(&call, &out.text, config.tool_output_cap);
    let mut answer = json!({ "text": text, "title": out.title });
    if let Some(structured) = out.structured {
        answer["structured"] = structured;
    }
    if let Some(image) = out.image {
        answer["image"] = json!({ "mediaType": image.media_type, "data": image.data });
    }
    Ok(answer)
}

async fn run_ask(state: &AppState, session_id: Uuid, args: Value) -> Result<Value, String> {
    let session = state
        .store
        .open_session(session_id)
        .await
        .map_err(|e| format!("session {session_id} is not open: {e}"))?;
    let instance = state
        .store
        .get_or_create_instance(session.directory())
        .await
        .map_err(|e| format!("no instance for the session directory: {e}"))?;
    let tool = instance
        .tools
        .get(bebok_core::agent::question_tool::QUESTION_TOOL)
        .ok_or_else(|| "ask_user is not available in this project".to_string())?;
    let abort = CancellationToken::new();
    let _cancel_on_drop = abort.clone().drop_guard();
    let ctx = bebok_tools::ToolCtx {
        root: instance.root.clone(),
        session_id: session_id.to_string(),
        abort,
    };
    let out = tokio::spawn(async move { tool.execute(ctx, args).await })
        .await
        .map_err(|e| format!("ask_user failed: {e}"))?;
    Ok(json!({ "text": out.text }))
}

async fn run_delegate(state: &AppState, session_id: Uuid, args: Value) -> Result<Value, String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| bebok_core::agent::request::is_delegation_tool(n))
        .ok_or_else(|| "delegate: missing or unknown tool name".to_string())?
        .to_string();
    let arguments = args.get("arguments").cloned().unwrap_or(json!({}));
    let session = state
        .store
        .open_session(session_id)
        .await
        .map_err(|e| format!("session {session_id} is not open: {e}"))?;
    let meta = session.meta_snapshot().await;
    if meta.subagent
        || !bebok_core::agent::request::DELEGATING_AGENTS.contains(&meta.agent.as_str())
    {
        return Err(format!(
            "{name} is only available to the orchestrator or hub on the main session"
        ));
    }
    let instance = state
        .store
        .get_or_create_instance(session.directory())
        .await
        .map_err(|e| format!("no instance for the session directory: {e}"))?;
    let tool = instance
        .tools
        .get(&name)
        .ok_or_else(|| format!("{name} is not registered in this project"))?;
    let parent = session
        .abort_token()
        .await
        .unwrap_or_else(CancellationToken::new);
    let abort = parent.child_token();
    let _cancel_on_drop = abort.clone().drop_guard();
    let ctx = bebok_tools::ToolCtx {
        root: instance.root.clone(),
        session_id: session_id.to_string(),
        abort,
    };
    let out = tokio::spawn(async move { tool.execute(ctx, arguments).await })
        .await
        .map_err(|e| format!("{name} failed: {e}"))?;
    Ok(json!({ "text": out.text }))
}

async fn run_pre(state: &AppState, session_id: Uuid, payload: &Value) -> Result<Value, String> {
    let tool_name = payload
        .get("tool_name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| "malformed PreToolUse payload: no tool_name".to_string())?
        .to_string();
    let input = payload
        .get("tool_input")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let prepared = prepare(state, session_id, &tool_name, &input).await?;
    if is_deferred_engine_call(&prepared.call) {
        // `POST /cli-hook/{session}/tool` is the single gate for this call.
        return Ok(allow("deferred to engine tool endpoint"));
    }
    let bus = state.store.bus();
    let abort = prepared
        .session
        .abort_token()
        .await
        .unwrap_or_else(CancellationToken::new)
        .child_token();
    let _cancel_on_drop = abort.clone().drop_guard();
    let ctx = ToolHostCtx {
        state: &prepared.session,
        bus: &bus,
        tools: &prepared.instance.tools,
        permission: &prepared.instance.permission,
        agent: &prepared.agent,
        agent_layer: prepared.agent_layer.as_ref(),
        abort: &abort,
        config: &prepared.config,
        assistant_idx: 0,
        tool_output_cap: prepared.config.tool_output_cap,
    };
    let call_id = format!("cli-hook-{tool_name}-{}", Uuid::new_v4());
    let timeout = pre_answer_timeout();
    let timer_fired = Arc::new(AtomicBool::new(false));
    let timer = {
        let abort = abort.clone();
        let fired = timer_fired.clone();
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            fired.store(true, Ordering::SeqCst);
            abort.cancel();
        })
    };
    let outcome = tool_host::authorize(&ctx, &call_id, &prepared.call).await;
    timer.abort();

    match outcome {
        Authorization::Allowed => Ok(allow("allowed by Bebok")),
        Authorization::Denied(message) => Err(message),
        Authorization::Aborted => Err(aborted_reason(timer_fired.load(Ordering::SeqCst), timeout)),
    }
}

/// Why an aborted `pre` authorisation was denied: the answer timer fired, or
/// the turn itself was aborted.
fn aborted_reason(timer_fired: bool, timeout: Duration) -> String {
    if timer_fired {
        format!(
            "no answer within {}s — denied (the Bebok window may be closed)",
            timeout.as_secs()
        )
    } else {
        "denied: the turn was aborted".to_string()
    }
}

/// A canonical `ssh` call that arrived through the Bebok MCP bridge. The
/// bridge forwards it to `POST /cli-hook/{session}/tool`, which authorises
/// it, so `pre` must not gate it a second time (double prompt). A native or
/// differently-named `ssh` is not deferred.
fn is_deferred_engine_call(call: &ToolCall) -> bool {
    call.name == "ssh"
        && bebok_cli_agents::tool_adapter::BEBOK_MCP_PREFIXES
            .iter()
            .any(|p| call.raw_name.starts_with(p))
}

/// Plain text of a CLI tool response (a string, or an object with
/// `stdout`/`stderr`/`content`/`text`, or the JSON itself).
fn response_text(response: &Value) -> String {
    match response {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            let parts: Vec<&str> = ["stdout", "stderr", "content", "text", "output"]
                .iter()
                .filter_map(|k| map.get(*k).and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                response.to_string()
            } else {
                parts.join("\n")
            }
        }
        other => other.to_string(),
    }
}

fn response_is_error(response: &Value) -> bool {
    ["is_error", "isError"]
        .iter()
        .any(|k| response.get(*k).and_then(Value::as_bool) == Some(true))
}

async fn run_post(state: &AppState, session_id: Uuid, payload: &Value) -> Result<Value, String> {
    let tool_name = payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let input = payload
        .get("tool_input")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let response = payload.get("tool_response").cloned().unwrap_or(Value::Null);

    let prepared = prepare(state, session_id, &tool_name, &input).await?;
    let session = &prepared.session;
    let bus = state.store.bus();
    let abort = CancellationToken::new();
    let ctx = ToolHostCtx {
        state: &prepared.session,
        bus: &bus,
        tools: &prepared.instance.tools,
        permission: &prepared.instance.permission,
        agent: &prepared.agent,
        agent_layer: prepared.agent_layer.as_ref(),
        abort: &abort,
        config: &prepared.config,
        assistant_idx: 0,
        tool_output_cap: prepared.config.tool_output_cap,
    };
    let text = tool_host::process_output(
        &prepared.call,
        &response_text(&response),
        prepared.config.tool_output_cap,
    );
    tool_host::after_tool(&ctx, &prepared.call, !response_is_error(&response), &text).await;

    let tracker = Tracker::new(session.directory(), session.disk_dir());
    let changed: Vec<Value> = tracker
        .list()
        .into_iter()
        .map(|entry| {
            json!({
                "path": entry.path,
                "added": entry.added,
                "removed": entry.removed,
                "baseline": entry.baseline,
            })
        })
        .collect();

    bus.publish(
        bebok_core::event::Event::new(
            "tool.external",
            session.directory(),
            &session_id.to_string(),
        )
        .with_properties(json!({
            "toolName": tool_name,
            "input": input,
            "response": response,
            "changed": changed,
            "source": "cli-hook",
        })),
    );

    Ok(json!({}))
}

async fn run_stop(state: &AppState, session_id: Uuid, _payload: &Value) -> Result<Value, String> {
    let session = state
        .store
        .open_session(session_id)
        .await
        .map_err(|e| format!("session {session_id} is not open: {e}"))?;
    let tracker = Tracker::new(session.directory(), session.disk_dir());
    let changed = tracker.tracked_count();
    tracing::debug!(%session_id, changed, "CLI turn finished");
    state.store.bus().publish(
        bebok_core::event::Event::new(
            "cli.turn.stopped",
            session.directory(),
            &session_id.to_string(),
        )
        .with_properties(json!({ "changedFiles": changed })),
    );
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root() -> std::path::PathBuf {
        std::env::temp_dir().join("proj")
    }

    fn test_path(name: &str) -> String {
        test_root()
            .join(name)
            .display()
            .to_string()
            .replace('\\', "/")
    }

    fn registry() -> bebok_tools::ToolRegistry {
        bebok_tools::ToolRegistry::new(bebok_tools::builtin_tools())
    }

    fn call_for(backend: Option<&str>, name: &str, input: Value) -> ToolCall {
        let inv = adapter_for_backend(backend).adapt(name, &input, &test_root());
        ToolCall::from_invocation(inv, &registry())
    }

    #[test]
    fn bash_maps_to_the_native_tool_with_a_legacy_alias() {
        let call = call_for(
            None,
            "Bash",
            json!({ "command": "npm test", "description": "run tests" }),
        );
        assert_eq!(call.name, "bash");
        assert_eq!(call.args["command"], "npm test");
        assert!(call.mutating());
        assert!(call.paths.is_empty());
        assert_eq!(call.legacy_name.as_deref(), Some("cli:Bash"));
    }

    #[test]
    fn edit_maps_absolute_paths_to_project_relative_ones() {
        let call = call_for(
            None,
            "Edit",
            json!({ "file_path": test_path("src/x.rs"), "old_string": "a", "new_string": "b" }),
        );
        assert_eq!(call.name, "edit_file");
        assert_eq!(call.args["path"], "src/x.rs");
        assert!(call.mutating());
        assert_eq!(call.paths, vec!["src/x.rs".to_string()]);
        assert_eq!(call.legacy_name.as_deref(), Some("cli:Edit"));
    }

    #[test]
    fn read_tools_are_read_only() {
        let call = call_for(None, "Read", json!({ "file_path": test_path("src/x.rs") }));
        assert_eq!(call.name, "read_file");
        assert!(call.read_only);
        assert_eq!(call.args, json!({ "path": "src/x.rs" }));
    }

    #[test]
    fn bebok_mcp_calls_map_to_the_native_tool() {
        let bash = call_for(None, "mcp__bebok__bash", json!({ "command": "git status" }));
        assert_eq!(bash.name, "bash");
        assert_eq!(bash.args, json!({ "command": "git status" }));
        assert!(bash.mutating());
        assert_eq!(bash.legacy_name, None);

        let edit = call_for(
            None,
            "mcp__bebok__edit_file",
            json!({ "path": test_path("src/x.rs"), "old_string": "a", "new_string": "b" }),
        );
        assert_eq!(edit.name, "edit_file");
        assert!(edit.mutating());
        assert_eq!(edit.paths, vec!["src/x.rs".to_string()]);

        let search = call_for(
            None,
            "mcp__bebok__code_index_search",
            json!({ "query": "map_call" }),
        );
        assert_eq!(search.name, "code_index_search");
        assert!(search.read_only);
    }

    #[test]
    fn ssh_stays_mutating_through_the_registry_crossing() {
        let run = call_for(
            None,
            "mcp__bebok__ssh",
            json!({ "action": "run", "command": "ls" }),
        );
        assert_eq!(run.name, "ssh");
        assert!(run.mutating(), "ssh run must be gated as mutating");
        let bare = call_for(None, "mcp__bebok__ssh", json!({}));
        assert!(bare.mutating());
    }

    #[test]
    fn backend_adapters_are_selected_by_id_with_a_default_fallback() {
        let grok = adapter_for_backend(Some("grok")).adapt(
            "run_terminal_command",
            &json!({ "command": "ls" }),
            &test_root(),
        );
        assert_eq!(grok.canonical_name, "bash");
        let unknown = adapter_for_backend(Some("nope")).adapt(
            "run_terminal_command",
            &json!({ "command": "ls" }),
            &test_root(),
        );
        assert_eq!(unknown.canonical_name, "run_terminal_command");
        let none = adapter_for_backend(None).adapt("Bash", &json!({}), &test_root());
        assert_eq!(none.canonical_name, "bash");
    }

    use axum::body::Body;
    use axum::http::{Method, Request as HttpRequest, header};
    use tower::ServiceExt as _;

    struct Fixture {
        base: std::path::PathBuf,
        root: std::path::PathBuf,
        state: AppState,
    }

    impl Fixture {
        fn new(tag: &str, rules: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("bebok-cli-hook-{tag}-{}", uuid::Uuid::new_v4()));
            let root = base.join("root");
            std::fs::create_dir_all(&root).unwrap();
            let store = bebok_core::InstanceStore::with_data_dir(base.join("data"));
            bebok_core::config::store::write_delta_at(
                &store.config_db_path(),
                &bebok_core::config::project_scope(&root),
                &serde_json::json!({ "permission": { "rules": serde_json::from_str::<serde_json::Value>(&format!("[{rules}]")).unwrap() } }),
            )
            .unwrap();
            let state = AppState {
                store,
                #[cfg(not(target_os = "android"))]
                ptys: Arc::new(bebok_pty::PtyManager::new()),
                debug: Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
                llm_trace: Arc::new(bebok_core::LlmTrace::new(2)),
                remote_extensions: Arc::new(tokio::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
                command_queue: Arc::new(tokio::sync::Mutex::new(
                    crate::state::CommandRegistry::new(),
                )),
                copilot_logins: Default::default(),
                batches: Arc::new(bebok_core::BatchStore::new()),
            };
            Self { base, root, state }
        }

        fn router(&self) -> axum::Router {
            crate::routes::build_api_router().with_state(self.state.clone())
        }

        async fn session(&self) -> Arc<bebok_core::SessionState> {
            let session = self
                .state
                .store
                .create_session(&self.root.to_string_lossy(), "code", None)
                .await
                .unwrap();
            self.state
                .store
                .get_or_create_instance(session.directory())
                .await
                .unwrap();
            session
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn hook_request(
        session: &str,
        event: &str,
        token: Option<&str>,
        body: &str,
    ) -> HttpRequest<Body> {
        let mut builder = HttpRequest::builder()
            .method(Method::POST)
            .uri(format!("/cli-hook/{session}/{event}"))
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        builder.body(Body::from(body.to_string())).unwrap()
    }

    async fn send(router: axum::Router, req: HttpRequest<Body>) -> (StatusCode, serde_json::Value) {
        let res = router.oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    fn decision(value: &Value) -> &str {
        value["hookSpecificOutput"]["permissionDecision"]
            .as_str()
            .unwrap_or_default()
    }

    fn json_path(path: &std::path::Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    #[tokio::test]
    async fn missing_token_is_401() {
        let fx = Fixture::new("no-token", r#""#);
        let session = fx.session().await;
        let (status, _) = send(
            fx.router(),
            hook_request(
                &session.id().to_string(),
                "pre",
                None,
                r#"{"tool_name":"Read","tool_input":{}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn unknown_token_is_401() {
        let fx = Fixture::new("bad-token", r#""#);
        let session = fx.session().await;
        let (status, _) = send(
            fx.router(),
            hook_request(
                &session.id().to_string(),
                "pre",
                Some("not-a-token"),
                r#"{"tool_name":"Read","tool_input":{}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn token_of_another_session_is_403() {
        let fx = Fixture::new("wrong-session", r#""#);
        let session = fx.session().await;
        let (other_token, _) = TurnTokenStore::global().issue_active("some-other-session");
        let (status, _) = send(
            fx.router(),
            hook_request(
                &session.id().to_string(),
                "pre",
                Some(&other_token),
                r#"{"tool_name":"Read","tool_input":{}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        TurnTokenStore::global().revoke(&other_token);
    }

    #[tokio::test]
    async fn a_revoked_token_is_401() {
        let fx = Fixture::new("revoked", r#""#);
        let session = fx.session().await;
        let (token, _) = TurnTokenStore::global().issue_active(&session.id().to_string());
        TurnTokenStore::global().revoke(&token);
        let (status, _) = send(
            fx.router(),
            hook_request(
                &session.id().to_string(),
                "pre",
                Some(&token),
                r#"{"tool_name":"Read","tool_input":{}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn pre_allows_a_rule_matched_call_and_denies_a_denied_one() {
        let fx = Fixture::new(
            "decide",
            r#"{ "pattern": "cli:Bash(rm *)", "action": "deny" },
               { "pattern": "cli:*", "action": "allow" }"#,
        );
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);

        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"npm run build"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "allow", "{value}");

        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"rm -rf src"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "deny", "{value}");
        TurnTokenStore::global().revoke(&token);
    }

    async fn pre_decision(fx: &Fixture, command: &str) -> String {
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let body = json!({ "tool_name": "Bash", "tool_input": { "command": command } });
        let (status, value) = send(
            fx.router(),
            hook_request(&id, "pre", Some(&token), &body.to_string()),
        )
        .await;
        TurnTokenStore::global().revoke(&token);
        assert_eq!(status, StatusCode::OK);
        decision(&value).to_string()
    }

    #[tokio::test]
    async fn canonical_rules_decide_native_cli_tools() {
        let fx = Fixture::new(
            "canonical",
            r#"{ "pattern": "bash(rm *)", "action": "deny" },
               { "pattern": "bash(*)", "action": "allow" }"#,
        );
        assert_eq!(pre_decision(&fx, "npm run build").await, "allow");
        let fx = Fixture::new(
            "canonical-deny",
            r#"{ "pattern": "bash(rm *)", "action": "deny" },
               { "pattern": "bash(*)", "action": "allow" }"#,
        );
        assert_eq!(pre_decision(&fx, "rm -rf src").await, "deny");
    }

    #[tokio::test]
    async fn legacy_cli_rules_still_apply_as_a_fallback() {
        let fx = Fixture::new(
            "legacy-allow",
            r#"{ "pattern": "cli:Bash(rm *)", "action": "deny" },
               { "pattern": "cli:*", "action": "allow" }"#,
        );
        assert_eq!(pre_decision(&fx, "npm run build").await, "allow");
        let fx = Fixture::new(
            "legacy-deny",
            r#"{ "pattern": "cli:Bash(rm *)", "action": "deny" },
               { "pattern": "cli:*", "action": "allow" }"#,
        );
        assert_eq!(pre_decision(&fx, "rm -rf src").await, "deny");
    }

    #[tokio::test]
    async fn a_canonical_rule_wins_over_a_legacy_one() {
        let fx = Fixture::new(
            "precedence",
            r#"{ "pattern": "bash(npm *)", "action": "deny" },
               { "pattern": "cli:*", "action": "allow" }"#,
        );
        assert_eq!(pre_decision(&fx, "npm run build").await, "deny");
    }

    #[tokio::test]
    async fn pre_without_an_answer_denies_after_the_timeout() {
        let fx = Fixture::new("timeout", r#""#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        // SAFETY: test-only env var; the value only shortens a timeout.
        unsafe { std::env::set_var(PRE_TIMEOUT_ENV, "1") };
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Edit","tool_input":{"file_path":"REPLACED","old_string":"a","new_string":"b"}}"#
                    .replace("REPLACED", &json_path(&fx.root.join("src/x.rs")))
                    .as_str(),
            ),
        )
        .await;
        unsafe { std::env::remove_var(PRE_TIMEOUT_ENV) };
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "deny", "{value}");
        let reason = value["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default();
        assert!(reason.contains("no answer"), "{reason}");
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn pre_snapshots_a_file_before_the_cli_writes_it() {
        let fx = Fixture::new("snapshot", r#"{ "pattern": "cli:*", "action": "allow" }"#);
        let session = fx.session().await;
        let id = session.id().to_string();
        std::fs::create_dir_all(fx.root.join("src")).unwrap();
        std::fs::write(fx.root.join("src/x.rs"), "before\n").unwrap();

        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                &format!(
                    r#"{{"tool_name":"Edit","tool_input":{{"file_path":"{}"}}}}"#,
                    json_path(&fx.root.join("src/x.rs"))
                ),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "allow", "{value}");

        let tracker = Tracker::new(session.directory(), session.disk_dir());
        assert!(
            tracker.tracks("src/x.rs"),
            "pre hook must snapshot the file"
        );
        assert_eq!(tracker.list().len(), 1);
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn post_reports_the_change_the_cli_made() {
        let fx = Fixture::new("post", r#"{ "pattern": "cli:*", "action": "allow" }"#);
        let session = fx.session().await;
        let id = session.id().to_string();
        std::fs::create_dir_all(fx.root.join("src")).unwrap();
        std::fs::write(fx.root.join("src/x.rs"), "before\n").unwrap();
        let path = fx.root.join("src/x.rs");
        let (token, _) = TurnTokenStore::global().issue_active(&id);

        let pre_body = format!(
            r#"{{"tool_name":"Edit","tool_input":{{"file_path":"{}"}}}}"#,
            json_path(&path)
        );
        let (_, value) = send(
            fx.router(),
            hook_request(&id, "pre", Some(&token), &pre_body),
        )
        .await;
        assert_eq!(decision(&value), "allow", "{value}");

        std::fs::write(&path, "before\nafter\n").unwrap();
        let mut events = fx.state.store.bus().subscribe();
        let (status, _) = send(
            fx.router(),
            hook_request(&id, "post", Some(&token), &pre_body),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let tracker = Tracker::new(session.directory(), session.disk_dir());
        let entry = tracker.list().into_iter().next().expect("tracked");
        assert_eq!(entry.path, "src/x.rs");
        assert_eq!(entry.added, 1, "the new line is counted");

        let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .expect("an event arrives")
            .expect("bus open");
        assert_eq!(event.kind, "tool.external");
        assert_eq!(event.properties["toolName"], "Edit");
        assert_eq!(event.properties["source"], "cli-hook");
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn pre_denies_a_test_command_when_the_build_test_policy_is_off() {
        let fx = Fixture::new("buildtest", r#"{ "pattern": "cli:*", "action": "allow" }"#);
        bebok_core::config::store::write_delta_at(
            &fx.state.store.config_db_path(),
            &bebok_core::config::project_scope(&fx.root),
            &serde_json::json!({
                "verify": { "buildTest": "off" },
                "permission": { "rules": [ { "pattern": "cli:*", "action": "allow" } ] }
            }),
        )
        .unwrap();
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"cargo test --workspace"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            decision(&value),
            "deny",
            "an allow rule must not bypass the build & test policy: {value}"
        );
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn stop_closes_the_turn_with_the_change_count() {
        let fx = Fixture::new("stop", r#""#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(&id, "stop", Some(&token), r#"{"hook_event_name":"Stop"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value, json!({}));
        TurnTokenStore::global().revoke(&token);
    }
    #[tokio::test]
    async fn pre_with_valid_token_outside_turn_is_denied() {
        let fx = Fixture::new(
            "inactive-pre",
            r#"{ "pattern": "cli:*", "action": "allow" }"#,
        );
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue(&id);
        assert!(!TurnTokenStore::global().is_active(&token));
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"echo hi"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "deny", "{value}");
        let reason = value["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default();
        assert!(reason.contains("no active turn"), "{reason}");
        TurnTokenStore::global().set_active(&token, true);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"echo hi"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "allow", "{value}");
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn delegate_with_valid_inactive_token_reaches_run_delegate() {
        let fx = Fixture::new(
            "delegate-inactive",
            r#"{ "pattern": "cli:*", "action": "allow" }"#,
        );
        let session = fx
            .state
            .store
            .create_session(&fx.root.to_string_lossy(), "orchestrator", None)
            .await
            .unwrap();
        fx.state
            .store
            .get_or_create_instance(session.directory())
            .await
            .unwrap();
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue(&id);
        assert!(!TurnTokenStore::global().is_active(&token));
        let (status, value) = send(
            fx.router(),
            hook_request(&id, "delegate", Some(&token), r#"{}"#),
        )
        .await;
        assert_ne!(status, StatusCode::UNAUTHORIZED);
        assert_ne!(status, StatusCode::FORBIDDEN);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn pre_after_revoke_session_is_401() {
        let fx = Fixture::new(
            "revoke-session",
            r#"{ "pattern": "cli:*", "action": "allow" }"#,
        );
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        TurnTokenStore::global().revoke_session(&id);
        let (status, _) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"echo hi"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn persistent_token_denied_outside_turn_allowed_inside() {
        let fx = Fixture::new("persistent", r#"{ "pattern": "cli:*", "action": "allow" }"#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_persistent(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"echo hi"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "deny", "{value}");
        TurnTokenStore::global().set_turn_active(&id, true);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"echo hi"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "allow", "{value}");
        TurnTokenStore::global().set_turn_active(&id, false);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"Bash","tool_input":{"command":"echo hi"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "deny", "{value}");
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn tool_runs_ssh_list_in_the_engine() {
        let fx = Fixture::new("tool-ssh-list", r#""#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "tool",
                Some(&token),
                r#"{"name":"ssh","arguments":{"action":"list"}}"#,
            ),
        )
        .await;
        TurnTokenStore::global().revoke(&token);
        assert_eq!(status, StatusCode::OK, "{value}");
        assert!(value["text"].is_string(), "{value}");
    }

    #[test]
    fn aborted_reason_distinguishes_timer_from_turn_abort() {
        let t = Duration::from_secs(7);
        assert!(aborted_reason(true, t).contains("no answer within 7s"));
        assert_eq!(aborted_reason(false, t), "denied: the turn was aborted");
    }

    #[test]
    fn ssh_list_and_close_are_read_only_run_and_connect_are_not() {
        let reg = registry();
        for (action, ro) in [
            ("list", true),
            ("close", true),
            ("run", false),
            ("connect", false),
        ] {
            let call = ToolCall::native("ssh", json!({ "action": action }), &reg);
            assert_eq!(call.read_only, ro, "{action}");
        }
    }

    #[test]
    fn only_mcp_prefixed_ssh_is_deferred_to_the_tool_endpoint() {
        let reg = registry();
        let args = json!({ "action": "run", "command": "ls" });
        assert!(is_deferred_engine_call(&call_for(
            None,
            "mcp__bebok__ssh",
            args.clone()
        )));
        assert!(!is_deferred_engine_call(&ToolCall::native(
            "ssh",
            args.clone(),
            &reg
        )));
        assert!(!is_deferred_engine_call(&call_for(
            None,
            "mcp__bebok__bash",
            json!({ "command": "ls" })
        )));
    }

    #[tokio::test]
    async fn pre_defers_mcp_ssh_without_prompting() {
        // No rules: a gated mutating `ssh run` would Ask and hang.
        let fx = Fixture::new("pre-defer-ssh", r#""#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "pre",
                Some(&token),
                r#"{"tool_name":"mcp__bebok__ssh","tool_input":{"action":"run","command":"ls"}}"#,
            ),
        )
        .await;
        TurnTokenStore::global().revoke(&token);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(decision(&value), "allow", "{value}");
        let reason = value["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default();
        assert!(reason.contains("deferred"), "{reason}");
    }

    #[tokio::test]
    async fn tool_endpoint_enforces_permission_denial() {
        let fx = Fixture::new(
            "tool-denied",
            r#"{ "pattern": "ssh(*)", "action": "deny" }"#,
        );
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        let (status, value) = send(
            fx.router(),
            hook_request(
                &id,
                "tool",
                Some(&token),
                r#"{"name":"ssh","arguments":{"action":"run","command":"ls"}}"#,
            ),
        )
        .await;
        TurnTokenStore::global().revoke(&token);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        assert!(value["error"].is_string(), "{value}");
        assert!(value.get("text").is_none(), "{value}");
    }

    #[tokio::test]
    async fn tool_rejects_names_outside_the_allowlist() {
        let fx = Fixture::new("tool-allowlist", r#""#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue_active(&id);
        for name in ["bash", "write_file", "task", "ask_user"] {
            let body = format!(r#"{{"name":"{name}","arguments":{{}}}}"#);
            let (status, value) =
                send(fx.router(), hook_request(&id, "tool", Some(&token), &body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {value}");
            assert!(
                value["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("cannot be run"),
                "{name}: {value}"
            );
        }
        TurnTokenStore::global().revoke(&token);
    }

    #[tokio::test]
    async fn tool_is_refused_outside_an_active_turn() {
        let fx = Fixture::new("tool-inactive", r#""#);
        let session = fx.session().await;
        let id = session.id().to_string();
        let (token, _) = TurnTokenStore::global().issue(&id);
        let (status, _) = send(
            fx.router(),
            hook_request(
                &id,
                "tool",
                Some(&token),
                r#"{"name":"ssh","arguments":{"action":"list"}}"#,
            ),
        )
        .await;
        TurnTokenStore::global().revoke(&token);
        assert_eq!(status, StatusCode::CONFLICT);
    }
}
