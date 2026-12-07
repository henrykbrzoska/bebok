//! Permission gate (Strategy): `GateCtx` + `resolve_permission` +
//! `ask_for_permission`.
//!
//! Evaluates one tool call against the permission engine (agent overrides
//! first), the session decision cache, and — for `Ask` — the user decision
//! flow (oneshot, no polling). Fires `permission.asked` /
//! `permission.resolved` / `permission.resolved`-hook events exactly as before.

use crate::event::{Event, EventBus};
use crate::permission::{
    CachedDecision, DecisionKey, Evaluation, PermissionEngine, Verdict, is_mutating,
};
use crate::plugin::{Hook, PermissionAskHook, PermissionHook, PluginHost};
use crate::session::PermissionLevel;
use crate::store::SessionState;
use bebok_tools::ToolRegistry;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use super::exec::ToolOutcome;
use super::observe::emit_part;
use crate::permission::CompiledLayer;

/// Everything the permission gate needs for one tool call.
pub struct GateCtx<'a> {
    pub state: &'a Arc<SessionState>,
    pub bus: &'a EventBus,
    pub permission: &'a PermissionEngine,
    pub agent_layer: Option<&'a CompiledLayer>,
    pub tools: &'a ToolRegistry,
    pub abort: &'a CancellationToken,
    pub agent_name: &'a str,
    pub assistant_idx: usize,
}

/// Evaluate one tool call against the permission engine, falling back to the
/// session decision cache and - for `Ask` - to the user decision flow.
///
/// F7-1: stamps the resolved verdict (`allow`/`ask`/`deny`) and the
/// mutating/dangerous flag onto the tool part *before* returning, so the
/// safety tier is visible over SSE even while the call is still
/// `pending`/`running` - independent of whether it goes on to complete,
/// fail, or (for `ask`) get denied by the user.
///
/// F7-7: also stamps the tool's explicit safety *category* (built-in
/// default table + `tool_safety` config overrides, see
/// `crate::tool_safety`). The category is informational: it is computed
/// next to the verdict but never feeds it.
pub async fn resolve_permission(
    ctx: &GateCtx<'_>,
    call_id: &str,
    tool_name: &str,
    input: &serde_json::Value,
) -> ToolOutcome {
    resolve_permission_with(ctx, call_id, tool_name, input, false).await
}

/// [`resolve_permission`] with an explicit YOLO switch. `ignore_yolo = true`
/// is used for session-sharing guests: the host's YOLO is a trust decision
/// about the host's own agent, so a guest's call still goes through the rules,
/// the defaults and the host's ask popup.
pub async fn resolve_permission_with(
    ctx: &GateCtx<'_>,
    call_id: &str,
    tool_name: &str,
    input: &serde_json::Value,
    ignore_yolo: bool,
) -> ToolOutcome {
    // Per-call classification (`is_read_only_for`): most tools are statically
    // read-only, `fetch` is read-only only for GET/HEAD.
    let read_only = ctx
        .tools
        .get(tool_name)
        .map(|t| t.is_read_only_for(input))
        .unwrap_or(false);
    let evaluation = if ignore_yolo {
        ctx.permission
            .evaluate_ignoring_yolo(ctx.agent_layer, tool_name, input, read_only)
    } else {
        ctx.permission
            .evaluate(ctx.agent_layer, tool_name, input, read_only)
    };
    let mutating = is_mutating(tool_name, read_only);
    let safety = crate::tool_safety::categorize_by_name(
        ctx.tools,
        tool_name,
        &ctx.state.tool_safety_overrides(),
    );
    let permission = match evaluation.verdict {
        Verdict::Allow => PermissionLevel::Allow,
        Verdict::Ask => PermissionLevel::Ask,
        Verdict::Deny => PermissionLevel::Deny,
    };
    let stamped = ctx
        .state
        .update_tool_state(ctx.assistant_idx, call_id, |m, _name| {
            m.set_tool_permission(call_id, permission, mutating, safety)
        })
        .await;
    if stamped {
        emit_part(
            ctx.bus,
            ctx.state,
            "message.part.updated",
            ctx.assistant_idx,
        )
        .await;
    }
    match evaluation.verdict {
        Verdict::Allow => ToolOutcome::Run,
        Verdict::Deny => ToolOutcome::Denied("denied by policy"),
        Verdict::Ask => {
            // Session decision cache: an identical (tool, pattern) is not asked
            // again within this session.
            let key = DecisionKey(tool_name.to_string(), evaluation.pattern.clone());
            match ctx.state.cached_decision(&key).await {
                Some(CachedDecision::Allow) => {
                    fire_permission_hook(tool_name, &evaluation.pattern, "allow").await;
                    ToolOutcome::Run
                }
                Some(CachedDecision::Deny) => {
                    fire_permission_hook(tool_name, &evaluation.pattern, "deny").await;
                    ToolOutcome::Denied("denied by user")
                }
                None => {
                    // Plugin hook: let a dynamic plugin (e.g. `bebok-jev`)
                    // auto-decide before the popup appears. The plugin sees
                    // the tool call on stdin (JSON-lines) and returns
                    // `{"decision": "allow"|"deny"}` or `{"decision": null}`
                    // to fall through to the user popup.
                    let ask_hook = PermissionAskHook {
                        tool: tool_name.to_string(),
                        input: input.clone(),
                        pattern: evaluation.pattern.clone(),
                        agent: ctx.agent_name.to_string(),
                        directory: ctx.state.directory().to_string(),
                        decision: None,
                    };
                    if let Some(decision) =
                        crate::agent::jev_tool::query_jev_plugin(ctx.state, &ask_hook).await
                    {
                        let cached = if decision == "allow" {
                            CachedDecision::Allow
                        } else {
                            CachedDecision::Deny
                        };
                        ctx.state.remember_decision(key, cached).await;
                        fire_permission_hook(tool_name, &evaluation.pattern, &decision).await;
                        return if decision == "allow" {
                            ToolOutcome::Run
                        } else {
                            ToolOutcome::Denied("denied by plugin")
                        };
                    }
                    ask_for_permission(ctx, tool_name, input, &evaluation).await
                }
            }
        }
    }
}

/// The `ask` flow: register a oneshot under a fresh request id, emit
/// `permission.asked`, and wait for the client decision (or the abort token).
pub async fn ask_for_permission(
    ctx: &GateCtx<'_>,
    tool_name: &str,
    input: &serde_json::Value,
    evaluation: &Evaluation,
) -> ToolOutcome {
    let request_id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = tokio::sync::oneshot::channel();
    // F9-5: say *who* is asking. A sub-agent's ask is answered from the
    // parent's chat, so the popup needs the child's name and its parent.
    let meta = ctx.state.meta_snapshot().await;
    let mut properties = serde_json::json!({
        "requestID": request_id,
        "messageIndex": ctx.assistant_idx,
        "toolName": tool_name,
        "agent": ctx.agent_name,
        "input": input.clone(),
        "pattern": evaluation.pattern.clone(),
        "suggestedRule": evaluation.suggested_rule.clone(),
    });
    if let Some(alias) = meta.alias.as_deref() {
        properties["sessionAlias"] = serde_json::json!(alias);
    }
    if let Some((parent, _)) = meta.parent {
        properties["parentSessionID"] = serde_json::json!(parent.to_string());
    }
    ctx.state
        .register_permission_request(&request_id, tx, properties.clone())
        .await;

    ctx.bus.publish(
        Event::new(
            "permission.asked",
            ctx.state.directory(),
            &ctx.state.id().to_string(),
        )
        .with_properties(properties),
    );

    // Wait without polling. The decision endpoint answers the oneshot; the
    // abort token lets the user cancel a pending consent request.
    let answer = tokio::select! {
        biased;
        _ = ctx.abort.cancelled() => None,
        answer = rx => answer.ok(),
    };
    ctx.state.unregister_permission_request(&request_id).await;

    let Some(answer) = answer else {
        return ToolOutcome::Aborted;
    };

    // Remember the decision for the rest of the session.
    let key = DecisionKey(tool_name.to_string(), evaluation.pattern.clone());
    let cached = if answer.allow {
        CachedDecision::Allow
    } else {
        CachedDecision::Deny
    };
    ctx.state.remember_decision(key, cached).await;

    // `always` persists `ask -> allow` for the TOOL (`tool(*)`, or the
    // explicit rule that produced the verdict) to the project config and
    // recompiles the engine's project layer in memory. The engine is shared
    // by every session of the directory, so running and future sub-agent
    // sessions are covered too (F9-5: the old code persisted the exact call
    // string, e.g. `write_file(src/a.ts)`, which never matched the next
    // write and made "always allow" look broken).
    let mut persisted_rule: Option<String> = None;
    if answer.always && answer.allow {
        match ctx.permission.always_allow(&evaluation.suggested_rule) {
            Ok(()) => persisted_rule = Some(evaluation.suggested_rule.clone()),
            Err(e) => tracing::error!(
                "failed to persist always-allow rule for {}: {e}",
                evaluation.suggested_rule
            ),
        }
    }

    ctx.bus.publish(
        Event::new(
            "permission.resolved",
            ctx.state.directory(),
            &ctx.state.id().to_string(),
        )
        .with_properties(serde_json::json!({
            "requestID": request_id,
            "messageIndex": ctx.assistant_idx,
            "toolName": tool_name,
            "agent": ctx.agent_name,
            "pattern": evaluation.pattern.clone(),
            "decision": if answer.allow { "allow" } else { "deny" },
            "always": answer.always,
            "allowed": answer.allow,
            "rule": persisted_rule,
            "scope": persisted_rule.as_ref().map(|_| "project"),
        })),
    );

    fire_permission_hook(
        tool_name,
        &evaluation.pattern,
        if answer.allow { "allow" } else { "deny" },
    )
    .await;

    if answer.allow {
        ToolOutcome::Run
    } else {
        ToolOutcome::Denied("denied by user")
    }
}

/// Fire the `permission.resolved` hook (no-op when no plugin is registered).
pub async fn fire_permission_hook(tool: &str, pattern: &str, decision: &str) {
    let hooks = PluginHost::global();
    if hooks.has_plugins().await {
        let mut payload = PermissionHook {
            tool: tool.to_string(),
            decision: decision.to_string(),
            pattern: pattern.to_string(),
        };
        hooks
            .run_hook(Hook::PERMISSION_RESOLVED, &mut payload)
            .await;
    }
}
