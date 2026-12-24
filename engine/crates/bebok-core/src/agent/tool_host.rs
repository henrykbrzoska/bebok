//! ToolHost: one authorization + output pipeline for every tool call,
//! whether the engine executes it (native) or an external CLI does (the CLI
//! `pre`/`post` hooks).
//!
//! * [`ToolCall`] is the canonical description of one call (Bebok tool name,
//!   normalised args, read-only flag, touched paths, the raw CLI identity and
//!   an optional legacy permission-rule name).
//! * [`authorize`] runs the common gate: build/test policy → `BEFORE_TOOL`
//!   plugin veto → share-collab lock gate → permission gate (alias aware) →
//!   change-tracking snapshots of every mutating path.
//! * [`process_output`] + [`after_tool`] are the common result path
//!   (compress, scrub secrets, cap, CAPTCHA hint; share `after_tool`,
//!   `AFTER_TOOL`, `AFTER_FILE_WRITE`).
//! * [`execute_native`] runs an authorized native call and keeps the
//!   transcript (running / completed / error part, images, persistence).
//!
//! The external path never needs a transcript tool part: the gate's part
//! stamp is best-effort and nothing else touches the transcript.

use std::sync::Arc;

use bebok_tools::ToolRegistry;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::build_test_gate::check_build_test_policy;
use super::exec::{
    ToolOutcome, attach_tool_image, fail_tool, ok_tool_mutation, with_challenge_hint,
};
use super::gate::{GateCtx, resolve_permission_aliased};
use super::observe::{emit_message, emit_part};
use super::preset::Agent;
use crate::config::ResolvedConfig;
use crate::event::EventBus;
use crate::permission::{CompiledLayer, PermissionEngine};
use crate::plugin::{FileWriteHook, Hook, PluginHost, ToolCallHook, ToolResultHook};
use crate::store::SessionState;
use crate::util::{compress_tool_output, now_ms, scrub_secrets, truncate_output};

/// One tool call in the engine's canonical vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// Canonical Bebok tool name (`edit_file`, `bash`, …) or, for a CLI tool
    /// without a native equivalent, the raw CLI name.
    pub name: String,
    /// Normalised arguments (what rules, hooks and plugins see).
    pub args: Value,
    /// Read-only classification (the registry's, for known tools).
    pub read_only: bool,
    /// Project-relative paths the call touches. For native calls: the
    /// `path` argument of change-tracked tools (`write_file`, `append_file`,
    /// `edit_file`), so snapshots behave exactly as before.
    pub paths: Vec<String>,
    /// Name as the caller reported it (= `name` for native calls).
    pub raw_name: String,
    /// Input as the caller reported it (= `args` for native calls).
    pub raw_input: Value,
    /// Older permission-rule name for the same call (`cli:<raw>`); `None`
    /// when it equals the canonical name or does not exist.
    pub legacy_name: Option<String>,
}

impl ToolCall {
    /// A call the model made to a native tool. `read_only` comes from the
    /// registry (`false` for an unknown tool).
    pub fn native(name: &str, args: Value, tools: &ToolRegistry) -> Self {
        let read_only = tools
            .get(name)
            .map(|t| t.is_read_only_for(&args))
            .unwrap_or(false);
        let paths = if crate::change_tracking::is_tracked_tool(name) {
            args.get("path")
                .and_then(Value::as_str)
                .map(|p| vec![p.to_string()])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            name: name.to_string(),
            raw_name: name.to_string(),
            raw_input: args.clone(),
            args,
            read_only,
            paths,
            legacy_name: None,
        }
    }

    /// A call an external CLI made, as translated by its
    /// [`bebok_cli_agents::CliToolAdapter`]. When the canonical tool exists
    /// in `tools`, the registry's `is_read_only_for(args)` is authoritative
    /// (so a raw native `read_file` or `ssh list` is read-only even when the
    /// adapter's metadata is conservative, and a "read-only" claim for a
    /// mutating tool is overruled). Unknown tools keep the adapter's
    /// classification (the adapter marks unknown external tools mutating).
    pub fn from_invocation(inv: bebok_cli_agents::ToolInvocation, tools: &ToolRegistry) -> Self {
        let read_only = match tools.get(&inv.canonical_name) {
            Some(tool) => tool.is_read_only_for(&inv.args),
            None => inv.read_only,
        };
        let legacy_name =
            Some(inv.legacy_name).filter(|l| !l.is_empty() && *l != inv.canonical_name);
        Self {
            name: inv.canonical_name,
            args: inv.args,
            read_only,
            paths: inv.paths,
            raw_name: inv.raw_name,
            raw_input: inv.raw_input,
            legacy_name,
        }
    }

    pub fn mutating(&self) -> bool {
        !self.read_only
    }

    /// The first touched path (used for the `AFTER_FILE_WRITE` hook).
    pub fn primary_path(&self) -> Option<&str> {
        self.paths
            .first()
            .map(String::as_str)
            .or_else(|| self.args.get("path").and_then(Value::as_str))
    }
}

/// Everything ToolHost needs for one call. No provider: the host never
/// talks to the LLM.
pub struct ToolHostCtx<'a> {
    pub state: &'a Arc<SessionState>,
    pub bus: &'a EventBus,
    pub tools: &'a ToolRegistry,
    pub permission: &'a PermissionEngine,
    pub agent: &'a Agent,
    /// The agent's compiled permission layer (`None` = no agent rules).
    pub agent_layer: Option<&'a CompiledLayer>,
    pub abort: &'a CancellationToken,
    pub config: &'a ResolvedConfig,
    /// Transcript message holding the tool part (best-effort for external
    /// calls: when the part does not exist nothing is stamped).
    pub assistant_idx: usize,
    pub tool_output_cap: usize,
}

impl ToolHostCtx<'_> {
    fn gate(&self) -> GateCtx<'_> {
        GateCtx {
            state: self.state,
            bus: self.bus,
            permission: self.permission,
            agent_layer: self.agent_layer,
            tools: self.tools,
            abort: self.abort,
            agent_name: &self.agent.name,
            assistant_idx: self.assistant_idx,
        }
    }
}

/// Result of [`authorize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Authorization {
    Allowed,
    /// Blocked; the message is what the tool result / hook reason says.
    Denied(String),
    /// The turn was aborted while waiting for a decision.
    Aborted,
}

/// The common gate, in order: build/test policy, `BEFORE_TOOL` plugin veto,
/// share-collab lock gate, permission gate (canonical name first, legacy
/// alias as fallback), then change-tracking snapshots of every mutating path
/// (only once the call is allowed, so a denied call leaves no snapshot).
pub async fn authorize(ctx: &ToolHostCtx<'_>, call_id: &str, call: &ToolCall) -> Authorization {
    authorize_with(ctx, call_id, call, false).await
}

/// [`authorize`] with an explicit YOLO switch (`ignore_yolo = true` for
/// share guests).
pub async fn authorize_with(
    ctx: &ToolHostCtx<'_>,
    call_id: &str,
    call: &ToolCall,
    ignore_yolo: bool,
) -> Authorization {
    if let Some(denied) = check_build_test_policy(ctx.config, &call.name, &call.args) {
        return Authorization::Denied(match denied {
            ToolOutcome::Denied(msg) => msg.to_string(),
            _ => "blocked by build-test policy".to_string(),
        });
    }

    let hooks = PluginHost::global();
    if hooks.has_plugins().await {
        let mut payload = ToolCallHook {
            tool: call.name.clone(),
            input: call.args.clone(),
            allowed: true,
        };
        hooks.run_hook(Hook::BEFORE_TOOL, &mut payload).await;
        if !payload.allowed {
            return Authorization::Denied("denied by plugin".to_string());
        }
    }

    if ctx.state.collab_enabled() {
        let cfg = ctx.state.share_config();
        if let Err(refusal) = crate::share::collab::before_tool(
            ctx.bus,
            &cfg,
            ctx.state.directory(),
            &ctx.state.id().to_string(),
            &crate::share::Party::Host,
            &call.name,
            &call.args,
        ) {
            return Authorization::Denied(refusal.to_string());
        }
    }

    match resolve_permission_aliased(
        &ctx.gate(),
        call_id,
        &call.name,
        call.legacy_name.as_deref(),
        &call.args,
        call.read_only,
        ignore_yolo,
    )
    .await
    {
        ToolOutcome::Run => {}
        ToolOutcome::Denied(msg) => return Authorization::Denied(msg.to_string()),
        ToolOutcome::Aborted => return Authorization::Aborted,
    }

    snapshot_paths(ctx, call).await;
    Authorization::Allowed
}

/// Snapshot every path a mutating call touches (first write wins inside the
/// tracker, so repeated snapshots are no-ops).
async fn snapshot_paths(ctx: &ToolHostCtx<'_>, call: &ToolCall) {
    if call.read_only || call.paths.is_empty() {
        return;
    }
    let tracker = crate::change_tracking::Tracker::new(ctx.state.directory(), ctx.state.disk_dir());
    let paths = call.paths.clone();
    let result = tokio::task::spawn_blocking(move || {
        for path in &paths {
            tracker.snapshot_before_write(path)?;
        }
        Ok::<(), String>(())
    })
    .await
    .unwrap_or_else(|e| Err(format!("snapshot task failed: {e}")));
    if let Err(e) = result {
        tracing::warn!("change tracking: {}: {e}", call.name);
    }
}

/// Common output processing: compress, scrub secrets, cap at `cap`, and
/// append the CAPTCHA hand-off hint for network tools.
pub fn process_output(call: &ToolCall, raw: &str, cap: usize) -> String {
    let compressed = compress_tool_output(raw);
    let scrubbed = scrub_secrets(&compressed);
    let text = truncate_output(&scrubbed, cap);
    with_challenge_hint(&call.name, text)
}

/// Common post-execution hooks: share-collab `after_tool` (seen-state for
/// the stale check), `AFTER_TOOL`, and `AFTER_FILE_WRITE` for successful
/// file mutations. `ok` = the call completed (and, for native calls, its
/// transcript part was updated); `text` = the processed output.
pub async fn after_tool(ctx: &ToolHostCtx<'_>, call: &ToolCall, ok: bool, text: &str) {
    if ctx.state.collab_enabled() {
        let cfg = ctx.state.share_config();
        crate::share::collab::after_tool(
            &cfg,
            ctx.state.directory(),
            &crate::share::Party::Host,
            &call.name,
            &call.args,
            ok && !text.trim_start().starts_with("error:"),
        );
    }

    let hooks = PluginHost::global();
    if hooks.has_plugins().await {
        let mut payload = ToolResultHook {
            tool: call.name.clone(),
            ok,
            output: text.to_string(),
        };
        hooks.run_hook(Hook::AFTER_TOOL, &mut payload).await;
    }

    if ok && ok_tool_mutation(&call.name, text) && hooks.has_plugins().await {
        let mut payload = FileWriteHook {
            tool: call.name.clone(),
            path: call.primary_path().map(str::to_string),
            directory: ctx.state.directory().to_string(),
        };
        hooks.run_hook(Hook::AFTER_FILE_WRITE, &mut payload).await;
    }
}

/// Mark a native call's tool part as failed (persist + emit).
pub async fn fail_call(ctx: &ToolHostCtx<'_>, call_id: &str, message: &str) {
    fail_tool(ctx.state, ctx.bus, ctx.assistant_idx, call_id, message).await;
}

/// Execute an already [`authorize`]d native call and keep the transcript:
/// unknown tool → error part; otherwise running → execute → completed (with
/// an optional image part) → after hooks → persist + emit. Returns `false`
/// when the turn was aborted before the tool started (the caller stops).
pub async fn execute_native(ctx: &ToolHostCtx<'_>, call_id: &str, call: &ToolCall) -> bool {
    let Some(tool) = ctx.tools.get(&call.name) else {
        crate::config::record_unknown_tool(std::path::Path::new(ctx.state.directory()), &call.name);
        fail_call(ctx, call_id, &format!("tool not found: {}", call.name)).await;
        return true;
    };

    ctx.state
        .update_tool_state(ctx.assistant_idx, call_id, |m, _| {
            m.mark_tool_running(call_id, now_ms())
        })
        .await;
    ctx.state.persist_message_at(ctx.assistant_idx).await;
    emit_part(
        ctx.bus,
        ctx.state,
        "message.part.updated",
        ctx.assistant_idx,
    )
    .await;

    if ctx.abort.is_cancelled() {
        return false;
    }

    let tool_ctx = bebok_tools::ToolCtx {
        root: ctx.state.directory().into(),
        session_id: ctx.state.id().to_string(),
        abort: ctx.abort.clone(),
    };
    let output = tool.execute(tool_ctx, call.args.clone()).await;
    let text = process_output(call, &output.text, ctx.tool_output_cap);

    let ok = ctx
        .state
        .update_tool_state(ctx.assistant_idx, call_id, |m, name| {
            let ok = m.mark_tool_completed(
                call_id,
                text.clone(),
                name.to_string(),
                output.structured.clone(),
            );
            if ok && let Some(image) = &output.image {
                attach_tool_image(m, call_id, name, &image.media_type, &image.data);
            }
            ok
        })
        .await;
    if !ok {
        tracing::warn!("tool part {call_id} vanished during execution");
    }

    after_tool(ctx, call, ok, &text).await;

    ctx.state.persist_message_at(ctx.assistant_idx).await;
    emit_part(
        ctx.bus,
        ctx.state,
        "message.part.updated",
        ctx.assistant_idx,
    )
    .await;
    emit_message(ctx.bus, ctx.state, "message.updated", ctx.assistant_idx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn registry() -> ToolRegistry {
        ToolRegistry::new(bebok_tools::builtin_tools())
    }

    #[test]
    fn native_call_metadata() {
        let tools = registry();
        let read = ToolCall::native("read_file", json!({ "path": "a.txt" }), &tools);
        assert_eq!(read.name, "read_file");
        assert_eq!(read.raw_name, "read_file");
        assert_eq!(read.raw_input, json!({ "path": "a.txt" }));
        assert!(read.read_only);
        assert!(read.paths.is_empty(), "read_file is not change-tracked");
        assert_eq!(read.legacy_name, None);

        let edit = ToolCall::native("edit_file", json!({ "path": "src/a.rs" }), &tools);
        assert!(edit.mutating());
        assert_eq!(edit.paths, vec!["src/a.rs".to_string()]);
        assert_eq!(edit.primary_path(), Some("src/a.rs"));

        let unknown = ToolCall::native("no_such_tool", json!({}), &tools);
        assert!(!unknown.read_only, "unknown tools are treated as mutating");
    }

    fn invocation(
        canonical: &str,
        read_only: bool,
        legacy: &str,
    ) -> bebok_cli_agents::ToolInvocation {
        bebok_cli_agents::ToolInvocation {
            canonical_name: canonical.to_string(),
            args: json!({ "path": "src/a.rs" }),
            read_only,
            paths: vec!["src/a.rs".to_string()],
            raw_name: "Edit".to_string(),
            raw_input: json!({ "file_path": "/abs/src/a.rs" }),
            legacy_name: legacy.to_string(),
        }
    }

    #[test]
    fn invocation_call_keeps_raw_identity_and_legacy_alias() {
        let tools = registry();
        let call = ToolCall::from_invocation(invocation("edit_file", false, "cli:Edit"), &tools);
        assert_eq!(call.name, "edit_file");
        assert_eq!(call.raw_name, "Edit");
        assert_eq!(call.raw_input, json!({ "file_path": "/abs/src/a.rs" }));
        assert_eq!(call.legacy_name.as_deref(), Some("cli:Edit"));
        assert_eq!(call.paths, vec!["src/a.rs".to_string()]);
        assert!(call.mutating());
    }

    #[test]
    fn invocation_legacy_equal_to_canonical_is_dropped() {
        let tools = registry();
        let call = ToolCall::from_invocation(invocation("edit_file", false, "edit_file"), &tools);
        assert_eq!(call.legacy_name, None);
        let call = ToolCall::from_invocation(invocation("edit_file", false, ""), &tools);
        assert_eq!(call.legacy_name, None);
    }

    #[test]
    fn invocation_read_only_comes_from_the_registry() {
        let tools = registry();
        // Adapter claims read-only but the canonical tool mutates.
        let call = ToolCall::from_invocation(invocation("edit_file", true, "cli:Edit"), &tools);
        assert!(!call.read_only);
        // Both agree on read-only.
        let call = ToolCall::from_invocation(invocation("read_file", true, "cli:Read"), &tools);
        assert!(call.read_only);
        // Conservative adapter metadata: the registry still says read-only.
        let call = ToolCall::from_invocation(invocation("read_file", false, ""), &tools);
        assert!(call.read_only);
        // Arg-dependent classification uses the normalised args.
        let mut ssh = invocation("ssh", false, "");
        ssh.args = json!({ "action": "list" });
        assert!(ToolCall::from_invocation(ssh.clone(), &tools).read_only);
        ssh.args = json!({ "action": "run", "connection": "c", "command": "ls" });
        assert!(!ToolCall::from_invocation(ssh, &tools).read_only);
        // Unknown canonical tool: the adapter's classification stands.
        let call = ToolCall::from_invocation(invocation("cli_only", true, "cli:Glob"), &tools);
        assert!(call.read_only);
        let call = ToolCall::from_invocation(invocation("cli_only", false, "cli:Mcp"), &tools);
        assert!(!call.read_only);
    }

    #[test]
    fn process_output_scrubs_caps_and_hints() {
        let tools = registry();
        let fetch = ToolCall::native("fetch", json!({ "url": "http://x/" }), &tools);
        let hinted = process_output(&fetch, "Please verify you are human", 10_000);
        assert!(hinted.contains("browser_solve_captcha"), "{hinted}");

        let read = ToolCall::native("read_file", json!({ "path": "a" }), &tools);
        let long = "x".repeat(5_000);
        let capped = process_output(&read, &long, 100);
        assert!(capped.len() < long.len(), "output must be capped");
    }
}
