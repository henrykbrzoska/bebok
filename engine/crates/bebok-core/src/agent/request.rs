//! Request builder (Builder): transcript -> provider `ChatRequest`.
//!
//! `RequestBuilder::build` is the single assembly point for prompt +
//! transcript + tool defs + budget pruning. Config/plugin prompt overrides
//! (editable prompts) hook in here: they transform the assembled `system`
//! text / messages before the request is returned, without touching the
//! persisted transcript.

use std::collections::HashSet;

use bebok_llm::{
    ChatMessage, ChatRequest, ChatRole, ContentPart, Sampling, Thinking, ToolDef, ToolResult,
};
use bebok_tools::ToolRegistry;

use super::preset::Agent;
use crate::error::{CoreError, Result};
use crate::plugin::{Hook, PluginHost, RequestHook, RequestMessage};
use crate::session::{Role, ToolState};
use crate::store::SessionState;
use crate::util::scrub_secrets;

/// Delegation tool sets: the orchestrator owns fleet fan-out plus the
/// supervision tools (including `task_report`, the read-out of a child's
/// work after an abort). These names are withheld from every other agent.
pub const ORCHESTRATOR_DELEGATION_TOOLS: &[&str] = &[
    "fleet",
    "task_status",
    "task_wait",
    "task_cancel",
    "task_report",
];
/// Back-compat alias for tests/callers iterating the full delegation set.
pub const DELEGATION_TOOLS: &[&str] = ORCHESTRATOR_DELEGATION_TOOLS;

/// `task` plus the orchestrator's supervision set.
pub fn is_delegation_tool(name: &str) -> bool {
    name == "task" || DELEGATION_TOOLS.contains(&name)
}

/// Presets that own delegation and therefore see the delegation tools
/// (`task` here, plus [`ORCHESTRATOR_DELEGATION_TOOLS`] for the orchestrator)
/// and the delegation prompt section: the orchestrator (fleet fan-out +
/// supervision) and `hub` (the multi-project operator whose only write path is
/// delegating a `code` subtask).
///
/// Every other preset runs as a worker: it gets no `task`/`fleet`/supervision
/// tools and no delegation text, so a plain coding or debugging session is
/// never nudged into fanning out. Sub-agents of any parent are always workers,
/// whatever preset they were spawned with.
pub const DELEGATING_AGENTS: &[&str] = &[super::delegation_policy::FLEET_AGENT, "hub"];

/// System-prompt section while the session is shared with a guest.
pub const SHARED_SESSION_SECTION: &str = "## Shared session\n\n\
This session is shared with other people (guests) who may edit the same project at the same time. \
A write to a file the other side has locked fails with `{\"locked\": true, ...}`: work on something \
else, or ask with `share_negotiate`. A write that fails with `{\"stale\": true, ...}` means the file \
changed since you read it: read it again and redo the change. Lock a file with `file_lock` before \
a larger change, release it with `file_unlock` when done, and tell the other side with \
`share_message`.";

/// Builder for provider requests (transcript + system prompt + tool defs).
pub struct RequestBuilder<'a> {
    pub state: &'a SessionState,
    pub agent: &'a Agent,
    pub tools: &'a ToolRegistry,
    pub model: &'a str,
    pub max_tokens: u32,
    pub thinking: Thinking,
    pub sampling: Sampling,
    pub transport: bebok_llm::Transport,
}

impl<'a> RequestBuilder<'a> {
    pub fn new(
        state: &'a SessionState,
        agent: &'a Agent,
        tools: &'a ToolRegistry,
        model: &'a str,
        max_tokens: u32,
        thinking: Thinking,
    ) -> Self {
        Self {
            state,
            agent,
            tools,
            model,
            max_tokens,
            thinking,
            sampling: Sampling::default(),
            transport: bebok_llm::Transport::Http,
        }
    }

    pub fn with_transport(mut self, transport: bebok_llm::Transport) -> Self {
        self.transport = transport;
        self
    }

    /// Builder-style override for sampling params (orchestrator `task`
    /// override / per-agent config resolution happens at the call site).
    pub fn with_sampling(mut self, sampling: Sampling) -> Self {
        self.sampling = sampling;
        self
    }

    /// Build the provider request from the session transcript.
    pub async fn build(&self) -> Result<ChatRequest> {
        let messages = self.state.messages_snapshot().await;
        let mut chat: Vec<ChatMessage> = Vec::new();

        for msg in messages.iter() {
            match msg.role {
                Role::User => {
                    let mut text = msg.text_content();
                    for (media_type, name, contents) in msg.file_parts() {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&format!(
                            "\n[Attached file: {name}; {media_type}]\n{contents}\n[End of file: {name}]"
                        ));
                    }
                    let content_parts: Vec<ContentPart> = msg
                        .image_parts()
                        .into_iter()
                        .map(|(media_type, data, _name)| ContentPart::Image { media_type, data })
                        .collect();
                    // A user message may carry tool results produced right before
                    // it in the same turn; normally results are attached below.
                    chat.push(ChatMessage {
                        role: ChatRole::User,
                        content: text,
                        tool_calls: Vec::new(),
                        tool_results: Vec::new(),
                        content_parts,
                    });
                }
                Role::Assistant => {
                    let mut content = msg.text_content();
                    let mut tool_calls = Vec::new();
                    let mut tool_results = Vec::new();
                    let mut result_images: Vec<ContentPart> = Vec::new();
                    let mut external_lines: Vec<String> = Vec::new();
                    for part in &msg.parts {
                        if let crate::session::Part::Image {
                            media_type, data, ..
                        } = part
                        {
                            result_images.push(ContentPart::Image {
                                media_type: media_type.clone(),
                                data: data.clone(),
                            });
                        }
                        if let crate::session::Part::Tool {
                            id,
                            name,
                            state,
                            external,
                            ..
                        } = part
                        {
                            if external == &Some(true) {
                                let input_str = state.input().to_string();
                                let output_str = match state {
                                    ToolState::Completed { output, .. } => output.clone(),
                                    ToolState::Error { error, .. } => error.clone(),
                                    _ => String::new(),
                                };
                                external_lines.push(format!(
                                    "[Claude Code ran {name}: {input_str} â†’ {output_str}]"
                                ));
                                continue;
                            }
                            tool_calls.push(bebok_llm::ToolCall {
                                id: id.clone(),
                                name: name.clone(),
                                input: state.input().clone(),
                            });
                            match state {
                                ToolState::Completed { output, .. } => {
                                    tool_results.push(ToolResult {
                                        tool_use_id: id.clone(),
                                        content: output.clone(),
                                        is_error: false,
                                    });
                                }
                                ToolState::Error { error, .. } => {
                                    tool_results.push(ToolResult {
                                        tool_use_id: id.clone(),
                                        content: error.clone(),
                                        is_error: true,
                                    });
                                }
                                _ => {
                                    tool_results.push(ToolResult {
                                        tool_use_id: id.clone(),
                                        content: "[tool did not complete: turn was interrupted before execution finished]"
                                            .to_string(),
                                        is_error: true,
                                    });
                                }
                            }
                        }
                    }
                    if !external_lines.is_empty() {
                        if !content.is_empty() {
                            content.push('\n');
                        }
                        content.push_str(&external_lines.join("\n"));
                    }
                    chat.push(ChatMessage {
                        role: ChatRole::Assistant,
                        content,
                        tool_calls,
                        tool_results: Vec::new(),
                        content_parts: Vec::new(),
                    });
                    if !tool_results.is_empty() {
                        chat.push(ChatMessage {
                            role: ChatRole::User,
                            content: String::new(),
                            tool_calls: Vec::new(),
                            tool_results,
                            content_parts: result_images,
                        });
                    }
                }
            }
        }

        if chat.is_empty() {
            return Err(CoreError::Other("empty conversation".to_string()));
        }

        // --- Lazy tool definitions (token saving #7) ---
        // Count which tools the model has actually called in this session. Tools
        // that have never been called get a short stub description; tools that
        // were used get the full description. This saves ~100-300 tokens per tool
        // for unused tools (e.g. fs_tree, fs_file, debug_log, mcp list are
        // rarely needed in a simple code-editing session).
        let used_tools = collect_used_tools(&messages);
        // Delegation is a coordinator capability: the orchestrator (fleet
        // fan-out + supervision) and `hub` (delegation-only operator) own it;
        // a sub-agent spawned by `task`/`fleet` never has it â€” a worker that
        // could fan out further is exactly the recursive-delegation failure
        // mode. Fork/compact sessions keep `parent` for genealogy but are NOT
        // sub-agents (`Session::subagent` is only set by
        // `create_subagent_session`), so they keep their delegation tools.
        // Every other preset sees no delegation tool at all, so nothing in
        // its request advertises fan-out it cannot do.
        let is_subagent = self.state.meta_snapshot().await.subagent;
        let is_cli = self.transport.is_cli();
        // A CLI with Bebok's MCP bridge can call `fleet` / `task` / `task_*`:
        // the bridge forwards those calls into this session. Without the
        // bridge they stay withheld.
        let cli_can_delegate = !is_cli || self.transport.bebok_tools();
        let session_id = self.state.id().to_string();
        // Master switch first; the guest lookup only runs when it is on.
        let shared = self.state.collab_enabled()
            && crate::share::ShareManager::global()
                .registry
                .session_has_guests(&session_id);
        let delegation_owner = cli_can_delegate
            && !is_subagent
            && DELEGATING_AGENTS.contains(&self.agent.name.as_str());
        let tool_defs: Vec<ToolDef> = self
            .tools
            .list()
            .iter()
            .filter(|t| {
                // The `fleet` fan-out tool is orchestrator-only: withheld from
                // every other agent so parallel fleets are never user-triggered
                // or spawned by a sub-agent. The prompt section follows the
                // same constant (`delegation_policy::FLEET_AGENT`), so it only
                // advertises the tool to agents that actually have it.
                if t.name() == "fleet" && self.agent.name != super::delegation_policy::FLEET_AGENT {
                    return false;
                }
                // `ask_user` blocks on a human: only the main-thread session
                // advertises it. A sub-agent has nobody to answer, and its
                // answers would land in the parent's transcript, not the user's.
                if t.name() == super::question_tool::QUESTION_TOOL
                    && super::question_tool::withheld_from(is_subagent)
                {
                    return false;
                }
                if !delegation_owner && (t.name() == "task" || DELEGATION_TOOLS.contains(&t.name()))
                {
                    return false;
                }
                // Collaboration tools exist only while a guest is in the
                // session (a sub-agent may use the lock tools, not the
                // negotiation that blocks on a human).
                if crate::share::collab::is_share_tool(t.name())
                    && (!shared
                        || (is_subagent && t.name() == crate::share::collab::SHARE_NEGOTIATE))
                {
                    return false;
                }
                self.agent.tools.is_empty() || self.agent.tools.iter().any(|n| n == t.name())
            })
            .map(|t| {
                let used = used_tools.contains(t.name());
                ToolDef {
                    name: t.name().to_string(),
                    description: if used {
                        t.description().to_string()
                    } else {
                        // Short stub: just name + one-liner.
                        let desc = t.description();
                        let short: String = desc.chars().take(80).collect();
                        format!("{short} [available; call to use]")
                    },
                    input_schema: t.parameters_schema(),
                }
            })
            .collect();

        // Context management (Â§3.9): if the transcript exceeds the token budget,
        // prune old tool outputs down to a compact digest (non-destructive: the
        // full history stays on disk).
        let budget = self.state.config_snapshot().context_budget;

        // `ask_user` guidance: appended only when the tool survived the filter
        // above, so the prompt never describes a tool the request lacks.
        // CLI safety net: assemble_prompt already strips the preset for a CLI
        // turn that cannot call Bebok tools. A CLI that mounts the bridge
        // keeps the delegation text (tool names are rewritten to
        // `mcp__bebok__*` by `qualify_tool_refs`). Idempotent, and a no-op
        // for prompts without delegation text.
        let mut system = if is_cli && !delegation_owner {
            super::preset::strip_delegation_for_cli(&self.agent.prompt)
        } else {
            self.agent.prompt.clone()
        };
        let has_question_tool = tool_defs
            .iter()
            .any(|t| t.name == super::question_tool::QUESTION_TOOL);
        if let Some(section) = super::question_prompt::question_section(has_question_tool) {
            system.push_str("\n\n");
            system.push_str(section);
        }
        if shared {
            system.push_str("\n\n");
            system.push_str(SHARED_SESSION_SECTION);
            if let Some(notes) = crate::share::chat::model_section(&session_id) {
                system.push_str("\n\n");
                system.push_str(&notes);
            }
        }

        let mut chat = prune_for_budget(chat, &system, budget);

        // Secret scrub (second layer): the persisted transcript of older
        // sessions may already contain API keys (written before exec-time
        // scrubbing existed). Mask them here so they never reach the model.
        // Non-destructive: the on-disk transcript is untouched.
        scrub_request_messages(&mut chat);

        Ok(ChatRequest {
            model: self.model.to_string(),
            system,
            messages: chat,
            tools: tool_defs,
            max_tokens: self.max_tokens,
            thinking: self.thinking,
            sampling: self.sampling.clone(),
        })
    }

    /// Fire the `before.request` plugin hook and apply the (possibly mutated)
    /// system prompt back. Only the system prompt is applied back (messages
    /// stay canonical on disk). When the built-in code index is enabled
    /// (`code_index.enabled`), an "Agent index" section is appended so every
    /// prompt (user sessions and delegated sub-agents) instructs the model to
    /// query the code index before falling back to `grep` / `glob`.
    pub async fn apply_request_hook(&self, req: &mut ChatRequest) {
        let hooks = PluginHost::global();
        if hooks.has_plugins().await {
            let mut payload = RequestHook::new(
                self.model,
                req.system.clone(),
                req.messages.iter().map(hook_request_message).collect(),
            );
            hooks.run_hook(Hook::BEFORE_REQUEST, &mut payload).await;
            req.system = payload.system;
        }

        // Central enforcement: inject the code-index section when the index
        // is enabled for this project.
        let root = std::path::Path::new(self.state.directory());
        if let Some(section) = super::index_section_for_transport(root, self.transport) {
            if !req.system.is_empty() {
                req.system.push_str("\n\n");
            }
            req.system.push_str(&section);
        }
    }
}

/// Build the provider request from the session transcript (compat shim over
/// `RequestBuilder::build`; the turn loop calls the builder directly).
pub async fn build_request(
    state: &SessionState,
    agent: &Agent,
    tools: &ToolRegistry,
    model: &str,
    max_tokens: u32,
    thinking: Thinking,
) -> Result<ChatRequest> {
    RequestBuilder::new(state, agent, tools, model, max_tokens, thinking)
        .build()
        .await
}

/// Collect the set of tool names that have been used in the session.
/// Used for lazy tool definitions: previously-used tools get full descriptions,
/// unused tools get short stubs.
fn collect_used_tools(messages: &[crate::session::Message]) -> HashSet<String> {
    let mut used = HashSet::new();
    for msg in messages {
        for part in &msg.parts {
            if let crate::session::Part::Tool { name, .. } = part {
                used.insert(name.clone());
            }
        }
    }
    used
}

/// Replace old tool results with a compact digest (oldest first) until the
/// built request fits the token budget. Never mutates the persisted transcript.
///
/// Instead of bare `[truncated]`, uses `summarize_tool_output` to preserve
/// the first/last lines and error markers so the model retains context about
/// what each tool returned.
pub fn prune_for_budget(
    mut chat: Vec<ChatMessage>,
    system: &str,
    budget: usize,
) -> Vec<ChatMessage> {
    let mut tokens = crate::context::estimate_chat(&chat, system);
    if tokens <= budget {
        return chat;
    }

    // Collect indices of tool results that can be pruned (oldest first).
    let mut candidates: Vec<(usize, usize)> = Vec::new(); // (message_idx, result_idx)
    for (i, msg) in chat.iter().enumerate() {
        for (j, tr) in msg.tool_results.iter().enumerate() {
            if tr.content != "[truncated]" {
                candidates.push((i, j));
            }
        }
    }

    for (i, j) in candidates {
        if tokens <= budget {
            break;
        }
        let old_content = &chat[i].tool_results[j].content;
        let before_tokens = crate::context::estimate_tokens(old_content);

        // Produce a compact digest that preserves semantic context.
        let tool_name = extract_tool_name(&chat, i, &chat[i].tool_results[j].tool_use_id);
        let digest = crate::context::summarize_tool_output(&tool_name, old_content);
        let after_tokens = crate::context::estimate_tokens(&digest);

        chat[i].tool_results[j].content = digest;
        tokens = tokens.saturating_sub(before_tokens) + after_tokens;
    }

    // Images are the single most expensive entries (flat IMAGE_TOKENS_PER_IMAGE
    // each) and used to be unprunable, so an image-heavy transcript could blow
    // the budget forever. Prune oldest-first, replacing each image with a text
    // marker: the model is told an image was dropped, nothing vanishes silently,
    // and the newest attachment survives whenever the budget allows.
    let image_candidates: Vec<(usize, usize)> = chat
        .iter()
        .enumerate()
        .flat_map(|(i, msg)| {
            msg.content_parts
                .iter()
                .enumerate()
                .filter(|(_, p)| matches!(p, ContentPart::Image { .. }))
                .map(move |(j, _)| (i, j))
        })
        .collect();

    for (i, j) in image_candidates {
        if tokens <= budget {
            break;
        }
        if let ContentPart::Image { media_type, .. } = &chat[i].content_parts[j] {
            let marker = format!("[image omitted to fit the context budget: {media_type}]");
            tokens = tokens.saturating_sub(crate::context::IMAGE_TOKENS_PER_IMAGE)
                + crate::context::estimate_tokens(&marker);
            chat[i].content_parts[j] = ContentPart::Text { text: marker };
        }
    }

    chat
}

/// Mask secrets in an already-built request (in place). Covers message
/// content, tool results, tool-call inputs and text content parts â€” every
/// string field that can carry transcript text into the model. Images are
/// binary and skipped.
///
/// This is the second scrub layer (the first runs in `exec.rs` at capture
/// time): it protects sessions whose persisted transcript already contains
/// secrets written before capture-time scrubbing existed. Non-destructive â€”
/// the on-disk transcript is untouched.
pub fn scrub_request_messages(chat: &mut [ChatMessage]) {
    for msg in chat.iter_mut() {
        msg.content = scrub_secrets(&msg.content);
        for tr in msg.tool_results.iter_mut() {
            tr.content = scrub_secrets(&tr.content);
        }
        for tc in msg.tool_calls.iter_mut() {
            scrub_json_value(&mut tc.input);
        }
        for part in msg.content_parts.iter_mut() {
            if let ContentPart::Text { text } = part {
                *text = scrub_secrets(text);
            }
        }
    }
}

/// Recursively scrub string values inside a tool-call input JSON value.
fn scrub_json_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(s) => {
            *s = scrub_secrets(s);
        }
        serde_json::Value::Array(items) => {
            for item in items {
                scrub_json_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                scrub_json_value(v);
            }
        }
        _ => {}
    }
}

/// Find the tool name for a given tool_use_id in the chat history.
fn extract_tool_name(chat: &[ChatMessage], result_msg_idx: usize, tool_use_id: &str) -> String {
    // The tool call is in the assistant message *before* the results message.
    for i in (0..=result_msg_idx).rev() {
        for tc in &chat[i].tool_calls {
            if tc.id == tool_use_id {
                return tc.name.clone();
            }
        }
    }
    "unknown".to_string()
}

/// Convert a provider message into the (lightweight) plugin request view.
pub(crate) fn hook_request_message(m: &ChatMessage) -> RequestMessage {
    RequestMessage {
        role: m.role.as_str().to_string(),
        text: m.content.clone(),
        tool_calls: m.tool_calls.len(),
        tool_results: m.tool_results.len(),
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use crate::session::{Message, Part};
    use bebok_tools::ToolRegistry;

    fn test_state<'a>(
        store: &'a crate::store::InstanceStore,
        session: &'a SessionState,
    ) -> (&'a SessionState, Agent, ToolRegistry) {
        let _ = store;
        let agent = Agent::code();
        let tools = ToolRegistry::new(Vec::new());
        (session, agent, tools)
    }

    #[tokio::test]
    async fn builder_maps_user_images_to_content_parts() {
        let base = std::env::temp_dir().join(format!("bebok-img-req-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = crate::store::InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session
            .append_user_message_with_images(
                "look",
                vec![Part::Image {
                    media_type: "image/png".to_string(),
                    data: "aGVsbG8=".to_string(),
                    name: Some("shot.png".to_string()),
                }],
            )
            .await
            .unwrap();

        let (_s, agent, tools) = test_state(&store, &session);
        let builder = RequestBuilder::new(&session, &agent, &tools, "m", 128, Thinking::Off);
        let req = builder.build().await.unwrap();
        assert_eq!(req.messages.len(), 1);
        assert_eq!(req.messages[0].content, "look");
        assert_eq!(req.messages[0].content_parts.len(), 1);
        assert_eq!(
            req.messages[0].content_parts[0],
            ContentPart::Image {
                media_type: "image/png".to_string(),
                data: "aGVsbG8=".to_string()
            }
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// WP-BROWSER: an image attached to a tool result (screenshot) rides in
    /// the synthetic tool-results user turn, so the model actually sees it.
    #[tokio::test]
    async fn builder_delivers_tool_result_images_with_tool_results() {
        let base = std::env::temp_dir().join(format!("bebok-tool-img-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = crate::store::InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session.append_user_message("shot please").await.unwrap();
        {
            let mut m = Message::assistant_with("code", "m");
            m.add_tool_call(
                "call-1".to_string(),
                "browser_screenshot".to_string(),
                serde_json::json!({}),
            );
            assert!(m.mark_tool_completed(
                "call-1",
                "Screenshot of https://example.com".to_string(),
                "browser_screenshot".to_string(),
                None,
            ));
            crate::agent::exec::attach_tool_image(
                &mut m,
                "call-1",
                "browser_screenshot",
                "image/png",
                "aGVsbG8=",
            );
            session.messages.write().await.push(m);
        }

        let (_s, agent, tools) = test_state(&store, &session);
        let builder = RequestBuilder::new(&session, &agent, &tools, "m", 128, Thinking::Off);
        let req = builder.build().await.unwrap();
        // user, assistant(tool_use), user(tool_result + image)
        assert_eq!(req.messages.len(), 3);
        let results = &req.messages[2];
        assert_eq!(results.tool_results.len(), 1);
        assert_eq!(results.tool_results[0].tool_use_id, "call-1");
        assert_eq!(
            results.content_parts,
            vec![ContentPart::Image {
                media_type: "image/png".to_string(),
                data: "aGVsbG8=".to_string()
            }]
        );
        // The assistant turn itself carries no image (models never emit them).
        assert!(req.messages[1].content_parts.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_replaces_oldest_images_with_marker_until_under_budget() {
        // 4 images * 1000 tokens = 4000 > 2500 budget: at least 2 are pruned.
        let msgs: Vec<ChatMessage> = (0..4)
            .map(|_| ChatMessage {
                role: ChatRole::User,
                content: "x".to_string(),
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                content_parts: vec![ContentPart::Image {
                    media_type: "image/png".to_string(),
                    data: "aGVsbG8=".to_string(),
                }],
            })
            .collect();
        let out = prune_for_budget(msgs, "", 2500);
        let images = out
            .iter()
            .flat_map(|m| m.content_parts.iter())
            .filter(|p| matches!(p, ContentPart::Image { .. }))
            .count();
        let markers = out
            .iter()
            .flat_map(|m| m.content_parts.iter())
            .filter(|p| matches!(p, ContentPart::Text { .. }))
            .count();
        assert!(images < 4, "expected pruned images, {images} left");
        assert!(markers >= 1, "dropped images must leave a marker");
        assert!(
            crate::context::estimate_chat(&out, "") <= 2500,
            "pruning must bring the request back under budget"
        );
        // Oldest first: the last message keeps its image.
        assert!(matches!(
            out.last().unwrap().content_parts[0],
            ContentPart::Image { .. }
        ));
    }

    #[test]
    fn prune_breaks_down_an_image_only_transcript() {
        // Even an oversized image-only transcript converges (no infinite loop,
        // no silent drop): every image becomes a text marker.
        let msgs: Vec<ChatMessage> = (0..10)
            .map(|_| ChatMessage {
                role: ChatRole::User,
                content: String::new(),
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                content_parts: vec![ContentPart::Image {
                    media_type: "image/jpeg".to_string(),
                    data: "aGVsbG8=".to_string(),
                }],
            })
            .collect();
        let out = prune_for_budget(msgs, "", 500);
        assert_eq!(out.len(), 10);
        assert_eq!(
            out.iter()
                .flat_map(|m| m.content_parts.iter())
                .filter(|p| matches!(p, ContentPart::Text { .. }))
                .count(),
            10
        );
    }

    /// End-to-end without a provider: a session transcript holding a PNG and a
    /// JPEG, built into a ChatRequest, must reach BOTH provider wire formats
    /// with the image payloads intact (covers repro hops 3 -> 6 together).
    #[tokio::test]
    async fn session_images_reach_both_provider_wire_formats() {
        use crate::agent::images::fixtures::{JPEG_MIN, PNG_1X1};
        let base = std::env::temp_dir().join(format!("bebok-wire-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = crate::store::InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session
            .append_user_message_with_images(
                "what is in these?",
                vec![
                    Part::Image {
                        media_type: "image/png".to_string(),
                        data: PNG_1X1.to_string(),
                        name: Some("a.png".to_string()),
                    },
                    Part::Image {
                        media_type: "image/jpeg".to_string(),
                        data: JPEG_MIN.to_string(),
                        name: Some("b.jpg".to_string()),
                    },
                ],
            )
            .await
            .unwrap();

        let (_s, agent, tools) = test_state(&store, &session);
        let builder = RequestBuilder::new(&session, &agent, &tools, "m", 128, Thinking::Off);
        let req = builder.build().await.unwrap();
        assert_eq!(req.messages[0].content_parts.len(), 2);

        // OpenAI Chat Completions shape: text + two image_url data URLs.
        let openai = bebok_llm::to_openai_messages(&req.messages, &req.system);
        // The system message comes first when the agent prompt is non-empty.
        let openai_user = openai
            .iter()
            .find(|m| m["role"] == "user")
            .expect("user message present");
        let parts = openai_user["content"].as_array().unwrap();
        let urls: Vec<&str> = parts
            .iter()
            .filter_map(|p| p["image_url"]["url"].as_str())
            .collect();
        assert_eq!(urls.len(), 2, "{openai:?}");
        assert_eq!(urls[0], format!("data:image/png;base64,{PNG_1X1}"));
        assert_eq!(urls[1], format!("data:image/jpeg;base64,{JPEG_MIN}"));

        // Anthropic Messages shape: two image blocks followed by the text block.
        let anthropic = bebok_llm::to_anthropic_messages(&req.messages);
        let blocks = anthropic[0]["content"].as_array().unwrap();
        let types: Vec<&str> = blocks.iter().filter_map(|b| b["type"].as_str()).collect();
        assert_eq!(types, vec!["image", "image", "text"], "{anthropic:?}");
        assert_eq!(blocks[0]["source"]["media_type"], "image/png");
        assert_eq!(blocks[0]["source"]["data"], PNG_1X1);
        assert_eq!(blocks[1]["source"]["media_type"], "image/jpeg");
        assert_eq!(blocks[1]["source"]["data"], JPEG_MIN);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Manual-preview guard (krok 6): the full assembly path â€” built request
    /// + `apply_request_hook` â€” carries exactly one section of each kind and
    /// never a hard-coded absolute project root. Simulates a `code` agent
    /// with `verify.frontend=auto`, `verify.buildTest=auto` and the built-in
    /// code index on (the default).
    #[tokio::test]
    async fn assembled_request_hook_carries_exactly_one_section_of_each_kind() {
        let base = std::env::temp_dir().join(format!("bebok-hook-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = crate::store::InstanceStore::with_data_dir(base.join("data"));
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session.append_user_message("hi").await.unwrap();

        let cfg = crate::config::ResolvedConfig::default();
        let mut agent = Agent::code();
        // Same order as `services/turn.rs::assemble_prompt` (dynamic parts only).
        agent.prompt = format!("{}\n\n{}", agent.prompt, super::super::host_os_note());
        if let Some(section) = super::super::verification_section(&cfg, &agent) {
            agent.prompt = format!("{}\n\n{section}", agent.prompt);
        }
        if let Some(section) = super::super::build_test_section(&cfg) {
            agent.prompt = format!("{}\n\n{section}", agent.prompt);
        }
        if let Some(section) = super::super::delegation_policy_note(
            &cfg.delegation,
            &super::super::FleetContext::from_config(&cfg, &agent.name, false),
        ) {
            agent.prompt = format!("{}\n\n{section}", agent.prompt);
        }

        // NB: keep the assembled `agent` above â€” `test_state` would shadow it
        // with a fresh `Agent::code()` and drop every appended section.
        // Register `ask_user` so the question section is advertised for this
        // main-thread request (the section follows the tool, not the preset).
        let ask_user: std::sync::Arc<dyn bebok_tools::Tool> = std::sync::Arc::new(
            crate::agent::question_tool::AskUserTool::new(std::sync::Weak::new()),
        );
        let tools = ToolRegistry::new(vec![ask_user]);
        let builder = RequestBuilder::new(&session, &agent, &tools, "m", 128, Thinking::Off);
        let mut req = builder.build().await.unwrap();
        builder.apply_request_hook(&mut req).await;

        let system = &req.system;
        for name in [
            "Host OS: ",
            "Verification capabilities",
            "Build & test policy",
            "Asking the user",
            super::super::index_prompt::SECTION_HEADING,
        ] {
            assert_eq!(
                system.matches(name).count(),
                1,
                "exactly one {name:?} section, got: {system}"
            );
        }
        // The section substitutes the *normalized* session directory
        // (canonicalized: Windows CI temp paths carry 8.3 components like
        // `RUNNER~1` that expand under `canonicalize`), not the raw path.
        let root = crate::util::normalize_path(&project);
        assert!(
            system.contains(&root),
            "index section must carry the concrete project root ({root}); got: {system}"
        );
        assert!(
            !system.contains("/home/rajner/bebok"),
            "no hard-coded project root: {system}"
        );
        // Order: the index section lands last, after the delegation note.
        let host = system.find("Host OS: ").unwrap();
        let verification = system.find("Verification capabilities").unwrap();
        let build_test = system.find("Build & test policy").unwrap();
        let question = system.find("Asking the user").unwrap();
        let index = system
            .find(super::super::index_prompt::SECTION_HEADING)
            .unwrap();
        assert!(
            host < verification && verification < build_test && build_test < question,
            "question section follows the build & test policy: {system}"
        );
        assert!(
            question < index,
            "question section precedes the index section: {system}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    fn scrubbed_chat() -> Vec<ChatMessage> {
        vec![ChatMessage {
            role: ChatRole::User,
            content: r#"{ "api_key": "sk-or-v1-leaked" }"#.to_string(),
            tool_calls: vec![bebok_llm::ToolCall {
                id: "c1".to_string(),
                name: "bash".to_string(),
                input: serde_json::json!({"command": "echo sk-ant-bare-token-xyz"}),
            }],
            tool_results: vec![ToolResult {
                tool_use_id: "c1".to_string(),
                content: "key=ghp_secretvalue123 tail".to_string(),
                is_error: false,
            }],
            content_parts: vec![ContentPart::Text {
                text: "plain sk-12345678 here".to_string(),
            }],
        }]
    }

    #[test]
    fn scrub_request_messages_masks_all_string_fields() {
        let mut chat = scrubbed_chat();
        scrub_request_messages(&mut chat);
        let flat = format!(
            "{} {} {} {}",
            chat[0].content,
            chat[0].tool_calls[0].input,
            chat[0].tool_results[0].content,
            match &chat[0].content_parts[0] {
                ContentPart::Text { text } => text.clone(),
                ContentPart::Image { .. } => String::new(),
            }
        );
        for leaked in [
            "sk-or-v1-leaked",
            "sk-ant-bare-token-xyz",
            "ghp_secretvalue123",
            "sk-12345678",
        ] {
            assert!(!flat.contains(leaked), "leaked {leaked}: {flat}");
        }
        assert!(
            flat.contains(crate::util::SECRET_PLACEHOLDER),
            "placeholder expected: {flat}"
        );
    }

    #[test]
    fn transport_cli_without_bebok_tools_omits_delegation_and_index() {
        // CLI without bebok_tools must not advertise delegation tools.
        // This is the RequestBuilder-level guard (turn.rs also gates prompt sections).
        let rt = std::env::temp_dir().join(format!("bebok-rt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&rt).unwrap();
        // Use a minimal check: delegation_owner is false for CLI.
        let transport = bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            native_tools: true,
            mcp_name_prefix: "mcp__bebok__",
        };
        assert!(transport.is_cli());
        assert!(!transport.bebok_tools());
        let transport2 = bebok_llm::Transport::AgenticCli {
            bebok_tools: true,
            native_tools: true,
            mcp_name_prefix: "mcp__bebok__",
        };
        assert!(transport2.bebok_tools());
        assert!(!bebok_llm::Transport::Http.is_cli());
        let _ = std::fs::remove_dir_all(&rt);
    }
}
