//! Directory-keyed instance: resolved config + tool registry + permission engine.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bebok_mcp::McpManager;
use bebok_tools::ToolRegistry;

use crate::agent::{Agent, AgentCatalog, AgentInfo};
use crate::config::ResolvedConfig;
use crate::permission::PermissionEngine;

/// A directory-keyed instance: resolved config + tool registry + permission engine.
pub struct Instance {
    pub directory: String,
    pub root: PathBuf,
    /// Config database (`bebok.db`) this instance reads/writes its config
    /// scopes in — the store's data dir, so tests stay isolated.
    pub db: PathBuf,
    /// Live resolved config (reloadable via `PUT /config` / toggles).
    pub config: Arc<std::sync::RwLock<ResolvedConfig>>,
    pub tools: Arc<ToolRegistry>,
    pub permission: Arc<PermissionEngine>,
    /// Agent presets for this instance (built-ins + file presets, hot reloaded).
    pub agents: Arc<std::sync::RwLock<AgentCatalog>>,
    /// MCP bridge state for this instance.
    pub mcp: Arc<McpManager>,
    /// Pending "environment changed" notes (MCP/skill/yolo toggles) injected
    /// into the next prompt's context and then cleared.
    pub context_notes: std::sync::RwLock<Vec<String>>,
    /// Project symbol cache for editor completion (`/fs/complete`).
    pub symbols: Arc<crate::agent::symbol_index::SymbolIndex>,
}

impl Instance {
    /// Path of the config database backing this instance.
    pub fn config_db_path(&self) -> &Path {
        &self.db
    }

    /// Snapshot of the current resolved config.
    pub fn config_snapshot(&self) -> ResolvedConfig {
        self.config.read().unwrap().clone()
    }

    /// Session sharing cz. 2 master switch (`share.enabled` +
    /// `share.guest_policy.enabled`), read without cloning the config.
    pub fn collab_enabled(&self) -> bool {
        crate::share::collab::enabled(&self.config.read().unwrap().share)
    }

    /// Resolve an agent preset by name (falls back to `code`).
    pub fn resolve_agent(&self, name: &str) -> Agent {
        self.agents.read().unwrap().resolve(name)
    }

    /// Agent summaries for the GUI with the **effective** per-agent model
    /// resolved from config: `preset.model` -> `config.models.<name>` -> the
    /// global `config.model` (see `ResolvedConfig::model_for`). A preset that
    /// pins its own model wins; otherwise the GUI shows what would actually run.
    pub fn agent_infos(&self) -> Vec<AgentInfo> {
        let cfg = self.config_snapshot();
        let mut agents = self.agents.read().unwrap().list();
        for a in &mut agents {
            if a.model.is_none() {
                a.model = Some(cfg.model_for(&a.name));
            }
        }
        agents
    }

    /// Record an environment change to surface in the next prompt's context.
    pub fn add_context_note(&self, note: impl Into<String>) {
        self.context_notes.write().unwrap().push(note.into());
    }

    /// Take (and clear) the pending context notes.
    pub fn take_context_notes(&self) -> Vec<String> {
        std::mem::take(&mut *self.context_notes.write().unwrap())
    }
}
