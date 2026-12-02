//! `code_index_status` and `code_index_search` tools: in-process tools over
//! the built-in code index ([`crate::code_index::CodeIndexManager`]).
//!
//! These tools live in `bebok-core` (not `bebok-tools`) to avoid a cyclic
//! dependency (`core → tools → mcp → core`). They follow the same pattern as
//! [`super::task_tool::TaskTool`]: implement [`bebok_tools::Tool`], register
//! via `instance_store.rs` (only while `code_index.enabled`).

use async_trait::async_trait;
use bebok_tools::{Tool, ToolCtx, ToolOutput};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::code_index::{CodeIndexManager, DEFAULT_LIMIT, IndexSettings};

fn render(value: &Value, tool: &str) -> ToolOutput {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    ToolOutput::new(text, tool)
}

// ---------------------------------------------------------------------------
// code_index_status
// ---------------------------------------------------------------------------

/// Returns the status of the built-in code index.
pub struct CodeIndexStatus;

#[async_trait]
impl Tool for CodeIndexStatus {
    fn name(&self) -> &str {
        "code_index_status"
    }

    fn description(&self) -> &str {
        "Check the status of the local code index (tantivy). Returns whether \
         the index is ready, still indexing or disabled, and how many files \
         it covers."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {},
            "required": []
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, _args: Value) -> ToolOutput {
        let settings = IndexSettings::for_root(&ctx.root);
        let value = CodeIndexManager::global().status(&ctx.root, settings);
        render(&value, "code_index_status")
    }
}

// ---------------------------------------------------------------------------
// code_index_search
// ---------------------------------------------------------------------------

/// Search the built-in code index.
pub struct CodeIndexSearch;

#[derive(Debug, Deserialize)]
struct SearchArgs {
    /// The search query (required, non-empty).
    query: String,
    /// Maximum number of results (default 5).
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[async_trait]
impl Tool for CodeIndexSearch {
    fn name(&self) -> &str {
        "code_index_search"
    }

    fn description(&self) -> &str {
        "Search the local code index (tantivy) for files matching a query. \
         Returns ranked results with file paths and scores. Prefer 1-3 \
         distinctive words; file-name fragments also work."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The search query (1-3 distinctive words rank best)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of results (default 5).",
                    "default": 5
                }
            },
            "required": ["query"]
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        let parsed: SearchArgs = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => {
                return ToolOutput::new(
                    format!("code_index_search: invalid arguments: {e}"),
                    "code_index_search",
                );
            }
        };

        let query = parsed.query.trim().to_string();
        if query.is_empty() {
            return ToolOutput::new(
                "code_index_search: `query` must not be empty",
                "code_index_search",
            );
        }

        let settings = IndexSettings::for_root(&ctx.root);
        tokio::select! {
            _ = ctx.abort.cancelled() => {
                ToolOutput::new("code_index_search: aborted", "code_index_search")
            }
            value = CodeIndexManager::global().search(&ctx.root, settings, &query, None, parsed.limit) => {
                render(&value, "code_index_search")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Project-relative paths the code index ranks best for `query` (empty when
/// the index is disabled or not ready). Used by the Explorer "Find in Files"
/// search to order the files it scans.
pub async fn index_ranked_paths(root: &std::path::Path, query: &str, limit: usize) -> Vec<String> {
    let settings = IndexSettings::for_root(root);
    CodeIndexManager::global()
        .ranked_paths(root, settings, query, limit)
        .await
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    fn ctx(root: std::path::PathBuf) -> ToolCtx {
        ToolCtx {
            root,
            session_id: "test".to_string(),
            abort: CancellationToken::new(),
        }
    }

    #[test]
    fn search_defaults_limit_to_five() {
        let args = json!({ "query": "foo" });
        let parsed: SearchArgs = serde_json::from_value(args).unwrap();
        assert_eq!(parsed.limit, 5);
    }

    #[tokio::test]
    async fn search_rejects_empty_query_at_execute() {
        let out = CodeIndexSearch
            .execute(ctx("/tmp".into()), json!({ "query": "   " }))
            .await;
        assert!(out.text.contains("must not be empty"), "got: {}", out.text);
    }

    #[tokio::test]
    async fn search_rejects_missing_query() {
        let out = CodeIndexSearch.execute(ctx("/tmp".into()), json!({})).await;
        assert!(out.text.contains("invalid arguments"), "got: {}", out.text);
    }

    #[tokio::test]
    async fn status_reports_directory_without_any_plugin() {
        // No plugin install anywhere: the built-in index answers directly.
        let root = std::env::temp_dir().join(format!("bebok-cit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let out = CodeIndexStatus.execute(ctx(root.clone()), json!({})).await;
        let value: Value = serde_json::from_str(&out.text).unwrap();
        assert_eq!(value["ok"], true, "got: {}", out.text);
        assert_eq!(value["directory"], root.to_string_lossy().as_ref());
        assert!(
            ["indexing", "ready", "disabled"].contains(&value["status"].as_str().unwrap()),
            "got: {}",
            out.text
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
