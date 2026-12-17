use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Weak;

use bebok_mcp::{McpManager, McpServerSpec};
use bebok_tools::{Runtimes, ToolRegistry, builtin_tools};
use tokio::sync::RwLock;
use uuid::Uuid;

use super::instance::Instance;
use super::session_state::SessionState;
use crate::agent::{AgentCatalog, spawn_agent_watcher};
use crate::config;
use crate::error::{CoreError, Result};
use crate::event::EventBus;
use crate::permission::PermissionEngine;
use crate::session::persist::{self, data_root};
use crate::session::{Part, Session, ToolState};
use crate::util::normalize_path;

const GLOBAL_INSTANCE_KEY: &str = "__global__";

fn normalize_directory(directory: &str) -> String {
    if directory == GLOBAL_INSTANCE_KEY {
        GLOBAL_INSTANCE_KEY.to_string()
    } else {
        normalize_path(Path::new(directory))
    }
}

/// Global store: instances keyed by normalized directory, sessions by id.
pub struct InstanceStore {
    pub(crate) data_dir: PathBuf,
    pub(crate) bus: EventBus,
    pub(crate) instances: RwLock<HashMap<String, Arc<Instance>>>,
    pub(crate) sessions: RwLock<HashMap<Uuid, Arc<SessionState>>>,
    pub(crate) meta: RwLock<HashMap<Uuid, Session>>,
    pub(crate) self_weak: std::sync::OnceLock<Weak<InstanceStore>>,
}

impl InstanceStore {
    pub fn new() -> Arc<Self> {
        Self::with_data_dir(data_root())
    }

    pub fn with_data_dir(data_dir: PathBuf) -> Arc<Self> {
        Arc::new_cyclic(|weak| {
            let store = Self::build_with(data_dir);
            let _ = store.self_weak.set(weak.clone());
            store
        })
    }

    pub fn config_db_path(&self) -> PathBuf {
        self.data_dir.join("bebok.db")
    }

    fn build_with(data_dir: PathBuf) -> Self {
        let from_files = persist::repair(&data_dir);
        let imported = match persist::import_sessions_once(&data_dir) {
            Ok(done) => done,
            Err(e) => {
                tracing::warn!("bebok.db session import failed: {e}");
                false
            }
        };
        let seeded = if imported {
            match persist::load_live_sessions(&data_dir) {
                Ok(sessions) => Some(sessions),
                Err(e) => {
                    tracing::warn!("failed to seed sessions from bebok.db: {e}");
                    None
                }
            }
        } else {
            None
        };
        let recovered = seeded.unwrap_or(from_files);
        let meta: HashMap<Uuid, Session> = recovered.into_iter().map(|s| (s.id, s)).collect();
        tracing::info!("recovered {} session(s) from disk", meta.len());
        let bus = EventBus::default();
        install_browser_frame_sink(bus.clone());
        install_computer_frame_sink(bus.clone());
        install_ssh_prompt_sink(bus.clone());
        crate::xdebug::XdebugManager::global().set_bus(bus.clone());
        Self {
            data_dir,
            bus,
            instances: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            meta: RwLock::new(meta),
            self_weak: std::sync::OnceLock::new(),
        }
    }

    pub fn bus(&self) -> EventBus {
        self.bus.clone()
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn list_declared_plugins(&self, root: &Path) -> Vec<crate::plugin_decl::DeclaredPlugin> {
        crate::plugin_decl::list_declared(root)
    }

    pub async fn install_plugin(
        &self,
        instance: &Arc<Instance>,
        name: &str,
    ) -> Result<crate::DeclaredPlugin> {
        if name.trim().is_empty()
            || name.contains(['/', '\\', '.'])
            || name.contains("..")
            || name.trim() != name
        {
            return Err(CoreError::BadRequest(format!(
                "invalid plugin name '{name}'"
            )));
        }
        if crate::plugin_decl::is_builtin(name) {
            return Err(CoreError::BadRequest(format!(
                "'{name}' is built into the engine and no longer installed as a plugin"
            )));
        }
        let data_dir = self.data_dir().to_path_buf();
        let registry =
            crate::plugin_registry::load_registry_or_fallback(&data_dir, crate::REGISTRY_URL).await;
        let entry = registry.find(name).ok_or_else(|| {
            CoreError::BadRequest(format!(
                "unknown plugin '{name}': not listed in the plugin registry"
            ))
        })?;
        if !entry.url.starts_with("https://") {
            return Err(CoreError::BadRequest(format!(
                "refusing non-https plugin url for '{name}'"
            )));
        }
        let root = &instance.root;
        let path = crate::plugin_decl::decl_path(root, name);
        let slot = crate::plugin_decl::install_dir(root, name);
        if !slot.is_dir() {
            if entry.asset_url.is_some() {
                self.download_install_slot(&slot, entry, &instance.directory, name)
                    .await?;
            } else {
                Self::clone_plugin_slot(&slot, &entry.url).await?;
            }
            let manifest = crate::plugin_registry::read_manifest(&slot)?;
            if manifest.name != name {
                let _ = std::fs::remove_dir_all(&slot);
                return Err(CoreError::BadRequest(format!(
                    "plugin manifest name '{}' does not match '{name}'",
                    manifest.name
                )));
            }
            if !manifest.engine_compatible(env!("CARGO_PKG_VERSION")) {
                let _ = std::fs::remove_dir_all(&slot);
                return Err(CoreError::BadRequest(format!(
                    "plugin '{name}' needs engine >= {} (this engine is {})",
                    manifest.min_engine_version,
                    env!("CARGO_PKG_VERSION")
                )));
            }
        }
        let decl = if path.is_file() {
            crate::plugin_decl::read_decl(&path)?
        } else {
            let decl = crate::PluginDecl {
                name: entry.name.clone(),
                repo: entry.repo.clone(),
                url: entry.url.clone(),
                enabled: true,
                asset_url: entry.asset_url.clone(),
                asset_sha256: entry.asset_sha256.clone(),
            };
            crate::plugin_decl::write_decl(root, &decl)?;
            decl
        };
        crate::git::ensure_plugin_slots_ignored(root)?;
        let installed = crate::plugin_decl::install_dir(root, name).is_dir();
        let decl_out = crate::DeclaredPlugin::with_state(root, decl, installed);
        self.bus.publish(crate::event::Event::plugin_changed(
            &instance.directory,
            name,
            "installed",
        ));
        Ok(decl_out)
    }

    async fn download_install_slot(
        &self,
        slot: &std::path::Path,
        entry: &crate::RegistryPlugin,
        directory: &str,
        name: &str,
    ) -> Result<()> {
        let asset_url = entry.asset_url.as_ref().expect("checked by caller");
        let asset_sha256 = entry.asset_sha256.as_ref().expect("checked by caller");
        let staging = slot.with_extension("staging");

        let cleanup = |staging: &Path, slot: &Path| {
            let _ = std::fs::remove_dir_all(staging);
            let _ = std::fs::remove_dir_all(slot);
        };

        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        std::fs::create_dir_all(&staging).map_err(CoreError::Io)?;

        let kind = crate::plugin_download::kind_from_url(asset_url).ok_or_else(|| {
            cleanup(&staging, slot);
            CoreError::BadRequest(format!(
                "unsupported archive format for '{name}': {asset_url}"
            ))
        })?;

        let archive_name = match kind {
            crate::plugin_download::ArchiveKind::Zip => format!("{name}.zip"),
            crate::plugin_download::ArchiveKind::TarGz => format!("{name}.tar.gz"),
        };
        let archive_path = staging.join(&archive_name);

        if let Err(e) = crate::plugin_download::download_archive(
            asset_url,
            &archive_path,
            Some(&self.bus),
            directory,
            name,
        )
        .await
        {
            cleanup(&staging, slot);
            return Err(e);
        }

        self.bus
            .publish(crate::event::Event::plugin_install_progress(
                directory,
                name,
                "verify",
                asset_sha256,
            ));
        if let Err(e) = crate::plugin_download::verify_sha256(&archive_path, asset_sha256) {
            cleanup(&staging, slot);
            return Err(e);
        }

        self.bus
            .publish(crate::event::Event::plugin_install_progress(
                directory,
                name,
                "unpack",
                "extracting",
            ));
        let unpack_target = staging.join(name);
        std::fs::create_dir_all(&unpack_target).map_err(CoreError::Io)?;
        if let Err(e) = crate::plugin_download::unpack(&archive_path, &unpack_target, kind) {
            cleanup(&staging, slot);
            return Err(e);
        }

        self.bus
            .publish(crate::event::Event::plugin_install_progress(
                directory,
                name,
                "install",
                "finalizing",
            ));
        if slot.exists() {
            let _ = std::fs::remove_dir_all(slot);
        }
        if let Err(e) = std::fs::rename(&unpack_target, slot) {
            cleanup(&staging, slot);
            return Err(CoreError::Io(e));
        }

        let _ = std::fs::remove_dir_all(&staging);

        Ok(())
    }

    pub async fn update_plugin(
        &self,
        instance: &Arc<Instance>,
        name: &str,
    ) -> Result<crate::DeclaredPlugin> {
        if name.trim().is_empty()
            || name.contains(['/', '\\', '.'])
            || name.contains("..")
            || name.trim() != name
        {
            return Err(CoreError::BadRequest(format!(
                "invalid plugin name '{name}'"
            )));
        }
        let root = &instance.root;
        let slot = crate::plugin_decl::install_dir(root, name);
        let path = crate::plugin_decl::decl_path(root, name);

        if !path.is_file() {
            return Err(CoreError::BadRequest(format!(
                "plugin '{name}' is not declared (install it first)"
            )));
        }

        if slot.is_dir() {
            std::fs::remove_dir_all(&slot).map_err(CoreError::Io)?;
        }

        self.install_plugin(instance, name).await
    }

    async fn clone_plugin_slot(slot: &Path, url: &str) -> Result<()> {
        let parent = slot
            .parent()
            .ok_or_else(|| CoreError::BadRequest("cannot resolve plugin slot dir".to_string()))?;
        std::fs::create_dir_all(parent).map_err(CoreError::Io)?;
        if slot.exists() {
            let _ = std::fs::remove_dir_all(slot);
        }
        let slot_str = slot.to_string_lossy().to_string();
        let clone = crate::git::run(parent, &["clone", "--depth", "1", url, &slot_str])
            .await
            .filter(|o| o.success)
            .is_some();
        if !clone {
            let _ = std::fs::remove_dir_all(slot);
            return Err(CoreError::BadRequest(format!(
                "plugin clone failed (is the repo public and reachable?): {url}"
            )));
        }
        if let Some(tag) = crate::plugin_registry::latest_tag(slot).await {
            let pinned = crate::git::run(slot, &["checkout", "--quiet", &tag])
                .await
                .filter(|o| o.success)
                .is_some();
            if !pinned {
                let _ = std::fs::remove_dir_all(slot);
                return Err(CoreError::BadRequest(format!(
                    "plugin tag checkout failed: {tag}"
                )));
            }
        }
        Ok(())
    }

    pub fn set_plugin_enabled(
        &self,
        instance: &Arc<Instance>,
        name: &str,
        enabled: bool,
    ) -> Result<crate::DeclaredPlugin> {
        let out = crate::plugin_decl::set_enabled(&instance.root, name, enabled)?;
        self.bus.publish(crate::event::Event::plugin_changed(
            &instance.directory,
            name,
            if enabled { "enabled" } else { "disabled" },
        ));
        Ok(out)
    }

    pub async fn get_or_create_instance(&self, directory: &str) -> Result<Arc<Instance>> {
        let (normalized, root) = if directory.trim().is_empty() {
            let root = self.data_dir.join("global");
            (GLOBAL_INSTANCE_KEY.to_string(), root)
        } else {
            let normalized = normalize_path(Path::new(directory));
            (normalized.clone(), PathBuf::from(&normalized))
        };

        if let Some(inst) = self.instances.read().await.get(&normalized) {
            return Ok(inst.clone());
        }

        if !root.exists() {
            tokio::fs::create_dir_all(&root)
                .await
                .map_err(CoreError::Io)?;
        }

        let db = self.config_db_path();
        let config = Arc::new(std::sync::RwLock::new(
            config::store::load_scoped(&db, &root).unwrap_or_else(|e| {
                tracing::warn!("failed to read config of {}: {e}", root.display());
                config::store::load(&root)
            }),
        ));
        configure_browser(&root, &config.read().unwrap());
        let tools = Arc::new(ToolRegistry::new(builtin_tools()));
        let permission = Arc::new(PermissionEngine::load_at(&db, &root));
        if normalized == GLOBAL_INSTANCE_KEY {
            permission.set_global_mode();
        }
        permission.set_yolo(config.read().unwrap().yolo);
        permission.set_browser_auto(
            config
                .read()
                .unwrap()
                .frontend_verify()
                .auto_allows_browser(),
        );
        let agents = Arc::new(std::sync::RwLock::new(AgentCatalog::load(&root)));
        let mcp = Arc::new(McpManager::new());
        let instance = Arc::new(Instance {
            directory: normalized.clone(),
            db: db.clone(),
            root: root.clone(),
            config,
            tools,
            permission,
            agents,
            mcp,
            context_notes: std::sync::RwLock::new(Vec::new()),
            symbols: Arc::new(crate::agent::symbol_index::SymbolIndex::new()),
        });

        {
            let mut instances = self.instances.write().await;
            if let Some(inst) = instances.get(&normalized) {
                return Ok(inst.clone());
            }
            instances.insert(normalized.clone(), instance.clone());
        }

        {
            let mut payload = crate::plugin::InstanceCreatedHook {
                directory: normalized.clone(),
            };
            crate::plugin::PluginHost::global()
                .run_hook(crate::plugin::Hook::INSTANCE_CREATED, &mut payload)
                .await;
        }

        if let Some(weak) = self.self_weak.get() {
            register_delegation_tools(&instance, weak);
            instance
                .tools
                .register_tool(Arc::new(crate::agent::AskUserTool::new(weak.clone())));
            for tool in crate::share::collab::ShareTool::all(weak.clone()) {
                instance.tools.register_tool(tool);
            }
            sync_code_index_tools(&instance, &instance.config_snapshot());
            sync_computer_use(
                &instance,
                &instance.config_snapshot(),
                self.data_dir(),
                self.bus(),
            );
            sync_xdebug(&instance, &instance.config_snapshot());
            let tool_cfg =
                crate::tool_config::ToolConfigMap::parse(&instance.config_snapshot().tool_config);
            if instance.config_snapshot().code_graph.enabled {
                if tool_cfg.is_enabled("code_graph_depends") {
                    instance
                        .tools
                        .register_tool(Arc::new(crate::agent::CodeGraphDepends));
                }
                if tool_cfg.is_enabled("code_graph_dependents") {
                    instance
                        .tools
                        .register_tool(Arc::new(crate::agent::CodeGraphDependents));
                }
                if tool_cfg.is_enabled("code_graph_impact") {
                    instance
                        .tools
                        .register_tool(Arc::new(crate::agent::CodeGraphImpact));
                }
            }
            if instance.config_snapshot().ast_search.enabled && tool_cfg.is_enabled("code_ast") {
                instance
                    .tools
                    .register_tool(Arc::new(crate::agent::CodeAstSearch::new(
                        instance.db.clone(),
                    )));
            }
            instance
                .tools
                .set_builtin_enabled("ssh", instance.config_snapshot().ssh.enabled);
        }

        let specs = McpServerSpec::parse_all(&instance.config_snapshot().mcp);
        let runtimes = Runtimes::from_config(&instance.config_snapshot().runtimes);
        let mcp_tools = instance.mcp.sync(&specs, &runtimes).await;
        instance.tools.set_mcp_tools(mcp_tools);
        apply_tool_config(&instance);

        let _ = spawn_agent_watcher(root.clone(), instance.agents.clone(), self.bus.clone());

        Ok(instance)
    }

    pub async fn reload_all_instances(&self) {
        let directories: Vec<String> = self
            .instances
            .read()
            .await
            .values()
            .map(|i| i.directory.clone())
            .collect();
        for directory in directories {
            if let Err(e) = self.reload_instance(&directory).await {
                tracing::warn!("failed to reload {directory}: {e}");
            }
        }
    }

    pub async fn reload_instance(&self, directory: &str) -> Result<Arc<Instance>> {
        let instance = self.get_or_create_instance(directory).await?;

        let config = config::store::load_scoped(&instance.db, &instance.root).unwrap_or_else(|e| {
            tracing::warn!("failed to read config of {}: {e}", instance.root.display());
            config::store::load(&instance.root)
        });
        let collab_was_on = instance.collab_enabled();
        *instance.config.write().unwrap() = config.clone();
        if collab_was_on && !crate::share::collab::enabled(&config.share) {
            let dir = &instance.directory;
            let (locks, talks) = crate::share::collab::shutdown(&self.bus(), dir);
            tracing::info!(
                "share: collaboration off for {dir}: released {locks} lock(s), aborted {talks} negotiation(s)"
            );
        }
        bebok_cli_agents::session_pool::global()
            .close_root(&instance.root)
            .await;
        instance.permission.reload();
        instance.permission.set_yolo(config.yolo);
        instance
            .permission
            .set_browser_auto(config.frontend_verify().auto_allows_browser());
        configure_browser(&instance.root, &config);

        let tool_cfg = crate::tool_config::ToolConfigMap::parse(&config.tool_config);
        if config.ast_search.enabled && tool_cfg.is_enabled("code_ast") {
            instance
                .tools
                .register_tool(Arc::new(crate::agent::CodeAstSearch::new(
                    instance.db.clone(),
                )));
        } else {
            instance.tools.unregister_tool("code_ast");
        }

        instance
            .tools
            .set_builtin_enabled("ssh", config.ssh.enabled);

        sync_code_index_tools(&instance, &config);

        sync_computer_use(&instance, &config, self.data_dir(), self.bus());

        sync_xdebug(&instance, &config);

        if config.code_graph.enabled {
            if tool_cfg.is_enabled("code_graph_depends") {
                instance
                    .tools
                    .register_tool(Arc::new(crate::agent::CodeGraphDepends));
            } else {
                instance.tools.unregister_tool("code_graph_depends");
            }
            if tool_cfg.is_enabled("code_graph_dependents") {
                instance
                    .tools
                    .register_tool(Arc::new(crate::agent::CodeGraphDependents));
            } else {
                instance.tools.unregister_tool("code_graph_dependents");
            }
            if tool_cfg.is_enabled("code_graph_impact") {
                instance
                    .tools
                    .register_tool(Arc::new(crate::agent::CodeGraphImpact));
            } else {
                instance.tools.unregister_tool("code_graph_impact");
            }
        } else {
            instance.tools.unregister_tool("code_graph_depends");
            instance.tools.unregister_tool("code_graph_dependents");
            instance.tools.unregister_tool("code_graph_impact");
        }

        let specs = McpServerSpec::parse_all(&config.mcp);
        let runtimes = Runtimes::from_config(&config.runtimes);
        let mcp_tools = instance.mcp.sync(&specs, &runtimes).await;
        instance.tools.set_mcp_tools(mcp_tools);
        apply_tool_config(&instance);

        bebok_cli_agents::invalidate_profile_cache();

        self.bus.publish(crate::event::Event::new(
            "config.changed",
            &instance.directory,
            "",
        ));

        Ok(instance)
    }

    pub async fn create_session(
        &self,
        directory: &str,
        agent: &str,
        model: Option<&str>,
    ) -> Result<Arc<SessionState>> {
        let instance = self.get_or_create_instance(directory).await?;

        let mut session = Session::new(instance.directory.clone(), agent);
        session.model = model.map(str::to_string);

        self.spawn_session(&instance, session).await
    }

    pub async fn create_worktree_session(
        &self,
        root: &str,
        branch: &str,
        base: Option<&str>,
        agent: &str,
        model: Option<&str>,
    ) -> Result<(Arc<SessionState>, PathBuf)> {
        let root_path = PathBuf::from(normalize_path(Path::new(root)));
        let path = crate::git::add_worktree(&root_path, branch, base)
            .await
            .map_err(CoreError::from)?;
        let directory = path.to_string_lossy().to_string();
        let session = self.create_session(&directory, agent, model).await?;
        Ok((session, path))
    }

    pub async fn continue_last_session(
        &self,
        directory: &str,
    ) -> Result<Option<Arc<SessionState>>> {
        let sessions = self.list_sessions(directory).await;
        let Some(last) = sessions.into_iter().next() else {
            return Ok(None);
        };
        Ok(Some(self.open_session(last.id).await?))
    }

    pub async fn open_session(&self, id: Uuid) -> Result<Arc<SessionState>> {
        if let Some(state) = self.sessions.read().await.get(&id) {
            return Ok(state.clone());
        }

        let meta = self
            .meta
            .read()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| CoreError::SessionNotFound(id.to_string()))?;

        let instance = self.get_or_create_instance(&meta.directory).await?;
        let inst_dir = persist::instance_dir(self.data_dir(), &meta.directory);
        let disk_dir = persist::session_dir(&inst_dir, meta.id);

        let state = Arc::new(
            SessionState::new(meta, inst_dir, disk_dir, instance.config_snapshot())
                .with_live_config(instance.config.clone()),
        );

        let mut messages = Vec::new();
        loop {
            let path = persist::message_path(state.disk_dir(), messages.len());
            match persist::load_message(&path) {
                Some(m) => messages.push(m),
                None => break,
            }
        }
        let mut repaired = false;
        for msg in &mut messages {
            if msg.role != crate::session::Role::Assistant {
                continue;
            }
            for part in &mut msg.parts {
                if let Part::Tool {
                    state: tool_state, ..
                } = part
                    && matches!(
                        tool_state,
                        ToolState::Running { .. } | ToolState::Pending { .. }
                    )
                {
                    let input = tool_state.input().clone();
                    *tool_state = ToolState::Error {
                        input,
                        error: "interrupted by engine restart".to_string(),
                    };
                    repaired = true;
                }
            }
        }

        if repaired {
            for (i, msg) in messages.iter().enumerate() {
                if let Err(e) = persist::persist_message(state.disk_dir(), i, msg).await {
                    tracing::warn!("failed to persist repaired message {i}: {e}");
                }
            }
        }

        let count = messages.len();
        *state.messages.write().await = messages;
        state.note_message_index(count);

        self.sessions.write().await.insert(id, state.clone());
        Ok(state)
    }

    pub async fn create_subagent_session(
        &self,
        parent: &SessionState,
        agent: &str,
        model: Option<&str>,
        alias: Option<&str>,
    ) -> Result<Arc<SessionState>> {
        let instance = self.get_or_create_instance(parent.directory()).await?;
        let parent_id = parent.id();
        let parent_len = parent.messages_snapshot().await.len();
        let mut session = Session::new(parent.directory(), agent);
        session.model = model.map(str::to_string);
        session.alias = alias.map(str::to_string);
        session.parent = Some((parent_id, parent_len.saturating_sub(1)));
        session.subagent = true;
        self.spawn_session(&instance, session).await
    }

    pub async fn list_sessions(&self, directory: &str) -> Vec<Session> {
        let normalized = normalize_directory(directory);
        let root = Path::new(&normalized);
        let mut sessions: Vec<Session> = self
            .meta
            .read()
            .await
            .values()
            .filter(|s| {
                s.directory == normalized
                    || crate::git::is_worktree_of(Path::new(&s.directory), root)
            })
            .cloned()
            .collect();
        let live = {
            let states = self.sessions.read().await;
            sessions
                .iter()
                .map(|session| states.get(&session.id).cloned())
                .collect::<Vec<_>>()
        };
        for (session, state) in sessions.iter_mut().zip(live) {
            if let Some(state) = state {
                *session = state.meta_snapshot().await;
            }
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.created_at));
        sessions
    }

    pub async fn session_meta(&self, id: Uuid) -> Result<Session> {
        if let Some(state) = self.sessions.read().await.get(&id) {
            return Ok(state.meta_snapshot().await);
        }
        self.meta
            .read()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| CoreError::SessionNotFound(id.to_string()))
    }

    pub async fn descendant_sessions(&self, id: Uuid) -> Vec<crate::session::Session> {
        let Ok(root) = self.session_meta(id).await else {
            return Vec::new();
        };
        let mut all = self.list_sessions(&root.directory).await;
        all.sort_by_key(|s| s.created_at);
        let mut out: Vec<crate::session::Session> = Vec::new();
        let mut frontier = vec![id];
        let mut seen = std::collections::HashSet::new();
        seen.insert(id);
        for _ in 0..16 {
            if frontier.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for s in &all {
                if let Some((parent, _)) = s.parent
                    && frontier.contains(&parent)
                    && seen.insert(s.id)
                {
                    next.push(s.id);
                    out.push(s.clone());
                }
            }
            frontier = next;
        }
        out
    }

    pub async fn pending_permissions(&self, directory: &str) -> Vec<serde_json::Value> {
        let normalized = normalize_directory(directory);
        let sessions: Vec<Arc<SessionState>> = self
            .sessions
            .read()
            .await
            .values()
            .filter(|session| session.directory() == normalized)
            .cloned()
            .collect();
        let mut asks = Vec::new();
        for session in sessions {
            for mut ask in session.pending_permission_requests().await {
                ask["sessionID"] = serde_json::json!(session.id().to_string());
                ask["directory"] = serde_json::json!(session.directory());
                asks.push(ask);
            }
        }
        asks
    }

    pub async fn resolve_pending_matching(
        &self,
        directory: &str,
        rule: &str,
        except: &str,
    ) -> usize {
        let normalized = normalize_directory(directory);
        let sessions: Vec<Arc<SessionState>> = self
            .sessions
            .read()
            .await
            .values()
            .filter(|session| session.directory() == normalized)
            .cloned()
            .collect();
        let mut resolved = 0;
        for session in sessions {
            for ask in session.pending_permission_requests().await {
                let Some(request_id) = ask.get("requestID").and_then(|v| v.as_str()) else {
                    continue;
                };
                if request_id == except {
                    continue;
                }
                let tool = ask.get("toolName").and_then(|v| v.as_str()).unwrap_or("");
                let input = ask.get("input").cloned().unwrap_or(serde_json::Value::Null);
                let call = crate::permission::call_string(tool, &input);
                if !PermissionEngine::rule_matches(rule, &call) {
                    continue;
                }
                if session
                    .resolve_permission_request(
                        request_id,
                        crate::permission::PermissionAnswer {
                            allow: true,
                            always: false,
                        },
                    )
                    .await
                    == crate::permission::ResolveOutcome::Resolved
                {
                    resolved += 1;
                }
            }
        }
        resolved
    }
}

impl Default for InstanceStore {
    fn default() -> Self {
        Self::build_with(data_root())
    }
}

fn configure_browser(root: &Path, cfg: &config::ResolvedConfig) {
    bebok_tools::browser::configure(
        root,
        bebok_tools::browser::BrowserSettings::from_config(&cfg.browser),
    );
}

fn sync_xdebug(instance: &Instance, config: &crate::config::ResolvedConfig) {
    let cfg = crate::xdebug::XdebugConfig::resolve(&instance.root, &config.xdebug);
    let enabled = cfg.enabled;
    crate::xdebug::XdebugManager::global().configure(&instance.root, cfg);
    if enabled {
        for tool in crate::agent::xdebug_tools::xdebug_tools() {
            instance.tools.register_tool(tool);
        }
    } else {
        for name in crate::agent::xdebug_tools::XDEBUG_TOOL_NAMES {
            instance.tools.unregister_tool(name);
        }
    }
}

fn sync_code_index_tools(instance: &Instance, config: &crate::config::ResolvedConfig) {
    let settings = crate::code_index::IndexSettings::from_config(config);
    if settings.enabled {
        instance
            .tools
            .register_tool(Arc::new(crate::agent::CodeIndexStatus));
        instance
            .tools
            .register_tool(Arc::new(crate::agent::CodeIndexSearch));
    } else {
        instance.tools.unregister_tool("code_index_status");
        instance.tools.unregister_tool("code_index_search");
        crate::code_index::CodeIndexManager::global().release(&instance.root);
    }
}

/// Register or drop the `computer` tool for a project and make sure the
/// process-global frame sink is installed (installed once, whatever the
/// number of instances).
///
/// The tool's `locate` action is wired to the on-machine vision model named
/// by `computer_use.model`; an empty model leaves the tool usable for
/// screenshots and pointer input and makes `locate` answer with a clear
/// configuration message.
fn sync_computer_use(
    instance: &Instance,
    config: &crate::config::ResolvedConfig,
    data_dir: &Path,
    bus: EventBus,
) {
    if config.computer_use.enabled {
        ensure_computer_frame_sink();
        let tool = bebok_tools::computer::ComputerTool::new(
            config.computer_use.display,
            config.computer_use.max_steps,
        )
        .with_locator(computer_locator(
            config.computer_use.model.clone(),
            data_dir.to_path_buf(),
            config.local_models.llama_server_path.clone(),
            bus,
        ));
        instance.tools.register_tool(Arc::new(tool));
    } else {
        instance.tools.unregister_tool("computer");
    }
}

/// The vision bridge behind the `computer` tool's `locate` action: the tool
/// stays free of local-model knowledge, the engine injects the model named by
/// `computer_use.model` here.
pub(crate) fn computer_locator(
    model: String,
    data_dir: PathBuf,
    llama_override: String,
    bus: EventBus,
) -> bebok_tools::computer::Locator {
    Arc::new(move |instruction, frame, display| {
        let model = model.clone();
        let data_dir = data_dir.clone();
        let llama_override = llama_override.clone();
        let bus = bus.clone();
        Box::pin(async move {
            let model = model.trim().to_string();
            if model.is_empty() {
                return Err(
                    "computer_use.model is empty - set it to a local vision model \
                     (e.g. \"local/minicpm-v-4.7-1b\") to use `locate`"
                        .to_string(),
                );
            }
            ensure_local_vision_running(&data_dir, &model, &llama_override, &bus).await?;
            let hit =
                crate::local_model::vision::locate(&model, &instruction, &frame, display).await?;
            Ok(bebok_tools::computer::Located {
                model,
                x1: hit.x1,
                y1: hit.y1,
                x2: hit.x2,
                y2: hit.y2,
                cx: hit.cx,
                cy: hit.cy,
            })
        })
    })
}

/// Start the local vision server for `model` when it is not up yet, so a
/// `locate` call works without the user starting it by hand. Anything that is
/// not a known local model is left alone for the caller to report.
async fn ensure_local_vision_running(
    data_dir: &Path,
    model: &str,
    llama_override: &str,
    bus: &EventBus,
) -> std::result::Result<(), String> {
    if crate::local_model::running_port_for_model(model).is_some() {
        return Ok(());
    }
    let id = model.strip_prefix("local/").unwrap_or(model);
    let Some(m) = crate::local_model::find(id) else {
        return Ok(());
    };
    crate::local_model::start_model(data_dir, m.id, llama_override, bus.clone())
        .await
        .map(|_| ())
        .map_err(|e| format!("cannot start the local vision model '{}': {e}", m.id))
}

/// Re-derive the registry's per-tool state from the resolved config:
pub const DELEGATION_TOOL_NAMES: &[&str] = &[
    "task",
    "fleet",
    "task_status",
    "task_wait",
    "task_cancel",
    "task_report",
];

fn register_delegation_tools(instance: &Instance, weak: &Weak<InstanceStore>) {
    instance
        .tools
        .register_tool(Arc::new(crate::agent::task_tool::TaskTool::new(
            weak.clone(),
        )));
    instance
        .tools
        .register_tool(Arc::new(crate::agent::fleet_tool::FleetTool::new(
            weak.clone(),
        )));
    instance
        .tools
        .register_tool(Arc::new(crate::agent::TaskStatusTool::new(weak.clone())));
    instance
        .tools
        .register_tool(Arc::new(crate::agent::TaskWaitTool::new(weak.clone())));
    instance
        .tools
        .register_tool(Arc::new(crate::agent::TaskCancelTool::new(weak.clone())));
    instance
        .tools
        .register_tool(Arc::new(crate::agent::TaskReportTool::new(weak.clone())));
}

impl InstanceStore {
    pub fn ensure_delegation_tools(&self, instance: &Instance) -> bool {
        let Some(weak) = self.self_weak.get() else {
            return false;
        };
        let missing = DELEGATION_TOOL_NAMES
            .iter()
            .any(|n| !instance.tools.is_disabled(n) && instance.tools.get(n).is_none());
        if missing {
            register_delegation_tools(instance, weak);
        }
        missing
    }

    pub fn supports_delegation(&self) -> bool {
        self.self_weak.get().is_some()
    }
}

fn apply_tool_config(instance: &Instance) {
    let cfg = instance.config_snapshot();
    let tools = &instance.tools;
    tools.clear_disabled();
    tools.clear_description_overrides();
    tools.set_builtin_enabled("ssh", cfg.ssh.enabled);
    let map = crate::tool_config::ToolConfigMap::parse(&cfg.tool_config);
    if map.is_empty() {
        return;
    }
    for (name, entry) in map.iter() {
        tools.set_enabled(name, entry.enabled);
        tools.set_description_override(name, entry.description.as_deref());
    }
}

fn install_ssh_prompt_sink(bus: EventBus) {
    bebok_tools::SshRegistry::global().set_prompt_sink(Arc::new(
        move |prompt: bebok_tools::SshPrompt| {
            let properties = serde_json::to_value(&prompt).unwrap_or(serde_json::Value::Null);
            bus.publish(
                crate::event::Event::new("ssh.prompt", &prompt.directory, &prompt.session_id)
                    .with_properties(properties),
            );
        },
    ));
}

/// Bus the process-global computer frame sink publishes to (the sink itself
/// is installed once, the bus follows the most recently built store).
static COMPUTER_FRAME_BUS: std::sync::RwLock<Option<EventBus>> = std::sync::RwLock::new(None);
static COMPUTER_FRAME_SINK: std::sync::OnceLock<()> = std::sync::OnceLock::new();

fn install_computer_frame_sink(bus: EventBus) {
    if let Ok(mut guard) = COMPUTER_FRAME_BUS.write() {
        *guard = Some(bus);
    }
    ensure_computer_frame_sink();
}

fn ensure_computer_frame_sink() {
    COMPUTER_FRAME_SINK.get_or_init(|| {
        bebok_tools::computer::set_frame_sink(Arc::new(|frame: bebok_tools::computer::Frame| {
            let (directory, session_id) = (frame.directory.clone(), frame.session_id.clone());
            let properties = serde_json::to_value(&frame).unwrap_or(serde_json::Value::Null);
            let bus = COMPUTER_FRAME_BUS.read().ok().and_then(|b| b.clone());
            if let Some(bus) = bus {
                bus.publish(crate::event::Event::computer_frame(
                    &directory,
                    &session_id,
                    properties,
                ));
            }
        }));
    });
}

fn install_browser_frame_sink(bus: EventBus) {
    bebok_tools::browser::set_frame_sink(Arc::new(move |frame: bebok_tools::browser::Frame| {
        let (directory, session_id) = (frame.directory.clone(), frame.session_id.clone());
        let properties = serde_json::to_value(&frame).unwrap_or(serde_json::Value::Null);
        bus.publish(
            crate::event::Event::new("browser.frame", &directory, &session_id)
                .with_properties(properties),
        );
    }));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{InstanceStore, sync_computer_use};
    use crate::permission::{PermissionAnswer, ResolveOutcome};

    #[tokio::test]
    async fn list_sessions_uses_current_metadata_and_survives_restart() {
        let base = std::env::temp_dir().join(format!("bebok-list-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let data = base.join("data");
        let store = InstanceStore::with_data_dir(data.clone());
        let session = store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        session.set_title_if_empty("Build Studio Board").await;
        session.touch().await;
        session.add_usage(17, 3, None, None, None).await;

        for store in [store, InstanceStore::with_data_dir(data)] {
            let listed = store.list_sessions(project.to_str().unwrap()).await;
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].title.as_deref(), Some("Build Studio Board"));
            assert_eq!(listed[0].usage.input_tokens, 17);
            assert_eq!(listed[0].usage.output_tokens, 3);
        }

        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn worktree_session_creates_a_git_worktree_and_lists_under_the_root() {
        if !crate::git::git_available().await {
            eprintln!("skipping: git not on PATH");
            return;
        }
        let base = std::env::temp_dir().join(format!("bebok-wt-session-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["symbolic-ref", "HEAD", "refs/heads/main"],
            vec!["config", "user.email", "bebok@example.com"],
            vec!["config", "user.name", "Bebok Test"],
            vec!["config", "commit.gpgsign", "false"],
            vec!["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let out = crate::git::run(&project, &args).await.expect("git spawns");
            assert!(out.success, "git {args:?}: {}", out.stderr);
        }

        let store = InstanceStore::with_data_dir(base.join("data"));
        let (session, path) = store
            .create_worktree_session(
                project.to_str().unwrap(),
                "bebok/session-abc",
                None,
                "code",
                None,
            )
            .await
            .unwrap();
        assert!(
            path.join(".git").exists(),
            "a real worktree has a .git link file"
        );
        assert_eq!(
            std::fs::canonicalize(&path).unwrap(),
            std::fs::canonicalize(
                crate::git::worktrees_dir(&project)
                    .join("bebok")
                    .join("session-abc")
            )
            .unwrap()
        );
        assert_eq!(session.directory(), crate::util::normalize_path(&path));
        let info = crate::git::worktree_info(std::path::Path::new(session.directory())).unwrap();
        assert_eq!(info.branch, "bebok/session-abc");

        let listed = store.list_sessions(project.to_str().unwrap()).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, session.id());
        assert_eq!(store.list_sessions(session.directory()).await.len(), 1);

        store
            .create_session(project.to_str().unwrap(), "code", None)
            .await
            .unwrap();
        assert_eq!(
            store.list_sessions(project.to_str().unwrap()).await.len(),
            2
        );
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(
            store
                .list_sessions(other.to_str().unwrap())
                .await
                .is_empty()
        );

        let meta = store.delete_session(session.id()).await.unwrap();
        assert_eq!(meta.directory, session.directory());
        assert!(
            path.join(".git").exists(),
            "worktree survives session deletion"
        );

        let _ = crate::git::remove_worktree(&project, &path).await;
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn pending_permissions_include_child_sessions_and_disappear_after_resolution() {
        let base = std::env::temp_dir().join(format!("bebok-permissions-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let parent = store
            .create_session(project.to_str().unwrap(), "orchestrator", None)
            .await
            .unwrap();
        let child = store
            .create_subagent_session(&parent, "code", None, Some("test"))
            .await
            .unwrap();
        let (sender, _receiver) = tokio::sync::oneshot::channel();
        child
            .register_permission_request(
                "ask-1",
                sender,
                serde_json::json!({"requestID": "ask-1", "tool": "bash", "input": {"command": "echo ok"}}),
            )
            .await;

        let asks = store.pending_permissions(project.to_str().unwrap()).await;
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0]["requestID"], "ask-1");
        assert_eq!(asks[0]["sessionID"], child.id().to_string());
        assert_eq!(asks[0]["directory"], child.directory());
        assert_eq!(asks[0]["tool"], "bash");

        assert_eq!(
            child
                .resolve_permission_request(
                    "ask-1",
                    PermissionAnswer {
                        allow: true,
                        always: false
                    }
                )
                .await,
            ResolveOutcome::Resolved
        );
        assert!(
            store
                .pending_permissions(project.to_str().unwrap())
                .await
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn always_allow_on_parent_auto_allows_child_requests() {
        use crate::permission::Verdict;
        let base = std::env::temp_dir().join(format!("bebok-always-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let dir = project.to_str().unwrap();
        let parent = store.create_session(dir, "code", None).await.unwrap();
        let child_a = store
            .create_subagent_session(&parent, "code", None, Some("api-orders"))
            .await
            .unwrap();
        let child_b = store
            .create_subagent_session(&parent, "code", None, Some("frontend"))
            .await
            .unwrap();
        let instance = store.get_or_create_instance(dir).await.unwrap();
        let engine = instance.permission.clone();
        engine.set_yolo(false);

        let first = engine.evaluate(
            None,
            "write_file",
            &serde_json::json!({ "path": "apps/api/src/orders.ts", "content": "x" }),
            false,
        );
        assert_eq!(first.verdict, Verdict::Ask);
        assert_eq!(first.pattern, "write_file(apps/api/src/orders.ts)");
        assert_eq!(first.suggested_rule, "write_file(*)");

        let (sender_b, receiver_b) = tokio::sync::oneshot::channel();
        child_b
            .register_permission_request(
                "ask-b",
                sender_b,
                serde_json::json!({
                    "requestID": "ask-b",
                    "toolName": "write_file",
                    "input": { "path": "apps/frontend/src/app.ts", "content": "y" },
                    "suggestedRule": "write_file(*)",
                }),
            )
            .await;
        let (sender_c, mut receiver_c) = tokio::sync::oneshot::channel();
        child_b
            .register_permission_request(
                "ask-c",
                sender_c,
                serde_json::json!({
                    "requestID": "ask-c",
                    "toolName": "bash",
                    "input": { "command": "npm test" },
                    "suggestedRule": "bash(*)",
                }),
            )
            .await;

        engine.always_allow(&first.suggested_rule).unwrap();
        let settled = store
            .resolve_pending_matching(dir, &first.suggested_rule, "ask-a")
            .await;
        assert_eq!(settled, 1);
        let answer = receiver_b.await.unwrap();
        assert!(answer.allow && !answer.always);
        assert!(receiver_c.try_recv().is_err(), "bash ask stays pending");

        for (session, path) in [
            (&child_a, "apps/api/src/orders.spec.ts"),
            (&parent, "README.md"),
        ] {
            let _ = session;
            let eval = engine.evaluate(
                None,
                "write_file",
                &serde_json::json!({ "path": path, "content": "z" }),
                false,
            );
            assert_eq!(eval.verdict, Verdict::Allow, "{path}");
            assert_eq!(eval.pattern, "write_file(*)");
        }
        let rules = crate::permission::store::read_rules_at(
            &store.config_db_path(),
            &crate::config::store::project_scope(&project),
        );
        let patterns: Vec<&str> = rules.iter().map(|r| r.pattern.as_str()).collect();
        assert!(patterns.contains(&"write_file(*)"), "{patterns:?}");
        assert!(
            !patterns.iter().any(|p| p.contains("orders.ts")),
            "{patterns:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn empty_directory_resolves_to_global_instance() {
        let base = std::env::temp_dir().join(format!("bebok-global-{}", uuid::Uuid::new_v4()));
        let data = base.join("data");
        let store = InstanceStore::with_data_dir(data.clone());

        let instance = store.get_or_create_instance("").await.unwrap();
        assert_eq!(
            instance.directory, "__global__",
            "empty directory must map to __global__ key"
        );
        assert_eq!(
            instance.root,
            data.join("global"),
            "root must be data_dir/global/"
        );
        assert!(
            instance.root.exists(),
            "data_dir/global/ must be created on first access"
        );

        let session = store.create_session("", "code", None).await.unwrap();
        assert_eq!(session.directory(), "__global__");
        let listed = store.list_sessions("__global__").await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, session.id());

        let again = store.get_or_create_instance("").await.unwrap();
        assert!(std::sync::Arc::ptr_eq(&instance, &again));

        let ws = store.get_or_create_instance("   ").await.unwrap();
        assert!(std::sync::Arc::ptr_eq(&instance, &ws));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn global_instance_rejects_path_escape() {
        let base =
            std::env::temp_dir().join(format!("bebok-global-escape-{}", uuid::Uuid::new_v4()));
        let data = base.join("data");
        let store = InstanceStore::with_data_dir(data.clone());
        let instance = store.get_or_create_instance("").await.unwrap();

        let result = bebok_tools::resolve_in_root(&instance.root, "../x");
        assert!(result.is_err(), "../x must be rejected in global sandbox");
        assert!(
            result.unwrap_err().contains("escapes"),
            "error must mention escape"
        );

        tokio::fs::create_dir_all(instance.root.join("sub"))
            .await
            .unwrap();
        assert!(
            bebok_tools::resolve_in_root(&instance.root, "sub/file.txt").is_ok(),
            "relative path inside global sandbox must be accepted"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn ssh_tool_follows_the_config_toggle() {
        let base = std::env::temp_dir().join(format!("bebok-ssh-gate-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(project.join(".bebok")).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let has_ssh = |inst: &Arc<crate::store::instance::Instance>| {
            inst.tools.names().iter().any(|n| n == "ssh")
        };

        let instance = store
            .get_or_create_instance(project.to_str().unwrap())
            .await
            .unwrap();
        assert!(
            has_ssh(&instance),
            "ssh tool missing from the default config"
        );

        crate::config::store::write_delta_at(
            &store.config_db_path(),
            &crate::config::store::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{ "ssh": { "enabled": false } }"#)
                .unwrap(),
        )
        .unwrap();
        let reloaded = store
            .reload_instance(project.to_str().unwrap())
            .await
            .unwrap();
        assert!(!has_ssh(&reloaded), "ssh tool registered while disabled");

        crate::config::store::write_delta_at(
            &store.config_db_path(),
            &crate::config::store::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{ "ssh": false }"#).unwrap(),
        )
        .unwrap();
        let bare = store
            .reload_instance(project.to_str().unwrap())
            .await
            .unwrap();
        assert!(!has_ssh(&bare), "`ssh: false` did not disable the tool");

        crate::config::store::write_delta_at(
            &store.config_db_path(),
            &crate::config::store::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{ "ssh": { "enabled": true } }"#)
                .unwrap(),
        )
        .unwrap();
        let back = store
            .reload_instance(project.to_str().unwrap())
            .await
            .unwrap();
        assert!(has_ssh(&back), "ssh tool missing after re-enable");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn code_graph_tools_follow_the_config_toggle() {
        let base = std::env::temp_dir().join(format!("bebok-cg-gate-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(project.join(".bebok")).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));

        let names = |inst: &std::sync::Arc<crate::store::instance::Instance>| inst.tools.names();

        let instance = store
            .get_or_create_instance(project.to_str().unwrap())
            .await
            .unwrap();
        let initial = names(&instance);
        for tool in [
            "code_graph_depends",
            "code_graph_dependents",
            "code_graph_impact",
        ] {
            assert!(
                !initial.contains(&tool.to_string()),
                "{tool} registered while disabled"
            );
        }

        crate::config::store::write_delta_at(
            &store.config_db_path(),
            &crate::config::store::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{ "code_graph": { "enabled": true } }"#)
                .unwrap(),
        )
        .unwrap();
        let reloaded = store
            .reload_instance(project.to_str().unwrap())
            .await
            .unwrap();
        let after = names(&reloaded);
        for tool in [
            "code_graph_depends",
            "code_graph_dependents",
            "code_graph_impact",
        ] {
            assert!(
                after.contains(&tool.to_string()),
                "{tool} missing after enable"
            );
        }

        crate::config::store::write_delta_at(
            &store.config_db_path(),
            &crate::config::store::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{ "code_graph": { "enabled": false } }"#)
                .unwrap(),
        )
        .unwrap();
        let off = store
            .reload_instance(project.to_str().unwrap())
            .await
            .unwrap();
        let final_names = names(&off);
        for tool in [
            "code_graph_depends",
            "code_graph_dependents",
            "code_graph_impact",
        ] {
            assert!(
                !final_names.contains(&tool.to_string()),
                "{tool} still registered after disable"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn startup_seeds_sessions_from_the_mirror_once_imported() {
        let base = std::env::temp_dir().join(format!("bebok-seed-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let data = base.join("data");
        let (id, meta_file) = {
            let store = InstanceStore::with_data_dir(data.clone());
            let s = store
                .create_session(project.to_str().unwrap(), "code", None)
                .await
                .unwrap();
            s.append_user_message("hi").await.unwrap();
            (
                s.id(),
                crate::session::persist::session_meta_path(s.disk_dir()),
            )
        };
        std::fs::write(&meta_file, b"{broken").unwrap();

        let store = InstanceStore::with_data_dir(data);
        let listed = store.list_sessions(project.to_str().unwrap()).await;
        assert!(listed.iter().any(|s| s.id == id), "seeded from bebok.db");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Registration and schema only: no screen is touched, so this runs on a
    /// headless CI runner too.
    #[tokio::test]
    async fn computer_tool_is_registered_with_the_locate_action() {
        let base = std::env::temp_dir().join(format!("bebok-cu-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let instance = store
            .get_or_create_instance(project.to_str().unwrap())
            .await
            .unwrap();

        let mut cfg = instance.config_snapshot();
        cfg.computer_use.enabled = true;
        sync_computer_use(&instance, &cfg, store.data_dir(), store.bus());
        let tool = instance.tools.get("computer").expect("computer tool");
        let schema = tool.parameters_schema();
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum");
        assert!(
            actions.iter().any(|a| a == "locate"),
            "locate is advertised: {schema}"
        );

        cfg.computer_use.enabled = false;
        sync_computer_use(&instance, &cfg, store.data_dir(), store.bus());
        assert!(instance.tools.get("computer").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// End-to-end: the real vision model on the real screen. Runs ONLY on a
    /// machine where the local vision model is already running (started from
    /// Settings -> Local models) AND a monitor is capturable; everywhere else
    /// (CI runners included) it skips instead of failing.
    #[tokio::test]
    async fn computer_locate_works_on_the_real_screen_and_vision_model() {
        const VISION_MODEL: &str = "local/minicpm-v-4.7-1b";
        if crate::local_model::running_port_for_model(VISION_MODEL).is_none() {
            eprintln!("skipping: local vision model {VISION_MODEL} is not running");
            return;
        }
        let screen = tokio::task::spawn_blocking(|| {
            use bebok_tools::computer::FrameSource;
            bebok_tools::computer::XcapSource.geometry(0)
        })
        .await
        .unwrap();
        let Ok(_screen) = screen else {
            eprintln!("skipping: no capturable monitor on this host");
            return;
        };

        let base = std::env::temp_dir().join(format!("bebok-cu-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let instance = store
            .get_or_create_instance(project.to_str().unwrap())
            .await
            .unwrap();

        let mut cfg = instance.config_snapshot();
        cfg.computer_use.enabled = true;
        cfg.computer_use.model = VISION_MODEL.to_string();
        sync_computer_use(&instance, &cfg, store.data_dir(), store.bus());
        let tool = instance.tools.get("computer").expect("computer tool");
        let session = "cu-locate-e2e";
        let ctx = bebok_tools::ToolCtx {
            root: project.clone(),
            session_id: session.to_string(),
            abort: tokio_util::sync::CancellationToken::new(),
        };
        let out = tool
            .execute(
                ctx,
                serde_json::json!({"action": "locate", "instruction": "the tallest button"}),
            )
            .await;
        bebok_tools::computer::forget_session(session);
        let _ = std::fs::remove_dir_all(&base);

        let s = out
            .structured
            .unwrap_or_else(|| panic!("no structured output: {}", out.text));
        assert_eq!(s["model"], serde_json::json!(VISION_MODEL));
        assert_eq!(s["coordinates"], serde_json::json!("pixels"));
        let num = |k: &str| {
            s[k].as_f64()
                .unwrap_or_else(|| panic!("`{k}` must be a number: {s}"))
        };
        let (x1, y1, x2, y2) = (num("x1"), num("y1"), num("x2"), num("y2"));
        let (cx, cy) = (num("cx"), num("cy"));
        assert!(
            x1 <= cx && cx <= x2 && y1 <= cy && cy <= y2,
            "center must sit inside the box: {s}"
        );
        assert!(cx >= 0.0 && cy >= 0.0, "center off-frame: {s}");
    }

    /// The locator the engine injects into the `computer` tool: an unset
    /// `computer_use.model` is a configuration error. Pure — the closure is
    /// called with a fabricated frame, so nothing is captured and nothing is
    /// dialled.
    #[tokio::test]
    async fn computer_locator_reports_an_unset_model() {
        let frame = bebok_tools::computer::Frame {
            session_id: "s".into(),
            directory: ".".into(),
            media_type: "image/jpeg".into(),
            data: String::new(),
            width: 1280,
            height: 720,
            seq: 1,
        };
        let locator = super::computer_locator(
            "  ".into(),
            std::env::temp_dir(),
            String::new(),
            crate::event::EventBus::default(),
        );
        let err = locator("the Save button".into(), frame, 0)
            .await
            .expect_err("an empty model must be rejected before any request");
        assert!(err.contains("computer_use.model is empty"), "got: {err}");
    }
}
