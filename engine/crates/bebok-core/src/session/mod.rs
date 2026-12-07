//! Message part model (SPEC §3.4).

pub mod persist;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::util::now_ms;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

/// Safety tier of a tool call, resolved by the permission engine (F7-1).
/// Kept independent from `permission::Verdict` so the wire model in this
/// module doesn't need a dependency on the permission crate module; the
/// mapping is a one-line match at the call site (`agent::gate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionLevel {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    Image {
        media_type: String,
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// A validated UTF-8 text attachment. Text is stored directly in the
    /// transcript; large binary payloads never enter a session.
    File {
        media_type: String,
        name: String,
        text: String,
    },
    Thinking {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        state: ToolState,
        /// Verdict the permission engine applied to this call (F7-1).
        /// `None` until the gate resolves it (briefly, while still
        /// `Pending`) and for parts persisted before this field existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission: Option<PermissionLevel>,
        /// Whether the call is considered mutating/dangerous (F7-1),
        /// independent of the verdict that was actually applied - e.g. a
        /// project rule can auto-`allow` a mutating call, which still shows
        /// as mutating. Same `None`-until-resolved rule as `permission`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mutating: Option<bool>,
        /// Explicit safety category of the tool (F7-7): `safe` / `caution` /
        /// `dangerous` / `uncategorized`, resolved from the built-in default
        /// table plus the `tool_safety` config map when the gate runs.
        /// `None` for parts persisted before this field existed - clients
        /// derive it from the tool name via `GET /tools/safety` then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        safety: Option<crate::tool_safety::SafetyCategory>,
        /// True when this tool row was produced by an external CLI (e.g. Claude Code)
        /// via `StreamEvent::ExternalTool`. Never executed by Bebok's tool loop.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        external: Option<bool>,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_read_input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_creation_input_tokens: Option<u64>,
    },
    /// F9-7: a deterministic, token-free status row the engine appends to
    /// the parent transcript while sub-agents run (`task.started`,
    /// `task.progress` milestones, `task.ended`). Rendered by the client as
    /// a compact system-style line; never sent to the model
    /// (`agent::request` ignores it) and never counted as assistant text.
    Status {
        /// `task.started` | `task.progress` | `task.ended` | free-form.
        kind: String,
        text: String,
        /// Unix ms.
        at: i64,
        #[serde(rename = "taskID", default, skip_serializing_if = "Option::is_none")]
        task_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(
            rename = "childSessionID",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        child_session_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ToolState {
    Pending {
        input: Value,
    },
    Running {
        input: Value,
        started_at: i64,
    },
    Completed {
        input: Value,
        output: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structured: Option<Value>,
    },
    Error {
        input: Value,
        error: String,
    },
}

impl ToolState {
    pub fn input(&self) -> &Value {
        match self {
            ToolState::Pending { input }
            | ToolState::Running { input, .. }
            | ToolState::Completed { input, .. }
            | ToolState::Error { input, .. } => input,
        }
    }

    /// Extra structured payload (e.g. task metadata) attached to the completed tool call.
    pub fn structured(&self) -> Option<&Value> {
        match self {
            ToolState::Completed { structured, .. } => structured.as_ref(),
            _ => None,
        }
    }

    /// True once the tool reached a closed state (completed/error).
    pub fn is_closed(&self) -> bool {
        matches!(self, ToolState::Completed { .. } | ToolState::Error { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MessageMeta {
    #[serde(default)]
    pub created_at: i64,
    /// The agent preset used to produce this message (assistant messages only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The model used to produce this message (assistant messages only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Who wrote this message when it was not the host (session sharing:
    /// `{ kind: "guest", nick }`). Absent for the host's own messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<MessageAuthor>,
}

/// Author of a message written by someone other than the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAuthor {
    /// `guest` for a session-sharing guest.
    pub kind: String,
    pub nick: String,
}

impl MessageAuthor {
    pub fn guest(nick: &str) -> Self {
        Self {
            kind: "guest".to_string(),
            nick: nick.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: Uuid,
    pub role: Role,
    #[serde(default)]
    pub parts: Vec<Part>,
    #[serde(default)]
    pub meta: MessageMeta,
}

impl Message {
    pub fn new(role: Role) -> Self {
        Self {
            id: Uuid::new_v4(),
            role,
            parts: Vec::new(),
            meta: MessageMeta {
                created_at: now_ms(),
                agent: None,
                model: None,
                author: None,
            },
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        let mut m = Self::new(Role::User);
        m.parts.push(Part::Text { text: text.into() });
        m
    }

    /// Backward-compatible alias for image-only callers.
    pub fn user_with_images(text: impl Into<String>, images: Vec<Part>) -> Self {
        Self::user_with_attachments(text, images)
    }

    /// A user message carrying text plus pre-built attachment parts.
    pub fn user_with_attachments(text: impl Into<String>, attachments: Vec<Part>) -> Self {
        let mut m = Self::new(Role::User);
        m.parts.push(Part::Text { text: text.into() });
        for part in attachments {
            if matches!(part, Part::Image { .. } | Part::File { .. }) {
                m.parts.push(part);
            }
        }
        m
    }

    /// An assistant message tagged with the agent + model that produced it.
    pub fn assistant_with(agent: &str, model: &str) -> Self {
        let mut m = Self::new(Role::Assistant);
        m.meta.agent = Some(agent.to_string());
        m.meta.model = Some(model.to_string());
        m
    }

    /// A compaction summary message: a single user-role text part tagged
    /// `[summary of messages 0..N]` (SPEC §3.9).
    pub fn summary(text: impl Into<String>) -> Self {
        Self::user(text)
    }

    /// Append a text delta to the trailing Text part (or start a new one).
    pub fn append_text(&mut self, delta: &str) {
        if let Some(Part::Text { text }) = self.parts.last_mut() {
            text.push_str(delta);
        } else {
            self.parts.push(Part::Text {
                text: delta.to_string(),
            });
        }
    }

    /// Append a thinking delta to the trailing Thinking part (or start a new one).
    pub fn append_thinking(&mut self, delta: &str) {
        if let Some(Part::Thinking { text }) = self.parts.last_mut() {
            text.push_str(delta);
        } else {
            self.parts.push(Part::Thinking {
                text: delta.to_string(),
            });
        }
    }

    pub fn add_tool_call(&mut self, id: String, name: String, input: Value) {
        self.parts.push(Part::Tool {
            id,
            name,
            state: ToolState::Pending { input },
            permission: None,
            mutating: None,
            safety: None,
            external: None,
        });
    }

    pub fn add_external_tool(
        &mut self,
        id: String,
        name: String,
        input: Value,
        output: String,
        is_error: bool,
    ) {
        let state = if is_error {
            ToolState::Error {
                input: input.clone(),
                error: output,
            }
        } else {
            ToolState::Completed {
                input: input.clone(),
                output,
                title: name.clone(),
                structured: None,
            }
        };
        self.parts.push(Part::Tool {
            id,
            name,
            state,
            permission: None,
            mutating: None,
            safety: None,
            external: Some(true),
        });
    }

    pub fn set_usage(&mut self, usage: crate::session::UsageTotals) {
        self.parts.push(Part::Usage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost: usage.cost,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
        });
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for p in &self.parts {
            if let Part::Text { text } = p {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    /// Image parts as `(media_type, base64_data, name)`.
    pub fn image_parts(&self) -> Vec<(String, String, Option<String>)> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Image {
                    media_type,
                    data,
                    name,
                } => Some((media_type.clone(), data.clone(), name.clone())),
                _ => None,
            })
            .collect()
    }

    /// File parts as `(media_type, name, decoded text)`.
    pub fn file_parts(&self) -> Vec<(String, String, String)> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::File {
                    media_type,
                    name,
                    text,
                } => Some((media_type.clone(), name.clone(), text.clone())),
                _ => None,
            })
            .collect()
    }

    /// Tool parts with a pending (not yet executed) state.
    pub fn pending_tool_calls(&self) -> Vec<(String, String, Value)> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Tool {
                    id,
                    name,
                    state: ToolState::Pending { input },
                    ..
                } => Some((id.clone(), name.clone(), input.clone())),
                _ => None,
            })
            .collect()
    }

    /// Index of the Tool part with the given id.
    pub fn tool_part_index(&self, id: &str) -> Option<usize> {
        self.parts
            .iter()
            .position(|p| matches!(p, Part::Tool { id: pid, .. } if pid == id))
    }

    /// Mark a tool part as running.
    pub fn mark_tool_running(&mut self, id: &str, started_at: i64) -> bool {
        let Some(idx) = self.tool_part_index(id) else {
            return false;
        };
        let Part::Tool { state, .. } = &mut self.parts[idx] else {
            return false;
        };
        let ToolState::Pending { input } = state else {
            return false;
        };
        let input = input.clone();
        *state = ToolState::Running { input, started_at };
        true
    }

    /// Stamp the permission verdict + mutating flag resolved for a tool call
    /// (F7-1). Called once by the permission gate, right after it resolves
    /// the call - before it runs or is denied - so the tier is visible even
    /// while the state is still `Pending`/`Running`.
    pub fn set_tool_permission(
        &mut self,
        id: &str,
        permission: PermissionLevel,
        mutating: bool,
        safety: crate::tool_safety::SafetyCategory,
    ) -> bool {
        let Some(idx) = self.tool_part_index(id) else {
            return false;
        };
        let Part::Tool {
            permission: p,
            mutating: m,
            safety: s,
            ..
        } = &mut self.parts[idx]
        else {
            return false;
        };
        *p = Some(permission);
        *m = Some(mutating);
        *s = Some(safety);
        true
    }

    /// Mark a tool part as completed.
    pub fn mark_tool_completed(
        &mut self,
        id: &str,
        output: String,
        title: String,
        structured: Option<Value>,
    ) -> bool {
        self.transition_tool_state(id, |state| {
            let input = state.input().clone();
            ToolState::Completed {
                input,
                output,
                title,
                structured,
            }
        })
    }

    /// Mark a tool part as failed.
    pub fn mark_tool_error(&mut self, id: &str, error: String) -> bool {
        self.transition_tool_state(id, |state| {
            let input = state.input().clone();
            ToolState::Error { input, error }
        })
    }

    /// Replace the state of the tool part with the given id.
    fn transition_tool_state<F>(&mut self, id: &str, f: F) -> bool
    where
        F: FnOnce(&ToolState) -> ToolState,
    {
        let Some(idx) = self.tool_part_index(id) else {
            return false;
        };
        let Part::Tool { state, .. } = &mut self.parts[idx] else {
            return false;
        };
        *state = f(state);
        true
    }

    /// True when the message has no parts yet.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageTotals {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
}

impl UsageTotals {
    pub fn add(
        &mut self,
        input: u64,
        output: u64,
        cost: Option<f64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
    ) {
        self.input_tokens += input;
        self.output_tokens += output;
        if let Some(c) = cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + c);
        }
        if let Some(r) = cache_read {
            self.cache_read_input_tokens = Some(self.cache_read_input_tokens.unwrap_or(0) + r);
        }
        if let Some(w) = cache_write {
            self.cache_creation_input_tokens =
                Some(self.cache_creation_input_tokens.unwrap_or(0) + w);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    /// Normalized directory the session is bound to (instance key).
    pub directory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Human-readable name assigned by the orchestrator (e.g. `auth-flow-audit`).
    /// Separate from `title` which is prompt-derived; `alias` is set once at
    /// spawn time and never overwritten by the title heuristic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<(Uuid, usize)>,
    /// True only for sessions spawned by the `task`/`fleet` tools
    /// (`create_subagent_session`). Fork/compact sessions keep `parent` for
    /// genealogy but are NOT sub-agents — they must keep their delegation
    /// tools. `request.rs` gates delegation tools on this flag, never on
    /// `parent` (see `is_subagent`).
    #[serde(default)]
    pub subagent: bool,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub usage: UsageTotals,
    /// Tokens the provider read for the *last* LLM call of the most recent
    /// turn (input + cache read + cache write): the live size of the context
    /// window in use. Unlike `usage`, this is not cumulative. `None` until
    /// the first turn completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    /// Model that produced `context_used`. The context window is resolved
    /// live from the model catalog at response time (never persisted), so a
    /// catalog update takes effect without a migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<Value>,
    /// F6-12: outcome of the delegated sub-turn for sessions spawned by the
    /// `task`/`fleet` tools (`completed` | `aborted` | `error`), persisted
    /// when `task.ended` fires. `None` for top-level sessions and for
    /// children still running (or interrupted by an engine restart).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<String>,
    /// F6-12: error text that accompanied `task_status` (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_error: Option<String>,
    /// The Claude-Code-style CLI conversation this session continues, when
    /// its last turn ran through a CLI provider. Cleared by anything that
    /// rewrites history or switches model/provider (see `store::lifecycle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_session: Option<CliSessionMeta>,
}

/// Where a CLI-side conversation stands, as of the end of the last turn.
///
/// The CLI holds messages `[0..msg_index]`; the next turn sends only the
/// messages from `msg_index` on, and only while the provider, model, system
/// prompt and profile are the same as they were when the conversation was
/// recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliSessionMeta {
    /// The CLI's conversation id (`--resume <key>`).
    pub key: String,
    /// Bebok provider name (`claude-cli`).
    pub provider: String,
    /// Full Bebok model string the turn ran with (`claude-cli/sonnet`).
    pub model: String,
    /// Digest of the system prompt the turn ran with.
    pub system_hash: String,
    /// Count of session messages the CLI already has.
    pub msg_index: usize,
    /// Digest of the managed profile the turn ran with (`""` when none).
    #[serde(default)]
    pub profile_hash: String,
}

impl Session {
    pub fn new(directory: impl Into<String>, agent: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: Uuid::new_v4(),
            directory: directory.into(),
            title: None,
            alias: None,
            agent: agent.into(),
            model: None,
            parent: None,
            subagent: false,
            created_at: now,
            updated_at: now,
            usage: UsageTotals::default(),
            context_used: None,
            context_model: None,
            share: None,
            task_status: None,
            task_error: None,
            cli_session: None,
        }
    }

    pub fn touch(&mut self) {
        self.updated_at = now_ms();
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn image_part_serde_round_trip() {
        let mut m = Message::user("look");
        m.parts.push(Part::Image {
            media_type: "image/png".to_string(),
            data: "aGVsbG8=".to_string(),
            name: Some("shot.png".to_string()),
        });
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["parts"][1]["type"], "image");
        assert_eq!(v["parts"][1]["media_type"], "image/png");
        assert_eq!(v["parts"][1]["data"], "aGVsbG8=");
        let back: Message = serde_json::from_value(v).unwrap();
        assert_eq!(back.parts.len(), 2);
        // text_content ignores images.
        assert_eq!(back.text_content(), "look");
        assert_eq!(
            back.image_parts(),
            vec![(
                "image/png".to_string(),
                "aGVsbG8=".to_string(),
                Some("shot.png".to_string())
            )]
        );
        // Legacy payload without name still deserializes.
        let legacy = serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "role": "user",
            "parts": [{"type": "image", "media_type": "image/jpeg", "data": "eA=="}],
        });
        let legacy_msg: Message = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            legacy_msg.image_parts(),
            vec![("image/jpeg".to_string(), "eA==".to_string(), None)]
        );
    }

    #[test]
    fn user_with_images_keeps_only_image_parts() {
        let m = Message::user_with_images(
            "hi",
            vec![
                Part::Text {
                    text: "nope".to_string(),
                },
                Part::Image {
                    media_type: "image/png".to_string(),
                    data: "eA==".to_string(),
                    name: None,
                },
            ],
        );
        assert_eq!(m.parts.len(), 2);
        assert!(matches!(m.parts[0], Part::Text { .. }));
        assert!(matches!(m.parts[1], Part::Image { .. }));
        assert_eq!(m.text_content(), "hi");
    }
}

#[cfg(test)]
mod tool_permission_tests {
    use super::*;
    use crate::tool_safety::SafetyCategory;

    #[test]
    fn add_tool_call_starts_with_no_permission_resolved() {
        let mut m = Message::new(Role::Assistant);
        m.add_tool_call("c1".into(), "bash".into(), serde_json::json!({}));
        let Part::Tool {
            permission,
            mutating,
            ..
        } = &m.parts[0]
        else {
            panic!("expected a tool part");
        };
        assert!(permission.is_none());
        assert!(mutating.is_none());
    }

    #[test]
    fn set_tool_permission_stamps_the_matching_call() {
        let mut m = Message::new(Role::Assistant);
        m.add_tool_call("c1".into(), "bash".into(), serde_json::json!({}));
        assert!(m.set_tool_permission("c1", PermissionLevel::Ask, true, SafetyCategory::Dangerous));
        let Part::Tool {
            permission,
            mutating,
            safety,
            ..
        } = &m.parts[0]
        else {
            panic!("expected a tool part");
        };
        assert_eq!(*permission, Some(PermissionLevel::Ask));
        assert_eq!(*mutating, Some(true));
        assert_eq!(*safety, Some(SafetyCategory::Dangerous));

        // Unknown id: no-op, reports false.
        assert!(!m.set_tool_permission(
            "missing",
            PermissionLevel::Allow,
            false,
            SafetyCategory::Safe
        ));
    }

    #[test]
    fn mark_tool_running_preserves_the_stamped_permission() {
        // F7-1: the gate stamps permission/mutating while the call is still
        // `Pending`; the later `Pending -> Running` transition must not drop
        // those fields (this used to reconstruct the whole `Part::Tool`).
        let mut m = Message::new(Role::Assistant);
        m.add_tool_call("c1".into(), "write_file".into(), serde_json::json!({}));
        assert!(m.set_tool_permission(
            "c1",
            PermissionLevel::Allow,
            true,
            SafetyCategory::Dangerous
        ));
        assert!(m.mark_tool_running("c1", 1234));
        let Part::Tool {
            permission,
            mutating,
            state,
            ..
        } = &m.parts[0]
        else {
            panic!("expected a tool part");
        };
        assert_eq!(*permission, Some(PermissionLevel::Allow));
        assert_eq!(*mutating, Some(true));
        assert!(matches!(state, ToolState::Running { .. }));
    }

    #[test]
    fn permission_and_mutating_are_omitted_from_json_until_resolved() {
        let mut m = Message::new(Role::Assistant);
        m.add_tool_call("c1".into(), "read_file".into(), serde_json::json!({}));
        let v = serde_json::to_value(&m).unwrap();
        let tool_json = &v["parts"][0];
        assert!(tool_json.get("permission").is_none());
        assert!(tool_json.get("mutating").is_none());
        assert!(tool_json.get("safety").is_none());

        m.set_tool_permission("c1", PermissionLevel::Allow, false, SafetyCategory::Safe);
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["parts"][0]["permission"], "allow");
        assert_eq!(v["parts"][0]["mutating"], false);
        assert_eq!(v["parts"][0]["safety"], "safe");
    }

    #[test]
    fn legacy_tool_part_without_permission_fields_still_deserializes() {
        let legacy = serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000002",
            "role": "assistant",
            "parts": [{
                "type": "tool",
                "id": "c1",
                "name": "bash",
                "state": { "state": "completed", "input": {}, "output": "ok", "title": "bash" },
            }],
        });
        let m: Message = serde_json::from_value(legacy).unwrap();
        let Part::Tool {
            permission,
            mutating,
            safety,
            ..
        } = &m.parts[0]
        else {
            panic!("expected a tool part");
        };
        assert!(permission.is_none());
        assert!(mutating.is_none());
        assert!(safety.is_none());
    }
}

#[cfg(test)]
mod cli_session_tests {
    use super::*;

    #[test]
    fn sessions_saved_before_cli_resume_still_load() {
        let mut value = serde_json::to_value(Session::new("/p", "code")).unwrap();
        value.as_object_mut().unwrap().remove("cli_session");
        let session: Session = serde_json::from_value(value).expect("legacy session loads");
        assert!(session.cli_session.is_none());
    }

    #[test]
    fn cli_record_round_trips_and_profile_hash_defaults_to_empty() {
        let mut session = Session::new("/p", "code");
        session.cli_session = Some(CliSessionMeta {
            key: "k".into(),
            provider: "claude-cli".into(),
            model: "claude-cli/sonnet".into(),
            system_hash: "s".into(),
            msg_index: 3,
            profile_hash: "p".into(),
        });
        let value = serde_json::to_value(&session).unwrap();
        let back: Session = serde_json::from_value(value).unwrap();
        assert_eq!(back.cli_session, session.cli_session);

        let mut value = serde_json::to_value(&session).unwrap();
        value["cli_session"]
            .as_object_mut()
            .unwrap()
            .remove("profile_hash");
        let older: Session = serde_json::from_value(value).unwrap();
        assert_eq!(older.cli_session.unwrap().profile_hash, "");
    }
}
