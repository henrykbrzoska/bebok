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
    pub db: PathBuf,
    pub config: Arc<std::sync::RwLock<ResolvedConfig>>,
    pub tools: Arc<ToolRegistry>,
    pub permission: Arc<PermissionEngine>,
    pub agents: Arc<std::sync::RwLock<AgentCatalog>>,
    pub mcp: Arc<McpManager>,
    pub context_notes: std::sync::RwLock<Vec<String>>,
    pub symbols: Arc<crate::agent::symbol_index::SymbolIndex>,
}

impl Instance {
    pub fn config_db_path(&self) -> &Path {
        &self.db
    }

    pub fn config_snapshot(&self) -> ResolvedConfig {
        self.config.read().unwrap().clone()
    }

    pub fn collab_enabled(&self) -> bool {
        crate::share::collab::enabled(&self.config.read().unwrap().share)
    }

    pub fn resolve_agent(&self, name: &str) -> Agent {
        self.agents.read().unwrap().resolve(name)
    }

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

    pub fn add_context_note(&self, note: impl Into<String>) {
        self.context_notes.write().unwrap().push(note.into());
    }

    pub fn take_context_notes(&self) -> Vec<String> {
        std::mem::take(&mut *self.context_notes.write().unwrap())
    }
}
