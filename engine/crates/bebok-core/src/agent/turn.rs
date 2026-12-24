use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bebok_llm::{Provider, StreamEvent};
use bebok_tools::ToolRegistry;
use futures::StreamExt;
use futures::future::join_all;
use tokio_util::sync::CancellationToken;

use super::exec::fail_tool;
use super::observe::{emit_message, emit_part, emit_session_running};
use super::preset::Agent;
use super::request::RequestBuilder;
use super::tool_host::{self, Authorization, ToolCall, ToolHostCtx};
use crate::error::Result;
use crate::event::{Event, EventBus};
use crate::llm_trace::{begin_llm_call, complete_llm_call};
use crate::permission::{CompiledLayer, PermissionEngine};
use crate::plugin::{Hook, PluginHost, TurnHook};
use crate::session::{Message, Role};
use crate::store::SessionState;

/// Minimum gap between two streamed snapshots of a growing message.
const STREAM_EMIT_GAP: Duration = Duration::from_millis(100);

/// Orchestrates one full turn (owns everything `run_turn` took as args).
pub struct TurnRunner {
    pub state: Arc<SessionState>,
    pub agent: Agent,
    pub tools: Arc<ToolRegistry>,
    pub provider: Arc<dyn Provider>,
    pub permission: Arc<PermissionEngine>,
    pub bus: EventBus,
    pub abort: CancellationToken,
    pub model: String,
    pub sampling_override: Option<bebok_llm::Sampling>,
}

impl TurnRunner {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<SessionState>,
        agent: Agent,
        tools: Arc<ToolRegistry>,
        provider: Arc<dyn Provider>,
        permission: Arc<PermissionEngine>,
        bus: EventBus,
        abort: CancellationToken,
        model: String,
    ) -> Self {
        Self {
            state,
            agent,
            tools,
            provider,
            permission,
            bus,
            abort,
            model,
            sampling_override: None,
        }
    }

    pub fn with_sampling(mut self, sampling: bebok_llm::Sampling) -> Self {
        self.sampling_override = Some(sampling);
        self
    }

    pub async fn run(self) -> Result<()> {
        let Self {
            state,
            agent,
            tools,
            provider,
            permission,
            bus,
            abort,
            model,
            sampling_override,
        } = self;
        let model_ref = model.as_str();
        let config = state.config_snapshot();
        let hooks = PluginHost::global();

        let agent_layer = if agent.permissions.is_empty() {
            None
        } else {
            Some(CompiledLayer::compile(&agent.permissions))
        };

        state.open_steering();
        let _steer_guard = SteerGuard(Arc::clone(&state));

        loop {
            if abort.is_cancelled() {
                persist_abort_message(&state, &bus, &agent.name, &model).await;
                break;
            }

            for text in state.take_steer() {
                if let Ok(idx) = state.append_user_message(&text).await {
                    emit_message(&bus, &state, "message.updated", idx);
                }
            }

            let sampling = sampling_override
                .clone()
                .unwrap_or_else(|| config.sampling_for(&agent.name));
            let builder = RequestBuilder::new(
                &state,
                &agent,
                &tools,
                model_ref,
                config.max_tokens,
                config.thinking,
            )
            .with_sampling(sampling);
            let mut req = builder.build().await?;
            builder.apply_request_hook(&mut req).await;

            let trace_request: serde_json::Value = serde_json::to_value(&req)
                .unwrap_or_else(|_| serde_json::json!({"_serialize_error": true}));
            let trace_id = begin_llm_call(model.clone(), trace_request);

            bus.publish(
                Event::new("debug.log", state.directory(), &state.id().to_string())
                    .with_properties(serde_json::json!({
                        "source": "llm",
                        "kind": "request",
                        "title": format!("llm {model}"),
                        "detail": format!(
                            "messages={} tools={} system_chars={} max_tokens={} thinking={}",
                            req.messages.len(),
                            req.tools.len(),
                            req.system.chars().count(),
                            req.max_tokens,
                            req.thinking.as_str()
                        ),
                    })),
            );
            let stream_started = stream_with_retry(
                &provider,
                &req,
                RetryPolicy::default(),
                &abort,
                |attempt, err, delay| {
                    bus.publish(
                        Event::new("debug.log", state.directory(), &state.id().to_string())
                            .with_properties(serde_json::json!({
                                "source": "llm",
                                "kind": "retry",
                                "title": format!("llm {model}"),
                                "detail": format!(
                                    "attempt {attempt} failed ({}): retrying in {} ms - {}",
                                    err.kind(),
                                    delay.as_millis(),
                                    err
                                ),
                            })),
                    );
                },
            )
            .await;
            let mut stream = match stream_started {
                Ok(s) => s,
                Err(err) => {
                    complete_llm_call(
                        trace_id,
                        serde_json::json!({ "model": model, "error": err.to_string() }),
                    );

                    crate::config::record_llm_error(
                        Path::new(state.directory()),
                        model_ref,
                        &err.to_string(),
                    );
                    bus.publish(
                        Event::new("debug.log", state.directory(), &state.id().to_string())
                            .with_properties(serde_json::json!({
                                "source": "llm",
                                "kind": "error",
                                "title": format!("llm {model}"),
                                "detail": err.to_string(),
                            })),
                    );
                    return Err(err.into());
                }
            };

            let (assistant_idx, _assistant_id) = {
                let mut messages = state.messages.write().await;
                let msg = Message::assistant_with(&agent.name, &model);
                let id = msg.id;
                messages.push(msg);
                (messages.len() - 1, id)
            };
            state.note_message_index(assistant_idx);

            let mut saw_any = false;
            let mut stream_err: Option<String> = None;
            // Every `message.part.updated` carries the whole message (≈1 MB
            // for a long CLI turn), so text deltas are coalesced: at most one
            // snapshot per `STREAM_EMIT_GAP`, plus a trailing flush.
            let mut next_emit = tokio::time::Instant::now();
            let mut unsent = false;
            loop {
                let next = if unsent {
                    tokio::select! {
                        ev = stream.next() => ev,
                        _ = tokio::time::sleep_until(next_emit) => {
                            emit_part(&bus, &state, "message.part.updated", assistant_idx).await;
                            next_emit = tokio::time::Instant::now() + STREAM_EMIT_GAP;
                            unsent = false;
                            continue;
                        }
                    }
                } else {
                    stream.next().await
                };
                let Some(ev) = next else { break };
                if abort.is_cancelled() {
                    break;
                }
                let ev = match ev {
                    Ok(ev) => ev,
                    Err(err) => {
                        stream_err = Some(err.to_string());
                        break;
                    }
                };
                match ev {
                    StreamEvent::Text(delta) => {
                        saw_any = true;
                        state
                            .append_to_part(assistant_idx, |m| m.append_text(&delta))
                            .await;
                        unsent = true;
                    }
                    StreamEvent::Thinking(delta) => {
                        saw_any = true;
                        state
                            .append_to_part(assistant_idx, |m| m.append_thinking(&delta))
                            .await;
                        unsent = true;
                    }
                    StreamEvent::ToolCall(call) => {
                        saw_any = true;
                        state
                            .append_to_part(assistant_idx, |m| {
                                m.add_tool_call(
                                    call.id.clone(),
                                    call.name.clone(),
                                    call.input.clone(),
                                )
                            })
                            .await;
                        emit_part(&bus, &state, "message.part.updated", assistant_idx).await;
                        unsent = false;
                    }
                    StreamEvent::ExternalTool {
                        id,
                        name,
                        input,
                        output,
                        is_error,
                        source: _,
                    } => {
                        let already = {
                            let msgs = state.messages.read().await;
                            msgs.iter().any(|m| {
                                m.parts.iter().any(|p| match p {
                                    crate::session::Part::Tool { id: pid, .. } => pid == &id,
                                    _ => false,
                                })
                            })
                        };
                        if !already {
                            saw_any = true;
                            state
                                .append_to_part(assistant_idx, |m| {
                                    m.add_external_tool(
                                        id.clone(),
                                        name.clone(),
                                        input.clone(),
                                        output.clone(),
                                        is_error,
                                    )
                                })
                                .await;
                            emit_part(&bus, &state, "message.part.updated", assistant_idx).await;
                            unsent = false;
                        }
                    }
                    StreamEvent::Done(usage) => {
                        let cost = bebok_llm::compute_cost(
                            model_ref,
                            usage.input_tokens,
                            usage.output_tokens,
                            usage.cache_read_input_tokens.unwrap_or(0),
                            usage.cache_creation_input_tokens.unwrap_or(0),
                        )
                        .or(usage.cost);
                        let cache_read = usage.cache_read_input_tokens;
                        let cache_write = usage.cache_creation_input_tokens;
                        state
                            .append_to_part(assistant_idx, |m| {
                                m.set_usage(crate::session::UsageTotals {
                                    input_tokens: usage.input_tokens,
                                    output_tokens: usage.output_tokens,
                                    cost,
                                    cache_read_input_tokens: cache_read,
                                    cache_creation_input_tokens: cache_write,
                                })
                            })
                            .await;
                        state
                            .add_usage(
                                usage.input_tokens,
                                usage.output_tokens,
                                cost,
                                cache_read,
                                cache_write,
                            )
                            .await;
                        let context_used = crate::context::context_used_from_usage(&usage)
                            .unwrap_or_else(|| {
                                crate::context::estimate_chat(&req.messages, &req.system) as u64
                            });
                        state.set_context_used(context_used, &model).await;
                        emit_part(&bus, &state, "message.part.updated", assistant_idx).await;
                        unsent = false;
                        bus.publish(
                            Event::new("debug.log", state.directory(), &state.id().to_string())
                                .with_properties(serde_json::json!({
                                    "source": "llm",
                                    "kind": "response",
                                    "title": format!("llm {model}"),
                                    "detail": format!(
                                        "in={} out={} cache_read={} cache_write={}",
                                        usage.input_tokens,
                                        usage.output_tokens,
                                        cache_read.unwrap_or(0),
                                        cache_write.unwrap_or(0)
                                    ),
                                })),
                        );
                    }
                }
                // No `message.updated` here: clients answer it by re-fetching
                // the whole session. It is sent once, when the message ends.
                if unsent && tokio::time::Instant::now() >= next_emit {
                    emit_part(&bus, &state, "message.part.updated", assistant_idx).await;
                    next_emit = tokio::time::Instant::now() + STREAM_EMIT_GAP;
                    unsent = false;
                }
            }
            if unsent {
                emit_part(&bus, &state, "message.part.updated", assistant_idx).await;
            }

            drop(stream);

            {
                let messages = state.messages.read().await;
                if let Some(err) = stream_err {
                    complete_llm_call(
                        trace_id,
                        serde_json::json!({ "model": model, "error": err }),
                    );
                    bus.publish(
                        Event::new("debug.log", state.directory(), &state.id().to_string())
                            .with_properties(serde_json::json!({
                                "source": "llm",
                                "kind": "error",
                                "title": format!("llm {model}"),
                                "detail": err,
                            })),
                    );
                } else if let Some(assistant_msg) = messages.get(assistant_idx) {
                    complete_llm_call(
                        trace_id,
                        serde_json::json!({
                            "model": model,
                            "message": assistant_msg,
                        }),
                    );
                } else {
                    complete_llm_call(
                        trace_id,
                        serde_json::json!({ "model": model, "error": "no assistant message" }),
                    );
                }
            }

            if abort.is_cancelled() {
                close_open_tool_calls(&state, &bus, assistant_idx, "aborted").await;
                state.persist_message_at(assistant_idx).await;
                persist_abort_message(&state, &bus, &agent.name, &model).await;
                break;
            }

            if !saw_any {
                state.persist_message_at(assistant_idx).await;
                if state.steer_pending_or_close() {
                    continue;
                }
                break;
            }

            state.persist_message_at(assistant_idx).await;
            emit_message(&bus, &state, "message.updated", assistant_idx);

            let pending = {
                let messages = state.messages.read().await;
                messages
                    .get(assistant_idx)
                    .map(|m| m.pending_tool_calls())
                    .unwrap_or_default()
            };

            if pending.is_empty() {
                if state.steer_pending_or_close() {
                    continue;
                }
                break;
            }

            let batches = schedule_tool_calls(pending, &tools, MAX_PARALLEL_TOOL_CALLS);

            let mut stop = false;
            for batch in batches {
                if abort.is_cancelled() {
                    close_open_tool_calls(&state, &bus, assistant_idx, "aborted").await;
                    break;
                }

                let host = ToolHostCtx {
                    state: &state,
                    bus: &bus,
                    tools: &tools,
                    permission: &permission,
                    agent: &agent,
                    agent_layer: agent_layer.as_ref(),
                    abort: &abort,
                    config: &config,
                    assistant_idx,
                    tool_output_cap: config.tool_output_cap,
                };
                let mut runnable: Vec<(String, ToolCall)> = Vec::with_capacity(batch.len());
                for (call_id, tool_name, input) in batch {
                    if abort.is_cancelled() {
                        stop = true;
                        break;
                    }
                    let call = ToolCall::native(&tool_name, input, &tools);
                    match tool_host::authorize(&host, &call_id, &call).await {
                        Authorization::Allowed => runnable.push((call_id, call)),
                        Authorization::Denied(message) => {
                            tool_host::fail_call(&host, &call_id, &message).await;
                        }
                        Authorization::Aborted => {
                            tool_host::fail_call(&host, &call_id, "aborted").await;
                            stop = true;
                            break;
                        }
                    }
                }

                if runnable.len() == 1 {
                    let (call_id, call) = &runnable[0];
                    if !tool_host::execute_native(&host, call_id, call).await {
                        stop = true;
                    }
                } else if !runnable.is_empty() {
                    let results = join_all(
                        runnable
                            .iter()
                            .map(|(id, call)| tool_host::execute_native(&host, id, call)),
                    )
                    .await;
                    if results.iter().any(|kept_going| !kept_going) {
                        stop = true;
                    }
                }

                if stop {
                    break;
                }
            }

            if stop {
                close_open_tool_calls(&state, &bus, assistant_idx, "aborted").await;
            }
        }

        state.touch().await;

        if hooks.has_plugins().await {
            let mut payload = TurnHook {
                ok: !abort.is_cancelled(),
                messages: state.messages_snapshot().await.len(),
            };
            hooks.run_hook(Hook::TURN_END, &mut payload).await;
        }

        emit_session_running(&bus, &state, false);
        Ok(())
    }
}

struct SteerGuard(Arc<SessionState>);

impl Drop for SteerGuard {
    fn drop(&mut self) {
        self.0.close_steering();
    }
}

/// Upper bound on how many tool calls run concurrently inside one batch.
pub const MAX_PARALLEL_TOOL_CALLS: usize = 4;

const MCP_TOOL_PREFIX: &str = "mcp__";

const NEVER_PARALLEL: &[&str] = &["task", "fleet"];

/// One pending tool call: `(call_id, tool_name, input)`.
pub type PendingCall = (String, String, serde_json::Value);

/// Whether one pending call is safe to run concurrently with its neighbours.
///
/// Conservative by design (safety over speed): a call qualifies only when the
/// tool is registered, classifies *this* invocation as read-only
/// ([`bebok_tools::Tool::is_read_only_for`], so `fetch` qualifies for GET but
/// not for POST), is not one of [`NEVER_PARALLEL`], and is not provided by an
/// MCP server — an MCP `readOnlyHint` is self-declared by a third-party process
/// and is not a strong enough guarantee to reorder calls on.
pub fn is_parallel_safe(tools: &ToolRegistry, tool_name: &str, input: &serde_json::Value) -> bool {
    if NEVER_PARALLEL.contains(&tool_name) || tool_name.starts_with(MCP_TOOL_PREFIX) {
        return false;
    }
    tools
        .get(tool_name)
        .map(|t| t.is_read_only_for(input))
        .unwrap_or(false)
}

/// Split one turn's pending tool calls into ordered execution batches.
pub fn schedule_tool_calls(
    pending: Vec<PendingCall>,
    tools: &ToolRegistry,
    max_parallel: usize,
) -> Vec<Vec<PendingCall>> {
    let cap = max_parallel.max(1);
    let mut batches: Vec<Vec<PendingCall>> = Vec::new();
    for call in pending {
        let parallel = cap > 1 && is_parallel_safe(tools, &call.1, &call.2);
        let extend = parallel
            && batches
                .last()
                .is_some_and(|b| b.len() < cap && is_parallel_safe(tools, &b[0].1, &b[0].2));
        if extend {
            batches.last_mut().expect("checked above").push(call);
        } else {
            batches.push(vec![call]);
        }
    }
    batches
}

async fn close_open_tool_calls(
    state: &Arc<SessionState>,
    bus: &EventBus,
    assistant_idx: usize,
    reason: &str,
) {
    let open_ids: Vec<String> = {
        let messages = state.messages.read().await;
        messages
            .get(assistant_idx)
            .map(|m| {
                m.parts
                    .iter()
                    .filter_map(|p| match p {
                        crate::session::Part::Tool { id, state, .. } if !state.is_closed() => {
                            Some(id.clone())
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    for call_id in open_ids {
        fail_tool(state, bus, assistant_idx, &call_id, reason).await;
    }
}

async fn persist_abort_message(
    state: &Arc<SessionState>,
    bus: &EventBus,
    agent_name: &str,
    model: &str,
) {
    let already_marked = {
        let messages = state.messages.read().await;
        messages
            .last()
            .map(|m| m.role == Role::Assistant && m.text_content().contains("[Turn aborted"))
            .unwrap_or(false)
    };
    if already_marked {
        return;
    }

    let idx = {
        let mut messages = state.messages.write().await;
        let mut msg = Message::assistant_with(agent_name, model);
        msg.append_text("[Turn aborted by user]");
        let idx = messages.len();
        messages.push(msg);
        idx
    };
    state.note_message_index(idx);
    state.persist_message_at(idx).await;
    emit_message(bus, state, "message.updated", idx);
}

/// How the turn retries a failed `provider.stream()` call.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    pub fn delay_for(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let exp = self
            .base_delay
            .saturating_mul(1u32 << attempt.saturating_sub(1).min(16))
            .min(self.max_delay);
        let half = exp / 2;
        let jittered = half + Duration::from_nanos(jitter_nanos(half.as_nanos() as u64));
        match retry_after {
            Some(hint) => jittered.max(hint),
            None => jittered,
        }
    }
}

fn jitter_nanos(span: u64) -> u64 {
    if span == 0 {
        return 0;
    }
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
        .unwrap_or(0);
    let mut x = seed | 1;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    x % (span + 1)
}

/// Run `op`, retrying transient provider failures with backoff.
pub async fn with_retry<T, F, Fut, R>(
    policy: RetryPolicy,
    abort: &CancellationToken,
    mut op: F,
    mut on_retry: R,
) -> std::result::Result<T, bebok_llm::LlmError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, bebok_llm::LlmError>>,
    R: FnMut(u32, &bebok_llm::LlmError, Duration),
{
    let attempts = policy.max_attempts.max(1);
    let mut attempt = 1;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) => {
                if attempt >= attempts || !err.is_transient() || abort.is_cancelled() {
                    return Err(err);
                }
                let delay = policy.delay_for(attempt, err.retry_after());
                on_retry(attempt, &err, delay);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = abort.cancelled() => return Err(err),
                }
                attempt += 1;
            }
        }
    }
}

/// Open the provider stream for `req`, retrying transient failures.
pub async fn stream_with_retry<R>(
    provider: &Arc<dyn Provider>,
    req: &bebok_llm::ChatRequest,
    policy: RetryPolicy,
    abort: &CancellationToken,
    on_retry: R,
) -> std::result::Result<
    futures::stream::BoxStream<'static, bebok_llm::StreamResult<bebok_llm::StreamEvent>>,
    bebok_llm::LlmError,
>
where
    R: FnMut(u32, &bebok_llm::LlmError, Duration),
{
    with_retry(
        policy,
        abort,
        || {
            let provider = Arc::clone(provider);
            let req = req.clone();
            async move { provider.stream(req).await }
        },
        on_retry,
    )
    .await
}

/// Compat shim: the old 8-argument entry point delegates to `TurnRunner`.
#[allow(clippy::too_many_arguments)]
pub async fn run_turn(
    state: Arc<SessionState>,
    agent: Agent,
    tools: Arc<ToolRegistry>,
    provider: Arc<dyn Provider>,
    permission: Arc<PermissionEngine>,
    bus: EventBus,
    abort: CancellationToken,
    model: &str,
) -> Result<()> {
    let session_id = state.id().to_string();
    let result = TurnRunner::new(
        state,
        agent,
        tools,
        provider,
        permission,
        bus,
        abort.clone(),
        model.to_string(),
    )
    .run()
    .await;
    if abort.is_cancelled() {
        bebok_tools::browser::close_session(&session_id).await;
    }
    result
}

#[cfg(test)]
mod parallel_tests {
    fn test_db(project: &std::path::Path) -> std::path::PathBuf {
        project.parent().unwrap().join("data").join("bebok.db")
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use async_trait::async_trait;
    use bebok_llm::{ChatRequest, ToolCall, Usage};
    use bebok_tools::{Tool, ToolCtx, ToolOutput, builtin_tools};
    use futures::stream::BoxStream;
    use serde_json::{Value, json};

    use super::*;
    use crate::agent::preset::Agent;
    use crate::store::InstanceStore;

    fn registry() -> ToolRegistry {
        ToolRegistry::new(builtin_tools())
    }

    fn call(id: &str, name: &str, input: Value) -> PendingCall {
        (id.to_string(), name.to_string(), input)
    }

    fn read(id: &str, path: &str) -> PendingCall {
        call(id, "read_file", json!({ "path": path }))
    }

    fn shape(batches: &[Vec<PendingCall>]) -> Vec<Vec<&str>> {
        batches
            .iter()
            .map(|b| b.iter().map(|c| c.0.as_str()).collect())
            .collect()
    }

    #[test]
    fn mutating_calls_stay_sequential_and_in_order() {
        let tools = registry();
        let batches = schedule_tool_calls(
            vec![
                read("r1", "a.txt"),
                read("r2", "b.txt"),
                call(
                    "w1",
                    "write_file",
                    json!({ "path": "a.txt", "content": "x" }),
                ),
                read("r3", "a.txt"),
                call("b1", "bash", json!({ "command": "echo hi" })),
                call("b2", "bash", json!({ "command": "echo ho" })),
                read("r4", "a.txt"),
            ],
            &tools,
            MAX_PARALLEL_TOOL_CALLS,
        );
        assert_eq!(
            shape(&batches),
            vec![
                vec!["r1", "r2"],
                vec!["w1"],
                vec!["r3"],
                vec!["b1"],
                vec!["b2"],
                vec!["r4"],
            ],
            "a write must never be reordered against reads around it"
        );
        let flat: Vec<&str> = batches
            .iter()
            .flat_map(|b| b.iter().map(|c| c.0.as_str()))
            .collect();
        assert_eq!(flat, vec!["r1", "r2", "w1", "r3", "b1", "b2", "r4"]);
    }

    #[test]
    fn batches_are_bounded_by_max_parallel() {
        let tools = registry();
        let pending: Vec<PendingCall> = (0..9).map(|i| read(&format!("r{i}"), "a.txt")).collect();
        let batches = schedule_tool_calls(pending, &tools, 4);
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].len(), 4);
        assert_eq!(batches[1].len(), 4);
        assert_eq!(batches[2].len(), 1);

        let seq = schedule_tool_calls(vec![read("a", "x"), read("b", "y")], &tools, 1);
        assert_eq!(shape(&seq), vec![vec!["a"], vec!["b"]]);
    }

    #[test]
    fn fetch_is_parallel_for_get_but_not_for_post() {
        let tools = registry();
        assert!(is_parallel_safe(
            &tools,
            "fetch",
            &json!({ "url": "http://x" })
        ));
        assert!(!is_parallel_safe(
            &tools,
            "fetch",
            &json!({ "url": "http://x", "method": "POST" })
        ));
    }

    #[test]
    fn doubtful_tools_are_never_parallelised() {
        let tools = registry();
        assert!(!is_parallel_safe(&tools, "no_such_tool", &json!({})));
        assert!(!is_parallel_safe(&tools, "task", &json!({})));
        assert!(!is_parallel_safe(&tools, "fleet", &json!({})));
        assert!(!is_parallel_safe(&tools, "mcp__srv__lookup", &json!({})));

        let batches = schedule_tool_calls(
            vec![
                read("r1", "a.txt"),
                call("m1", "mcp__srv__lookup", json!({})),
                read("r2", "a.txt"),
            ],
            &tools,
            MAX_PARALLEL_TOOL_CALLS,
        );
        assert_eq!(shape(&batches), vec![vec!["r1"], vec!["m1"], vec!["r2"]]);
    }

    struct SlowRead {
        name: &'static str,
        delay: Duration,
        fails: bool,
        live: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for SlowRead {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "slow read-only probe"
        }
        fn parameters_schema(&self) -> Value {
            json!({ "type": "object", "properties": { "path": { "type": "string" } } })
        }
        fn is_read_only(&self) -> bool {
            true
        }
        async fn execute(&self, _ctx: ToolCtx, args: Value) -> ToolOutput {
            let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(live, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            self.live.fetch_sub(1, Ordering::SeqCst);
            let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
            if self.fails {
                ToolOutput::new(format!("error: boom reading {path}"), self.name)
            } else {
                ToolOutput::new(format!("contents of {path}"), self.name)
            }
        }
    }

    struct ScriptProvider {
        calls: AtomicUsize,
        script: Vec<Vec<StreamEvent>>,
    }

    #[async_trait]
    impl Provider for ScriptProvider {
        fn name(&self) -> &str {
            "script"
        }
        async fn stream(
            &self,
            _req: ChatRequest,
        ) -> bebok_llm::StreamResult<BoxStream<'static, bebok_llm::StreamResult<StreamEvent>>>
        {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let group = self.script.get(n).cloned().unwrap_or_else(|| {
                vec![
                    StreamEvent::Text("done".to_string()),
                    StreamEvent::Done(Usage::default()),
                ]
            });
            Ok(Box::pin(futures::stream::iter(
                group.into_iter().map(Ok).collect::<Vec<_>>(),
            )))
        }
    }

    #[tokio::test]
    async fn turn_records_last_call_context_used() {
        let base = std::env::temp_dir().join(format!("bebok-ctx-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        tokio::fs::create_dir_all(&project).await.unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session.append_user_message("hello").await.unwrap();
        assert_eq!(session.meta_snapshot().await.context_used, None);

        let provider: Arc<dyn Provider> = Arc::new(ScriptProvider {
            calls: AtomicUsize::new(0),
            script: vec![vec![
                StreamEvent::Text("hi".to_string()),
                StreamEvent::Done(Usage {
                    input_tokens: 1_200,
                    output_tokens: 10,
                    cost: None,
                    cache_read_input_tokens: Some(40_000),
                    cache_creation_input_tokens: Some(800),
                    context_tokens: None,
                }),
            ]],
        });
        let permission = Arc::new(PermissionEngine::load_at(&test_db(&project), &project));
        session.try_begin_turn();
        run_turn(
            session.clone(),
            Agent::code(),
            Arc::new(registry()),
            provider,
            permission,
            store.bus(),
            CancellationToken::new(),
            "openai/gpt-4.1",
        )
        .await
        .unwrap();

        let meta = session.meta_snapshot().await;
        assert_eq!(meta.context_used, Some(42_000));
        assert_eq!(meta.context_model.as_deref(), Some("openai/gpt-4.1"));
        assert_eq!(
            crate::context::context_window_for(meta.context_model.as_deref()),
            1_048_576
        );
        assert_eq!(meta.usage.input_tokens, 1_200);
        let _ = tokio::fs::remove_dir_all(&base).await;
    }

    #[tokio::test]
    async fn turn_estimates_context_when_provider_omits_usage() {
        let base = std::env::temp_dir().join(format!("bebok-ctx-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        tokio::fs::create_dir_all(&project).await.unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session.append_user_message("hello").await.unwrap();
        let provider: Arc<dyn Provider> = Arc::new(ScriptProvider {
            calls: AtomicUsize::new(0),
            script: vec![vec![
                StreamEvent::Text("hi".to_string()),
                StreamEvent::Done(Usage::default()),
            ]],
        });
        let permission = Arc::new(PermissionEngine::load_at(&test_db(&project), &project));
        session.try_begin_turn();
        run_turn(
            session.clone(),
            Agent::code(),
            Arc::new(registry()),
            provider,
            permission,
            store.bus(),
            CancellationToken::new(),
            "mock/model",
        )
        .await
        .unwrap();
        let meta = session.meta_snapshot().await;
        assert!(meta.context_used.unwrap_or(0) > 0);
        let _ = tokio::fs::remove_dir_all(&base).await;
    }

    #[tokio::test]
    async fn streamed_deltas_are_coalesced_into_few_events() {
        const DELTAS: usize = 200;
        let base = std::env::temp_dir().join(format!("bebok-emit-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        tokio::fs::create_dir_all(&project).await.unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session.append_user_message("hello").await.unwrap();

        let mut script = vec![StreamEvent::Text("x".to_string()); DELTAS];
        script.push(StreamEvent::Done(Usage::default()));
        let provider: Arc<dyn Provider> = Arc::new(ScriptProvider {
            calls: AtomicUsize::new(0),
            script: vec![script],
        });
        let permission = Arc::new(PermissionEngine::load_at(&test_db(&project), &project));
        let bus = EventBus::new(4_096);
        let mut rx = bus.subscribe();
        let started = Instant::now();
        session.try_begin_turn();
        run_turn(
            session.clone(),
            Agent::code(),
            Arc::new(registry()),
            provider,
            permission,
            bus,
            CancellationToken::new(),
            "mock/model",
        )
        .await
        .unwrap();
        let windows = (started.elapsed().as_millis() / STREAM_EMIT_GAP.as_millis()) as usize;

        let (mut parts, mut updated, mut last) = (0, 0, serde_json::Value::Null);
        while let Ok(ev) = rx.try_recv() {
            match ev.kind.as_str() {
                "message.part.updated" => {
                    parts += 1;
                    last = ev.properties;
                }
                "message.updated" => updated += 1,
                _ => {}
            }
        }
        assert_eq!(updated, 1, "one message.updated per finished message");
        assert!(parts <= windows + 3, "{parts} snapshots, {windows} windows");
        assert!(
            last.to_string().contains(&"x".repeat(DELTAS)),
            "the last snapshot must carry the full text"
        );
        let _ = tokio::fs::remove_dir_all(&base).await;
    }

    fn tool_call(id: &str, name: &str, path: &str) -> StreamEvent {
        StreamEvent::ToolCall(ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            input: json!({ "path": path }),
        })
    }

    async fn run_probe_turn(
        tools: Vec<Arc<dyn Tool>>,
        calls: Vec<StreamEvent>,
    ) -> (Duration, Vec<(String, crate::session::ToolState)>) {
        let base = std::env::temp_dir().join(format!("bebok-loop-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        tokio::fs::create_dir_all(&project).await.unwrap();
        crate::config::store::write_delta_at(
            &test_db(&project),
            &crate::config::store::project_scope(&project),
            &serde_json::json!({ "permission": { "rules": [
                { "pattern": "slow_write(*)", "action": "allow" }
            ] } }),
        )
        .unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session
            .append_user_message("read three files")
            .await
            .unwrap();

        let mut first = calls;
        first.push(StreamEvent::Done(Usage::default()));
        let provider: Arc<dyn Provider> = Arc::new(ScriptProvider {
            calls: AtomicUsize::new(0),
            script: vec![first],
        });
        let permission = Arc::new(PermissionEngine::load_at(&test_db(&project), &project));

        let started = Instant::now();
        session.try_begin_turn();
        run_turn(
            session.clone(),
            Agent::code(),
            Arc::new(ToolRegistry::new(tools)),
            provider,
            permission,
            store.bus(),
            CancellationToken::new(),
            "mock/model",
        )
        .await
        .unwrap();
        let elapsed = started.elapsed();

        let messages = session.messages_snapshot().await;
        let parts = messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                crate::session::Part::Tool { id, state, .. } => Some((id.clone(), state.clone())),
                _ => None,
            })
            .collect();
        let _ = tokio::fs::remove_dir_all(&base).await;
        (elapsed, parts)
    }

    #[tokio::test]
    async fn three_read_only_calls_run_concurrently() {
        let live = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let delay = Duration::from_millis(200);
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(SlowRead {
            name: "slow_read",
            delay,
            fails: false,
            live: live.clone(),
            peak: peak.clone(),
        })];

        let (elapsed, parts) = run_probe_turn(
            tools,
            vec![
                tool_call("t1", "slow_read", "a.txt"),
                tool_call("t2", "slow_read", "b.txt"),
                tool_call("t3", "slow_read", "c.txt"),
            ],
        )
        .await;

        assert_eq!(
            peak.load(Ordering::SeqCst),
            3,
            "all three reads must be in flight at once"
        );
        assert_eq!(parts.len(), 3);
        assert!(
            elapsed < Duration::from_secs(10),
            "turn took {elapsed:?}, something stalled"
        );
        for (id, state) in &parts {
            assert!(
                matches!(state, crate::session::ToolState::Completed { .. }),
                "{id} did not complete: {state:?}"
            );
        }
        let ids: Vec<&str> = parts.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "t2", "t3"]);
    }

    #[tokio::test]
    async fn a_failing_call_does_not_abort_its_batch() {
        let live = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mk = |name: &'static str, fails: bool| -> Arc<dyn Tool> {
            Arc::new(SlowRead {
                name,
                delay: Duration::from_millis(300),
                fails,
                live: live.clone(),
                peak: peak.clone(),
            })
        };

        let (_, parts) = run_probe_turn(
            vec![mk("slow_read", false), mk("boom_read", true)],
            vec![
                tool_call("t1", "slow_read", "a.txt"),
                tool_call("t2", "boom_read", "b.txt"),
                tool_call("t3", "slow_read", "c.txt"),
            ],
        )
        .await;

        assert!(
            peak.load(Ordering::SeqCst) >= 2,
            "batch did not overlap at all"
        );
        assert_eq!(parts.len(), 3);
        let ids: Vec<&str> = parts.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "t2", "t3"]);
        for (id, state) in &parts {
            match state {
                crate::session::ToolState::Completed { output, .. } => {
                    if id == "t2" {
                        assert!(output.contains("boom"), "t2 should carry its failure");
                    } else {
                        assert!(output.contains("contents of"), "{id} lost its output");
                    }
                }
                other => panic!("{id} did not complete: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_mutating_call_is_never_overlapped() {
        let live = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mk = |name: &'static str| -> Arc<dyn Tool> {
            Arc::new(SlowRead {
                name,
                delay: Duration::from_millis(50),
                fails: false,
                live: live.clone(),
                peak: peak.clone(),
            })
        };

        struct SlowWrite {
            live: Arc<AtomicUsize>,
            peak: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl Tool for SlowWrite {
            fn name(&self) -> &str {
                "slow_write"
            }
            fn description(&self) -> &str {
                "slow mutating probe"
            }
            fn parameters_schema(&self) -> Value {
                json!({ "type": "object", "properties": { "path": { "type": "string" } } })
            }
            async fn execute(&self, _ctx: ToolCtx, _args: Value) -> ToolOutput {
                let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(live, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                self.live.fetch_sub(1, Ordering::SeqCst);
                ToolOutput::new("written", "slow_write")
            }
        }

        let (_, parts) = run_probe_turn(
            vec![
                mk("slow_read"),
                Arc::new(SlowWrite {
                    live: live.clone(),
                    peak: peak.clone(),
                }),
            ],
            vec![
                tool_call("t1", "slow_read", "a.txt"),
                tool_call("t2", "slow_write", "a.txt"),
                tool_call("t3", "slow_read", "a.txt"),
            ],
        )
        .await;

        assert_eq!(
            peak.load(Ordering::SeqCst),
            1,
            "a write must run alone, and the reads around it must not join it"
        );
        assert_eq!(parts.len(), 3);
    }
}

#[cfg(test)]
mod retry_tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use async_trait::async_trait;
    use bebok_llm::{
        ChatMessage, ChatRequest, LlmError, Provider, Sampling, StreamEvent, StreamResult,
        Thinking, Usage,
    };
    use futures::stream::{self, BoxStream};

    use super::*;

    struct FlakyProvider {
        script: Mutex<Vec<LlmError>>,
        calls: AtomicU32,
    }

    impl FlakyProvider {
        fn new(script: Vec<LlmError>) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(script.into_iter().rev().collect()),
                calls: AtomicU32::new(0),
            })
        }

        fn calls(&self) -> u32 {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Provider for FlakyProvider {
        fn name(&self) -> &str {
            "flaky"
        }

        async fn stream(
            &self,
            _req: ChatRequest,
        ) -> StreamResult<BoxStream<'static, StreamResult<StreamEvent>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(err) = self.script.lock().unwrap().pop() {
                return Err(err);
            }
            let events = vec![
                Ok(StreamEvent::Text("ok".to_string())),
                Ok(StreamEvent::Done(Usage::default())),
            ];
            Ok(Box::pin(stream::iter(events)))
        }
    }

    fn http(status: u16, body: &str, retry_after: Option<u64>) -> LlmError {
        LlmError::Http {
            status,
            body: body.to_string(),
            retry_after,
        }
    }

    fn rate_limited(retry_after: Option<u64>) -> LlmError {
        http(
            429,
            "{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"Rate limit reached\"}}",
            retry_after,
        )
    }

    fn fast_policy(max_attempts: u32) -> RetryPolicy {
        RetryPolicy {
            max_attempts,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(4),
        }
    }

    fn req() -> ChatRequest {
        ChatRequest {
            model: "openai/gpt-4.1".to_string(),
            system: "sys".to_string(),
            messages: vec![ChatMessage::user("hi")],
            tools: Vec::new(),
            max_tokens: 128,
            thinking: Thinking::Off,
            sampling: Sampling::default(),
        }
    }

    async fn collect(stream: BoxStream<'static, StreamResult<StreamEvent>>) -> Vec<StreamEvent> {
        stream
            .filter_map(|ev| async move { ev.ok() })
            .collect()
            .await
    }

    #[tokio::test]
    async fn retries_once_after_a_429_then_succeeds() {
        let provider = FlakyProvider::new(vec![rate_limited(None)]);
        let dyn_provider: Arc<dyn Provider> = provider.clone();
        let abort = CancellationToken::new();
        let mut retries = Vec::new();

        let stream = stream_with_retry(
            &dyn_provider,
            &req(),
            fast_policy(3),
            &abort,
            |attempt, err, delay| retries.push((attempt, err.kind(), delay)),
        )
        .await
        .expect("retry should recover from a single 429");

        assert_eq!(provider.calls(), 2, "one failed call plus one success");
        assert_eq!(retries.len(), 1, "exactly one retry");
        assert_eq!(retries[0].0, 1);
        assert_eq!(retries[0].1, bebok_llm::ProviderErrorKind::RateLimited);

        let events = collect(stream).await;
        assert_eq!(events.len(), 2);
        assert!(matches!(events[1], StreamEvent::Done(_)));
    }

    #[tokio::test]
    async fn does_not_retry_auth_or_model_errors() {
        for err in [
            http(401, "{\"error\":{\"message\":\"invalid api key\"}}", None),
            http(404, "{\"error\":{\"code\":\"model_not_found\"}}", None),
            http(
                400,
                "{\"error\":{\"message\":\"max_tokens too large\"}}",
                None,
            ),
        ] {
            let provider = FlakyProvider::new(vec![err]);
            let dyn_provider: Arc<dyn Provider> = provider.clone();
            let abort = CancellationToken::new();
            let mut retries = 0;
            let out =
                stream_with_retry(&dyn_provider, &req(), fast_policy(3), &abort, |_, _, _| {
                    retries += 1
                })
                .await;
            assert!(out.is_err());
            assert_eq!(provider.calls(), 1, "permanent error must fail fast");
            assert_eq!(retries, 0);
        }
    }

    #[tokio::test]
    async fn gives_up_after_max_attempts() {
        let provider = FlakyProvider::new(vec![
            rate_limited(None),
            rate_limited(None),
            rate_limited(None),
            rate_limited(None),
        ]);
        let dyn_provider: Arc<dyn Provider> = provider.clone();
        let abort = CancellationToken::new();

        let out =
            stream_with_retry(&dyn_provider, &req(), fast_policy(3), &abort, |_, _, _| {}).await;
        let err = match out {
            Ok(_) => panic!("still failing after the budget"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), bebok_llm::ProviderErrorKind::RateLimited);
        assert_eq!(provider.calls(), 3, "max_attempts calls, no more");
    }

    #[tokio::test]
    async fn abort_stops_retrying() {
        let provider = FlakyProvider::new(vec![rate_limited(Some(30))]);
        let dyn_provider: Arc<dyn Provider> = provider.clone();
        let abort = CancellationToken::new();
        abort.cancel();

        let out = stream_with_retry(
            &dyn_provider,
            &req(),
            RetryPolicy::default(),
            &abort,
            |_, _, _| {},
        )
        .await;
        assert!(out.is_err());
        assert_eq!(provider.calls(), 1);
    }

    #[test]
    fn backoff_is_exponential_jittered_and_capped() {
        let policy = RetryPolicy {
            max_attempts: 6,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(1000),
        };
        for (attempt, window_ms) in [(1u32, 100u64), (2, 200), (3, 400), (4, 800)] {
            for _ in 0..50 {
                let d = policy.delay_for(attempt, None).as_millis() as u64;
                assert!(
                    (window_ms / 2..=window_ms).contains(&d),
                    "attempt {attempt}: {d}ms outside [{}, {window_ms}]",
                    window_ms / 2
                );
            }
        }
        for _ in 0..50 {
            let d = policy.delay_for(5, None).as_millis() as u64;
            assert!((500..=1000).contains(&d), "cap not applied: {d}ms");
        }
        assert!(policy.delay_for(u32::MAX, None) <= policy.max_delay);
    }

    #[test]
    fn retry_after_is_a_floor_for_the_backoff() {
        let policy = RetryPolicy {
            max_attempts: 5,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(30),
        };
        let d = policy.delay_for(1, Some(Duration::from_secs(5)));
        assert_eq!(d, Duration::from_secs(5), "provider hint wins when longer");

        let d = policy.delay_for(4, Some(Duration::from_millis(1)));
        assert!(
            d >= Duration::from_millis(400),
            "computed backoff wins when longer: {d:?}"
        );
    }
}
