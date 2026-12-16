use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use serde_json::Value;
use tokio::sync::{Mutex, RwLock, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::config::ResolvedConfig;
use crate::error::Result;
use crate::permission::{CachedDecision, DecisionKey, PermissionAnswer, ResolveOutcome};
use crate::session::persist;
use crate::session::{Message, Session};

/// Active child task info (emitted with `task.started`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ChildTask {
    #[serde(rename = "taskID")]
    pub task_id: String,
    pub description: String,
    #[serde(rename = "childSessionID")]
    pub child_session_id: String,
    pub name: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_hash: Option<u64>,
    pub status: String,
    pub background: bool,
    #[serde(default)]
    pub restarts: u32,
}

fn normalize_prompt(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Hash identifying one `task` spawn intent (normalised prompt + agent).
pub fn task_prompt_hash(prompt: &str, agent: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in normalize_prompt(prompt).bytes().chain([0xFF]) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in agent.trim().to_ascii_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// WP-DELEGATION: outcome of one finished child task, kept on the parent so
/// `task_wait` / `task_status` can hand it to the model after the fact
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskResult {
    #[serde(rename = "taskID")]
    pub task_id: String,
    pub name: String,
    pub agent: String,
    #[serde(rename = "childSessionID")]
    pub child_session_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(rename = "endedAt")]
    pub ended_at: i64,
    pub collected: bool,
}

#[derive(Default)]
struct SteerQueue {
    open: bool,
    items: Vec<String>,
}

struct PendingPermissionRequest {
    sender: oneshot::Sender<PermissionAnswer>,
    properties: Value,
}

/// Per-session runtime state (metadata + transcript + turn lock).
pub struct SessionState {
    id: Uuid,
    directory: String,
    #[allow(dead_code)]
    pub(crate) instance_dir: PathBuf,
    disk_dir: PathBuf,
    config: ResolvedConfig,
    /// The owning instance's *live* config (F7-7), so a tool-safety
    /// re-categorization saved in Settings applies to the next call of an
    /// already-open session without reopening it. `None` only in unit tests
    /// that build a bare state; `config` above stays the per-session snapshot
    /// everything else reads.
    live_config: Option<std::sync::Arc<std::sync::RwLock<ResolvedConfig>>>,
    pub(crate) meta: RwLock<Session>,
    pub(crate) messages: RwLock<Vec<Message>>,
    pub(crate) max_message_index: AtomicUsize,
    activity: AtomicU64,
    pub turn: Mutex<()>,
    running: AtomicBool,
    abort: Mutex<Option<CancellationToken>>,
    fleet_requested: AtomicBool,
    steer: std::sync::Mutex<SteerQueue>,
    subagent_model_uses: std::sync::Mutex<HashMap<(String, String), u32>>,
    cli_input: bebok_cli_agents::CliInputSlot,
    pending_asks: Mutex<HashMap<String, PendingPermissionRequest>>,
    decision_cache: Mutex<HashMap<DecisionKey, CachedDecision>>,
    child_tasks: Mutex<HashMap<String, (CancellationToken, ChildTask)>>,
    child_names: Mutex<HashSet<String>>,
    child_name_counter: Mutex<u64>,
    task_results: Mutex<Vec<TaskResult>>,
    task_done: tokio::sync::Notify,
    child_slots: crate::agent::delegation::SlotGate,
}

impl SessionState {
    pub(crate) fn new(
        meta: Session,
        #[allow(dead_code)] instance_dir: PathBuf,
        disk_dir: PathBuf,
        config: ResolvedConfig,
    ) -> Self {
        Self {
            id: meta.id,
            directory: meta.directory.clone(),
            instance_dir,
            disk_dir,
            config,
            live_config: None,
            meta: RwLock::new(meta),
            messages: RwLock::new(Vec::new()),
            max_message_index: AtomicUsize::new(0),
            activity: AtomicU64::new(0),
            turn: Mutex::new(()),
            running: AtomicBool::new(false),
            abort: Mutex::new(None),
            fleet_requested: AtomicBool::new(false),
            steer: std::sync::Mutex::new(SteerQueue::default()),
            subagent_model_uses: std::sync::Mutex::new(HashMap::new()),
            cli_input: Default::default(),
            pending_asks: Mutex::new(HashMap::new()),
            decision_cache: Mutex::new(HashMap::new()),
            child_tasks: Mutex::new(HashMap::new()),
            child_names: Mutex::new(HashSet::new()),
            child_name_counter: Mutex::new(1),
            task_results: Mutex::new(Vec::new()),
            task_done: tokio::sync::Notify::new(),
            child_slots: crate::agent::delegation::SlotGate::new(),
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn directory(&self) -> &str {
        &self.directory
    }

    pub fn disk_dir(&self) -> &Path {
        &self.disk_dir
    }

    pub fn config_snapshot(&self) -> ResolvedConfig {
        self.config.clone()
    }

    pub fn collab_enabled(&self) -> bool {
        match &self.live_config {
            Some(live) => crate::share::collab::enabled(&live.read().unwrap().share),
            None => crate::share::collab::enabled(&self.config.share),
        }
    }

    pub fn share_config(&self) -> crate::config::ShareConfig {
        match &self.live_config {
            Some(live) => live.read().unwrap().share.clone(),
            None => self.config.share.clone(),
        }
    }

    pub(crate) fn with_live_config(
        mut self,
        live: std::sync::Arc<std::sync::RwLock<ResolvedConfig>>,
    ) -> Self {
        self.live_config = Some(live);
        self
    }

    pub fn tool_safety_overrides(&self) -> crate::tool_safety::SafetyOverrides {
        let section = match &self.live_config {
            Some(live) => live.read().unwrap().tool_safety.clone(),
            None => self.config.tool_safety.clone(),
        };
        crate::tool_safety::SafetyOverrides::parse(&section)
    }

    pub async fn meta_snapshot(&self) -> Session {
        self.meta.read().await.clone()
    }

    pub async fn messages_snapshot(&self) -> Vec<Message> {
        self.messages.read().await.clone()
    }

    pub fn try_read_messages_snapshot(&self) -> Option<Vec<Message>> {
        self.messages.try_read().ok().map(|g| g.clone())
    }

    pub(crate) fn note_message_index(&self, idx: usize) {
        self.max_message_index.fetch_max(idx + 1, Ordering::Relaxed);
    }

    pub async fn append_to_part<F>(&self, idx: usize, f: F)
    where
        F: FnOnce(&mut Message),
    {
        let mut messages = self.messages.write().await;
        if let Some(m) = messages.get_mut(idx) {
            f(m);
            drop(messages);
            self.bump_activity();
        }
    }

    pub async fn update_tool_state<F>(&self, idx: usize, call_id: &str, f: F) -> bool
    where
        F: FnOnce(&mut Message, &str) -> bool,
    {
        let mut messages = self.messages.write().await;
        if let Some(m) = messages.get_mut(idx) {
            let name = m
                .parts
                .iter()
                .find_map(|p| match p {
                    crate::session::Part::Tool { id, name, .. } if id == call_id => {
                        Some(name.clone())
                    }
                    _ => None,
                })
                .unwrap_or_default();
            let changed = f(m, &name);
            if changed {
                drop(messages);
                self.bump_activity();
            }
            return changed;
        }
        false
    }

    pub fn bump_activity(&self) {
        self.activity.fetch_add(1, Ordering::Relaxed);
    }

    pub fn activity(&self) -> u64 {
        self.activity.load(Ordering::Relaxed)
    }

    pub async fn persist_message_at(&self, idx: usize) {
        let message = {
            let messages = self.messages.read().await;
            messages.get(idx).cloned()
        };
        if let Some(message) = message {
            let result = persist::persist_message(&self.disk_dir, idx, &message).await;
            if let Err(e) = result {
                tracing::error!(
                    "failed to persist message {idx} of session {}: {e}",
                    self.id
                );
            }
        }
        self.max_message_index.fetch_max(idx + 1, Ordering::Relaxed);
    }

    pub async fn append_message(&self, message: crate::session::Message) -> usize {
        let idx = {
            let mut messages = self.messages.write().await;
            messages.push(message);
            messages.len() - 1
        };
        self.persist_message_at(idx).await;
        idx
    }

    pub async fn append_user_message(&self, text: &str) -> Result<usize> {
        self.append_user_message_with_attachments(text, Vec::new())
            .await
    }

    pub async fn append_user_message_with_attachments(
        &self,
        text: &str,
        attachments: Vec<crate::session::Part>,
    ) -> Result<usize> {
        let idx = {
            let mut messages = self.messages.write().await;
            messages.push(Message::user_with_attachments(text, attachments));
            messages.len() - 1
        };
        self.persist_message_at(idx).await;
        Ok(idx)
    }

    pub async fn append_user_message_with_images(
        &self,
        text: &str,
        images: Vec<crate::session::Part>,
    ) -> Result<usize> {
        self.append_user_message_with_attachments(text, images)
            .await
    }

    pub async fn append_assistant_text(&self, agent: &str, model: &str, text: &str) -> usize {
        let idx = {
            let mut messages = self.messages.write().await;
            let mut msg = Message::assistant_with(agent, model);
            msg.append_text(text);
            messages.push(msg);
            messages.len() - 1
        };
        self.persist_message_at(idx).await;
        idx
    }

    pub async fn append_status_part(&self, part: crate::session::Part) -> Option<usize> {
        let idx = {
            let mut messages = self.messages.write().await;
            let idx = messages
                .iter()
                .rposition(|m| m.role == crate::session::Role::Assistant)?;
            messages[idx].parts.push(part);
            idx
        };
        self.persist_message_at(idx).await;
        Some(idx)
    }

    pub async fn set_title_if_empty(&self, prompt: &str) -> bool {
        let mut meta = self.meta.write().await;
        if meta.title.is_some() {
            return false;
        }
        let mut title: String = prompt.chars().take(60).collect();
        if title.is_empty() {
            return false;
        }
        if prompt.chars().count() > 60 {
            title.push('\u{2026}');
        }
        meta.title = Some(title);
        meta.touch();
        true
    }

    pub async fn set_agent(&self, agent: &str) {
        let session = {
            let mut meta = self.meta.write().await;
            if meta.agent == agent {
                return;
            }
            meta.agent = agent.to_string();
            meta.touch();
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn add_usage(
        &self,
        input: u64,
        output: u64,
        cost: Option<f64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
    ) {
        let session = {
            let mut meta = self.meta.write().await;
            meta.usage.add(input, output, cost, cache_read, cache_write);
            meta.touch();
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn set_model(&self, model: Option<&str>) {
        let model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string);
        let session = {
            let mut meta = self.meta.write().await;
            if meta.model == model {
                return;
            }
            meta.model = model;
            meta.cli_session = None;
            meta.touch();
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn cli_session(&self) -> Option<crate::session::CliSessionMeta> {
        self.meta.read().await.cli_session.clone()
    }

    pub async fn set_cli_session(&self, cli: Option<crate::session::CliSessionMeta>) {
        let session = {
            let mut meta = self.meta.write().await;
            if meta.cli_session == cli {
                return;
            }
            meta.cli_session = cli;
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn set_context_used(&self, tokens: u64, model: &str) {
        let session = {
            let mut meta = self.meta.write().await;
            meta.context_used = Some(tokens);
            meta.context_model = Some(model.to_string());
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn set_task_status(&self, status: &str, error: Option<&str>) {
        let session = {
            let mut meta = self.meta.write().await;
            meta.task_status = Some(status.to_string());
            meta.task_error = error.map(str::to_string);
            meta.touch();
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn touch(&self) {
        let session = {
            let mut meta = self.meta.write().await;
            meta.touch();
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    pub async fn set_abort(&self, token: CancellationToken) {
        *self.abort.lock().await = Some(token);
    }

    pub fn try_begin_turn(&self) -> bool {
        !self.running.swap(true, Ordering::AcqRel)
    }

    pub fn end_turn(&self) {
        self.running.store(false, Ordering::Release);
    }

    pub async fn clear_abort(&self) {
        *self.abort.lock().await = None;
    }

    pub async fn abort_token(&self) -> Option<CancellationToken> {
        self.abort.lock().await.clone()
    }

    pub fn cli_input_slot(&self) -> bebok_cli_agents::CliInputSlot {
        self.cli_input.clone()
    }

    pub fn inject_cli_message(&self, text: &str) -> bool {
        if !self.is_running() {
            return false;
        }
        let input = self.cli_input.lock().ok().and_then(|g| g.clone());
        input.is_some_and(|i| i.send(text))
    }

    pub fn open_steering(&self) {
        if let Ok(mut q) = self.steer.lock() {
            q.open = true;
        }
    }

    pub fn close_steering(&self) {
        if let Ok(mut q) = self.steer.lock() {
            q.open = false;
        }
    }

    pub fn push_steer(&self, text: &str) -> bool {
        if !self.is_running() {
            return false;
        }
        let Ok(mut q) = self.steer.lock() else {
            return false;
        };
        if !q.open {
            return false;
        }
        q.items.push(text.to_string());
        true
    }

    pub fn take_steer(&self) -> Vec<String> {
        self.steer
            .lock()
            .map(|mut q| std::mem::take(&mut q.items))
            .unwrap_or_default()
    }

    pub fn steer_pending_or_close(&self) -> bool {
        let Ok(mut q) = self.steer.lock() else {
            return false;
        };
        if q.items.is_empty() {
            q.open = false;
            false
        } else {
            true
        }
    }

    pub fn pick_subagent_model(&self, agent: &str, candidates: &[String]) -> Option<String> {
        let mut uses = self.subagent_model_uses.lock().ok()?;
        let agent_key = agent.trim().to_ascii_lowercase();
        let key = |m: &str| (agent_key.clone(), m.trim().to_ascii_lowercase());
        let pick = candidates
            .iter()
            .enumerate()
            .min_by_key(|(i, m)| (uses.get(&key(m)).copied().unwrap_or(0), *i))
            .map(|(_, m)| m.clone())?;
        *uses.entry(key(&pick)).or_insert(0) += 1;
        Some(pick)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn set_fleet_requested(&self, requested: bool) {
        self.fleet_requested.store(requested, Ordering::Release);
    }

    pub fn fleet_requested(&self) -> bool {
        self.fleet_requested.load(Ordering::Acquire)
    }

    pub async fn allocate_child_name(&self, preferred: Option<&str>, role: &str) -> String {
        use std::sync::OnceLock;
        static CLEAN: OnceLock<regex::Regex> = OnceLock::new();
        static VALID: OnceLock<regex::Regex> = OnceLock::new();
        let clean = CLEAN.get_or_init(|| regex::Regex::new(r"[^a-z0-9]+").unwrap());
        let valid = VALID.get_or_init(|| regex::Regex::new(r"^[a-z0-9][a-z0-9-]{0,30}$").unwrap());

        let mut names = self.child_names.lock().await;
        let mut counter = self.child_name_counter.lock().await;

        if let Some(pref) = preferred {
            let normalized = {
                let lower = pref.to_lowercase();
                let cleaned = clean.replace_all(&lower, "-").to_string();
                let trimmed = cleaned.trim_matches('-').to_string();
                if trimmed.len() > 32 {
                    trimmed[..32].trim_matches('-').to_string()
                } else {
                    trimmed
                }
            };
            if valid.is_match(&normalized) {
                if !names.contains(&normalized) {
                    names.insert(normalized.clone());
                    return normalized;
                }
                let mut n = 2u64;
                loop {
                    let candidate = format!("{normalized}-{n}");
                    if !names.contains(&candidate) {
                        names.insert(candidate.clone());
                        return candidate;
                    }
                    n += 1;
                }
            }
        }

        let role_lower = role.to_lowercase();
        loop {
            let candidate = format!("{role_lower}-{counter}");
            *counter += 1;
            if !names.contains(&candidate) {
                names.insert(candidate.clone());
                return candidate;
            }
        }
    }

    pub async fn register_child_task(
        &self,
        task_id: &str,
        description: &str,
        child_session_id: &str,
        name: &str,
        agent: &str,
        token: CancellationToken,
    ) -> ChildTask {
        self.register_child_task_with_model(
            task_id,
            description,
            child_session_id,
            name,
            agent,
            None,
            token,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn register_child_task_with_model(
        &self,
        task_id: &str,
        description: &str,
        child_session_id: &str,
        name: &str,
        agent: &str,
        model: Option<&str>,
        token: CancellationToken,
    ) -> ChildTask {
        let info = ChildTask {
            task_id: task_id.to_string(),
            description: description.to_string(),
            child_session_id: child_session_id.to_string(),
            name: name.to_string(),
            agent: agent.to_string(),
            model: model.map(str::to_string),
            started_at: crate::util::now_ms(),
            prompt_hash: None,
            status: "running".to_string(),
            background: false,
            restarts: 0,
        };
        self.child_tasks
            .lock()
            .await
            .insert(task_id.to_string(), (token, info.clone()));
        info
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn register_child_task_full(
        &self,
        task_id: &str,
        description: &str,
        child_session_id: &str,
        name: &str,
        agent: &str,
        model: Option<&str>,
        status: &str,
        background: bool,
        token: CancellationToken,
    ) -> ChildTask {
        self.register_child_task_full_with_prompt(
            task_id,
            description,
            child_session_id,
            name,
            agent,
            model,
            None,
            status,
            background,
            token,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn register_child_task_full_with_prompt(
        &self,
        task_id: &str,
        description: &str,
        child_session_id: &str,
        name: &str,
        agent: &str,
        model: Option<&str>,
        prompt: Option<&str>,
        status: &str,
        background: bool,
        token: CancellationToken,
    ) -> ChildTask {
        let info = ChildTask {
            task_id: task_id.to_string(),
            description: description.to_string(),
            child_session_id: child_session_id.to_string(),
            name: name.to_string(),
            agent: agent.to_string(),
            model: model.map(str::to_string),
            started_at: crate::util::now_ms(),
            prompt_hash: prompt.map(|p| task_prompt_hash(p, agent)),
            status: status.to_string(),
            background,
            restarts: 0,
        };
        self.child_tasks
            .lock()
            .await
            .insert(task_id.to_string(), (token, info.clone()));
        info
    }

    pub async fn set_child_task_status(&self, task_id: &str, status: &str) -> Option<ChildTask> {
        let mut tasks = self.child_tasks.lock().await;
        let (_, info) = tasks.get_mut(task_id)?;
        info.status = status.to_string();
        Some(info.clone())
    }

    pub async fn set_restarts(&self, task_id: &str, restarts: u32) -> Option<ChildTask> {
        let mut tasks = self.child_tasks.lock().await;
        let (_, info) = tasks.get_mut(task_id)?;
        info.restarts = restarts;
        Some(info.clone())
    }

    pub async fn find_child_task(&self, id_or_name: &str) -> Option<ChildTask> {
        let tasks = self.child_tasks.lock().await;
        if let Some((_, info)) = tasks.get(id_or_name) {
            return Some(info.clone());
        }
        tasks
            .values()
            .find(|(_, info)| info.name == id_or_name)
            .map(|(_, info)| info.clone())
    }

    pub async fn find_live_child_by_prompt(&self, prompt: &str, agent: &str) -> Option<ChildTask> {
        let want = task_prompt_hash(prompt, agent);
        let tasks = self.child_tasks.lock().await;
        tasks
            .values()
            .map(|(_, info)| info)
            .find(|info| {
                info.prompt_hash == Some(want)
                    && (info.status == "queued" || info.status == "running")
            })
            .cloned()
    }

    pub fn child_slots(&self) -> &crate::agent::delegation::SlotGate {
        &self.child_slots
    }

    pub async fn push_task_result(&self, result: TaskResult) {
        self.task_results.lock().await.push(result);
        self.task_done.notify_waiters();
    }

    pub async fn task_results_snapshot(&self) -> Vec<TaskResult> {
        self.task_results.lock().await.clone()
    }

    pub async fn collect_task_results(&self, task_ids: &[String]) -> Vec<TaskResult> {
        let mut results = self.task_results.lock().await;
        let mut out = Vec::new();
        for r in results.iter_mut() {
            if !r.collected && task_ids.iter().any(|id| id == &r.task_id) {
                r.collected = true;
                out.push(r.clone());
            }
        }
        out
    }

    pub fn task_done_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.task_done.notified()
    }

    pub async fn unregister_child_task(&self, task_id: &str) {
        self.child_tasks.lock().await.remove(task_id);
    }

    pub async fn abort_child_task(&self, task_id: &str) -> bool {
        if let Some((token, _info)) = self.child_tasks.lock().await.get(task_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub async fn child_tasks_snapshot(&self) -> Vec<ChildTask> {
        self.child_tasks
            .lock()
            .await
            .values()
            .map(|(_, info)| info.clone())
            .collect()
    }

    pub async fn abort_children_and_parent(&self, reason: &str) {
        {
            let mut tasks = self.child_tasks.lock().await;
            for (token, _) in tasks.values() {
                token.cancel();
            }
            tasks.clear();
        }
        if let Some(token) = self.abort.lock().await.clone() {
            token.cancel();
        }
        tracing::info!("session {}: abort_children_and_parent: {reason}", self.id);
    }

    pub async fn register_permission_request(
        &self,
        request_id: &str,
        sender: oneshot::Sender<PermissionAnswer>,
        properties: Value,
    ) {
        self.pending_asks.lock().await.insert(
            request_id.to_string(),
            PendingPermissionRequest { sender, properties },
        );
    }

    pub async fn pending_permission_requests(&self) -> Vec<Value> {
        self.pending_asks
            .lock()
            .await
            .values()
            .map(|request| request.properties.clone())
            .collect()
    }

    pub async fn pending_permission_request(&self, request_id: &str) -> Option<Value> {
        self.pending_asks
            .lock()
            .await
            .get(request_id)
            .map(|request| request.properties.clone())
    }

    pub async fn unregister_permission_request(&self, request_id: &str) {
        self.pending_asks.lock().await.remove(request_id);
    }

    pub async fn resolve_permission_request(
        &self,
        request_id: &str,
        answer: PermissionAnswer,
    ) -> ResolveOutcome {
        let sender = self.pending_asks.lock().await.remove(request_id);
        match sender {
            Some(request) => {
                let _ = request.sender.send(answer);
                ResolveOutcome::Resolved
            }
            None => ResolveOutcome::NotFound,
        }
    }

    pub async fn cached_decision(&self, key: &DecisionKey) -> Option<CachedDecision> {
        self.decision_cache.lock().await.get(key).copied()
    }

    pub async fn remember_decision(&self, key: DecisionKey, decision: CachedDecision) {
        self.decision_cache.lock().await.insert(key, decision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_child_matches_by_prompt_only_while_live() {
        use crate::session::Session;
        use tokio_util::sync::CancellationToken;
        let dir = std::env::temp_dir().join(format!("bebok-dedup-{}", uuid::Uuid::new_v4()));
        let state = SessionState::new(
            Session::new("/tmp/x", "code"),
            dir.clone(),
            dir,
            crate::config::ResolvedConfig::default(),
        );
        state
            .register_child_task_full_with_prompt(
                "t1",
                "audit auth",
                "child-1",
                "audit",
                "ask",
                None,
                Some("Audit the auth flow"),
                "queued",
                false,
                CancellationToken::new(),
            )
            .await;
        let hit = state
            .find_live_child_by_prompt("  audit   THE auth FLOW ", "ask")
            .await
            .expect("live duplicate must match");
        assert_eq!(hit.task_id, "t1");
        assert!(
            state
                .find_live_child_by_prompt("audit the auth flow", "code")
                .await
                .is_none()
        );
        state.unregister_child_task("t1").await;
        assert!(
            state
                .find_live_child_by_prompt("audit the auth flow", "ask")
                .await
                .is_none()
        );
        state
            .register_child_task_full(
                "t2",
                "audit auth",
                "child-2",
                "audit",
                "ask",
                None,
                "running",
                false,
                CancellationToken::new(),
            )
            .await;
        assert!(
            state
                .find_live_child_by_prompt("audit auth", "ask")
                .await
                .is_none()
        );
    }
}
