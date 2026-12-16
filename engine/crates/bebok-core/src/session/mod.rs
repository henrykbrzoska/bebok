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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission: Option<PermissionLevel>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mutating: Option<bool>,
        /// Explicit safety category of the tool (F7-7): `safe` / `caution` /
        /// `dangerous` / `uncategorized`, resolved from the built-in default
        /// table plus the `tool_safety` config map when the gate runs.
        /// `None` for parts persisted before this field existed - clients
        /// derive it from the tool name via `GET /tools/safety` then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        safety: Option<crate::tool_safety::SafetyCategory>,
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
    Status {
        kind: String,
        text: String,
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

    pub fn structured(&self) -> Option<&Value> {
        match self {
            ToolState::Completed { structured, .. } => structured.as_ref(),
            _ => None,
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(self, ToolState::Completed { .. } | ToolState::Error { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MessageMeta {
    #[serde(default)]
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<MessageAuthor>,
}

/// Author of a message written by someone other than the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAuthor {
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

    pub fn user_with_images(text: impl Into<String>, images: Vec<Part>) -> Self {
        Self::user_with_attachments(text, images)
    }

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

    pub fn assistant_with(agent: &str, model: &str) -> Self {
        let mut m = Self::new(Role::Assistant);
        m.meta.agent = Some(agent.to_string());
        m.meta.model = Some(model.to_string());
        m
    }

    pub fn summary(text: impl Into<String>) -> Self {
        Self::user(text)
    }

    pub fn append_text(&mut self, delta: &str) {
        if let Some(Part::Text { text }) = self.parts.last_mut() {
            text.push_str(delta);
        } else {
            self.parts.push(Part::Text {
                text: delta.to_string(),
            });
        }
    }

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

    pub fn tool_part_index(&self, id: &str) -> Option<usize> {
        self.parts
            .iter()
            .position(|p| matches!(p, Part::Tool { id: pid, .. } if pid == id))
    }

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

    pub fn mark_tool_error(&mut self, id: &str, error: String) -> bool {
        self.transition_tool_state(id, |state| {
            let input = state.input().clone();
            ToolState::Error { input, error }
        })
    }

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
    pub directory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<(Uuid, usize)>,
    #[serde(default)]
    pub subagent: bool,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub usage: UsageTotals,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_session: Option<CliSessionMeta>,
}

/// Where a CLI-side conversation stands, as of the end of the last turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliSessionMeta {
    pub key: String,
    pub provider: String,
    pub model: String,
    pub system_hash: String,
    pub msg_index: usize,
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

        assert!(!m.set_tool_permission(
            "missing",
            PermissionLevel::Allow,
            false,
            SafetyCategory::Safe
        ));
    }

    #[test]
    fn mark_tool_running_preserves_the_stamped_permission() {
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
