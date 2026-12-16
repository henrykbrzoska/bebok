use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// An image produced by a tool (e.g. a `browser_screenshot`), delivered to
/// the model as an image part next to the textual tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImage {
    pub media_type: String,
    pub data: String,
}

/// Text (possibly large) produced by a tool, plus an optional structured
/// payload (e.g. diffs for the UI) and an optional image the model should
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub text: String,
    pub title: String,
    pub structured: Option<Value>,
    pub image: Option<ToolImage>,
}

impl ToolOutput {
    pub fn new(text: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            title: title.into(),
            structured: None,
            image: None,
        }
    }

    pub fn with_structured(mut self, structured: Value) -> Self {
        self.structured = Some(structured);
        self
    }

    pub fn with_image(mut self, media_type: impl Into<String>, data: impl Into<String>) -> Self {
        self.image = Some(ToolImage {
            media_type: media_type.into(),
            data: data.into(),
        });
        self
    }
}

/// Execution context passed to every tool invocation.
#[derive(Clone)]
pub struct ToolCtx {
    pub root: PathBuf,
    pub session_id: String,
    pub abort: CancellationToken,
}

/// The single extension point for all tools (built-in and MCP).
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> Value;
    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput;

    fn is_read_only(&self) -> bool {
        false
    }

    fn is_read_only_for(&self, _args: &Value) -> bool {
        self.is_read_only()
    }

    /// Whether the tool *declares* itself destructive (F7-7). `Some(true)`
    /// only for an explicit annotation (an MCP `destructiveHint: true`);
    /// `None` when the tool says nothing. Purely informational: it feeds the
    /// default safety category shown in the UI, never the permission gate.
    fn destructive_hint(&self) -> Option<bool> {
        None
    }

    fn read_only_hint(&self) -> Option<bool> {
        None
    }
}

/// Convenience constructor for [`ToolCtx`].
pub fn tool_ctx(root: PathBuf, session_id: String, abort: CancellationToken) -> ToolCtx {
    ToolCtx {
        root,
        session_id,
        abort,
    }
}

/// Helper used by the agent loop to convert a [`Tool`] into its LLM schema.
pub fn tool_to_schema(tool: &Arc<dyn Tool>) -> Value {
    serde_json::json!({
        "name": tool.name(),
        "description": tool.description(),
        "input_schema": tool.parameters_schema(),
    })
}
