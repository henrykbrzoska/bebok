//! Per-session runtime state (metadata + transcript + turn lock).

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
    /// Effective model the child runs on (F6-12; `None` for legacy callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Unix ms when the child turn was registered (F6-12).
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    /// Hash of the normalised `task` prompt + agent (`None` for children
    /// spawned through `fleet` broadcast or by older callers). Used to refuse
    /// a duplicate live `task` instead of spawning the same audit twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_hash: Option<u64>,
    /// WP-DELEGATION: `queued` while waiting for a concurrency slot
    /// (`delegation.max_concurrent`), `running` once its turn loop started.
    pub status: String,
    /// WP-DELEGATION: `true` when spawned with `background: true` (the parent
    /// collects the result later via `task_wait`).
    pub background: bool,
    /// Watchdog-triggered restarts so far (capped by
    /// `delegation.max_restarts`).
    #[serde(default)]
    pub restarts: u32,
}

/// Normalise a `task` prompt for duplicate detection: trim, collapse
/// whitespace runs, lowercase.
fn normalize_prompt(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Hash identifying one `task` spawn intent (normalised prompt + agent).
/// A plain FNV-1a over UTF-8 bytes: deterministic, no new dependencies.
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
/// (background tasks return nothing from the spawning `task` call).
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskResult {
    #[serde(rename = "taskID")]
    pub task_id: String,
    pub name: String,
    pub agent: String,
    #[serde(rename = "childSessionID")]
    pub child_session_id: String,
    /// `completed` | `error` | `aborted` (same vocabulary as `task.ended`).
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The child's final assistant text (its report); empty on failure.
    pub text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(rename = "endedAt")]
    pub ended_at: i64,
    /// Set once a `task_wait` handed this result to the model.
    pub collected: bool,
}

/// Mid-turn message queue of a native turn (see `SessionState::push_steer`).
#[derive(Default)]
struct SteerQueue {
    /// `true` while a native turn loop is able to pick messages up.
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
    /// Monotonic count of transcript mutations (every streamed part delta and
    /// every tool-state change). A *liveness* signal, not a progress metric:
    /// the orchestrator watchdog uses it to tell "a slow model is still
    /// writing" from "this child is stuck". Needed because a CLI provider
    /// reports its tool use as text — see `bebok_cli_agents::provider` — so a
    /// busy CLI child has a perfectly static `tool_calls`/`steps` count while
    /// it works, which the old snapshot misread as silence and restarted.
    activity: AtomicU64,
    /// One running turn per session; a second prompt -> `SessionBusy` (409).
    pub turn: Mutex<()>,
    running: AtomicBool,
    abort: Mutex<Option<CancellationToken>>,
    /// Per-prompt "Run as fleet" flag (`PromptBody::fleet`, default false),
    /// set by `prompt_turn` before the turn starts. Kept for back-compat;
    /// the `fleet` tool no longer refuses a fan-out when it is false.
    fleet_requested: AtomicBool,
    /// Messages steered into a running native turn (`/btw`, follow-ups typed
    /// while the agent works). The turn loop drains them at the next step
    /// boundary — never between a tool call and its result.
    steer: std::sync::Mutex<SteerQueue>,
    /// How often each `agent -> model` pair was handed to a delegated child
    /// in this session; `task` spreads siblings over the least-used model.
    subagent_model_uses: std::sync::Mutex<HashMap<(String, String), u32>>,
    /// Live stdin of the running CLI turn (see `bebok_cli_agents::LiveInput`).
    cli_input: bebok_cli_agents::CliInputSlot,
    /// Pending `ask` permission requests awaiting a client decision (M2).
    pending_asks: Mutex<HashMap<String, PendingPermissionRequest>>,
    /// Session-scoped decision cache: identical `(tool, pattern)` is not asked
    /// twice within one session (M2).
    decision_cache: Mutex<HashMap<DecisionKey, CachedDecision>>,
    /// Active child tasks spawned by the orchestrator via the `task` tool.
    /// Keyed by task ID; each holds the child's cancellation token + metadata.
    child_tasks: Mutex<HashMap<String, (CancellationToken, ChildTask)>>,
    /// Set of allocated child names within this session (for uniqueness).
    child_names: Mutex<HashSet<String>>,
    /// Monotonic counter for fallback child names (`<role>-<n>`).
    child_name_counter: Mutex<u64>,
    /// WP-DELEGATION: finished child results awaiting / after collection by
    /// `task_wait` (in completion order), plus the wake-up for waiters.
    task_results: Mutex<Vec<TaskResult>>,
    task_done: tokio::sync::Notify,
    /// WP-DELEGATION: per-session concurrency gate for running children.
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

    /// Session sharing cz. 2 master switch, read from the live config (so a
    /// `PUT /config` toggles it without a restart). Two bools under a read
    /// lock: cheap enough for every tool call.
    pub fn collab_enabled(&self) -> bool {
        match &self.live_config {
            Some(live) => crate::share::collab::enabled(&live.read().unwrap().share),
            None => crate::share::collab::enabled(&self.config.share),
        }
    }

    /// The current `share` section (live config when attached).
    pub fn share_config(&self) -> crate::config::ShareConfig {
        match &self.live_config {
            Some(live) => live.read().unwrap().share.clone(),
            None => self.config.share.clone(),
        }
    }

    /// Attach the owning instance's live config (see `live_config`).
    pub(crate) fn with_live_config(
        mut self,
        live: std::sync::Arc<std::sync::RwLock<ResolvedConfig>>,
    ) -> Self {
        self.live_config = Some(live);
        self
    }

    /// The current `tool_safety` overrides (F7-7): the instance's live config
    /// when attached, else this session's snapshot.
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

    /// Non-blocking snapshot for the orchestrator watchdog (called from a
    /// `FnMut` tick closure that cannot await). Returns `None` when the
    /// lock is contended — the watchdog treats it as "no data this tick".
    pub fn try_read_messages_snapshot(&self) -> Option<Vec<Message>> {
        self.messages.try_read().ok().map(|g| g.clone())
    }

    pub(crate) fn note_message_index(&self, idx: usize) {
        self.max_message_index.fetch_max(idx + 1, Ordering::Relaxed);
    }

    /// Mutate a message in place (streaming appends).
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

    /// Mutate a tool part; `f` receives the message and the tool name.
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

    /// Record one unit of transcript activity (see the `activity` field).
    pub fn bump_activity(&self) {
        self.activity.fetch_add(1, Ordering::Relaxed);
    }

    /// Current activity counter. Cheap and lock-free, so the orchestrator
    /// watchdog can sample it from a non-async `FnMut` tick.
    pub fn activity(&self) -> u64 {
        self.activity.load(Ordering::Relaxed)
    }

    /// Flush a message to disk (atomic, 1 file = 1 message).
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

    /// Append a fully built message (session sharing: a guest's prompt or
    /// working reply carries `meta.author`), persist it and return its index.
    pub async fn append_message(&self, message: crate::session::Message) -> usize {
        let idx = {
            let mut messages = self.messages.write().await;
            messages.push(message);
            messages.len() - 1
        };
        self.persist_message_at(idx).await;
        idx
    }

    /// Append the user prompt message and persist it. Returns its index.
    pub async fn append_user_message(&self, text: &str) -> Result<usize> {
        self.append_user_message_with_attachments(text, Vec::new())
            .await
    }

    /// Append a user message carrying text plus image/file parts, persist it.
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

    /// Backward-compatible alias for image-only callers.
    pub async fn append_user_message_with_images(
        &self,
        text: &str,
        images: Vec<crate::session::Part>,
    ) -> Result<usize> {
        self.append_user_message_with_attachments(text, images)
            .await
    }

    /// Append an assistant message carrying plain text (e.g. a `:batch`
    /// fallback marker), persist it and return its index. The message is
    /// tagged with the agent + model that produced it.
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

    /// F9-7: append a status row to the latest assistant message, persist
    /// it and return the message index. Returns `None` when the transcript
    /// has no assistant message yet. Never creates a message of its own: an
    /// empty assistant turn would be sent to the provider on the next call.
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

    /// Set the session title from the first prompt (M1 heuristic).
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

    /// Change the session's agent mid-chat (persists to metadata).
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

    /// Add token usage to session totals and persist metadata.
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

    /// F9-9: persist a per-prompt model override so `effective_model` (and
    /// the next turn) reflect what the user picked in the toolbar.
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
            // A CLI conversation belongs to the model it ran with.
            meta.cli_session = None;
            meta.touch();
            meta.clone()
        };
        if let Err(e) = persist::persist_session_meta(&self.disk_dir, &session).await {
            tracing::error!("failed to persist session meta: {e}");
        }
    }

    /// The CLI conversation this session can continue, if any.
    pub async fn cli_session(&self) -> Option<crate::session::CliSessionMeta> {
        self.meta.read().await.cli_session.clone()
    }

    /// Replace (or with `None`, forget) the CLI conversation record and
    /// persist it. Called at the end of a CLI turn and by anything that makes
    /// the recorded conversation stale.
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

    /// Record the context size of the latest LLM call (tokens the provider
    /// read as input, cache hits included) together with the model that
    /// produced it, and persist metadata. Overwrites: this is a live gauge,
    /// not a running total (see `Session::context_used`).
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

    /// Record the outcome of this session's delegated sub-turn (F6-12).
    ///
    /// Called by the `task`/`fleet` tools on the *child* session when its
    /// turn ends, with the same `status` string that goes out in the
    /// `task.ended` SSE event (`completed` | `aborted` | `error`). Persisted
    /// to the session metadata so `GET /session/{parent}/agents` can report
    /// an honest `done` / `failed` / `aborted` after the fact instead of
    /// guessing from the transcript.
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

    /// Update `updated_at` and persist metadata.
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

    /// Register the abort token for the running turn.
    pub async fn set_abort(&self, token: CancellationToken) {
        *self.abort.lock().await = Some(token);
    }

    /// Synchronously claim the turn slot; `false` means a turn is running.
    pub fn try_begin_turn(&self) -> bool {
        !self.running.swap(true, Ordering::AcqRel)
    }

    /// Release the turn slot when the turn ends.
    pub fn end_turn(&self) {
        self.running.store(false, Ordering::Release);
    }

    /// Clear the abort token when the turn ends.
    pub async fn clear_abort(&self) {
        *self.abort.lock().await = None;
    }

    /// Fetch the abort token (for `POST /session/{id}/abort`).
    pub async fn abort_token(&self) -> Option<CancellationToken> {
        self.abort.lock().await.clone()
    }

    /// Slot a CLI provider publishes its live stdin into for this session.
    pub fn cli_input_slot(&self) -> bebok_cli_agents::CliInputSlot {
        self.cli_input.clone()
    }

    /// Send `text` to the running CLI turn. `false` = nothing took it (no CLI
    /// turn, a CLI that cannot take input while working, or the turn just ended).
    pub fn inject_cli_message(&self, text: &str) -> bool {
        if !self.is_running() {
            return false;
        }
        let input = self.cli_input.lock().ok().and_then(|g| g.clone());
        input.is_some_and(|i| i.send(text))
    }

    /// A native turn loop starts accepting steered messages.
    pub fn open_steering(&self) {
        if let Ok(mut q) = self.steer.lock() {
            q.open = true;
        }
    }

    /// The native turn loop stopped; later messages go through the queue.
    /// Undelivered items stay and are picked up by the next turn.
    pub fn close_steering(&self) {
        if let Ok(mut q) = self.steer.lock() {
            q.open = false;
        }
    }

    /// Hand `text` to the running native turn. `false` = no native turn can
    /// take it right now (idle, CLI turn, or the loop is already finishing).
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

    /// Drain every steered message (oldest first).
    pub fn take_steer(&self) -> Vec<String> {
        self.steer
            .lock()
            .map(|mut q| std::mem::take(&mut q.items))
            .unwrap_or_default()
    }

    /// Called by the loop right before it would end the turn: `true` when
    /// steered messages are waiting (keep going); otherwise steering closes
    /// atomically, so no message can slip in after the final check.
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

    /// Pick the least-used model for a new `agent` child among `candidates`
    /// (ties keep candidate order) and record the use. `None` = no candidates.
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

    /// True while a turn is running on this session.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Record the per-prompt "Run as fleet" flag for the turn being started.
    /// Called by `prompt_turn` after claiming the slot, before spawning the
    /// turn; the `fleet` tool reads it back via [`fleet_requested`].
    pub fn set_fleet_requested(&self, requested: bool) {
        self.fleet_requested.store(requested, Ordering::Release);
    }

    /// Whether the running turn asked for the fleet (`fleet: true` on the
    /// prompt body). Back-compat only: a usable fleet is preferred even when
    /// this is false.
    pub fn fleet_requested(&self) -> bool {
        self.fleet_requested.load(Ordering::Acquire)
    }

    // -- child task tracking --------------------------------------------------

    /// Allocate a unique child name within this session.
    ///
    /// Normalizes the preferred name (lowercase, replace non-alnum with `-`,
    /// collapse/trim, truncate to 32 chars, must match `^[a-z0-9][a-z0-9-]{0,30}$`).
    /// If empty/invalid after normalization → fallback `<role>-<n>`.
    /// If valid but taken → append `-2`, `-3`, etc.
    pub async fn allocate_child_name(&self, preferred: Option<&str>, role: &str) -> String {
        use std::sync::OnceLock;
        static CLEAN: OnceLock<regex::Regex> = OnceLock::new();
        static VALID: OnceLock<regex::Regex> = OnceLock::new();
        let clean = CLEAN.get_or_init(|| regex::Regex::new(r"[^a-z0-9]+").unwrap());
        let valid = VALID.get_or_init(|| regex::Regex::new(r"^[a-z0-9][a-z0-9-]{0,30}$").unwrap());

        let mut names = self.child_names.lock().await;
        let mut counter = self.child_name_counter.lock().await;

        // Try the preferred name first.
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
                // Taken: try -2, -3, ...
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

        // Fallback: <role>-<n>, skipping taken names.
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

    /// Register a child task's cancellation token + metadata.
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

    /// Same as [`register_child_task`](Self::register_child_task) but records
    /// the child's effective model so `GET /session/{id}/agents` can show it
    /// while the child is still running (F6-12).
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

    /// WP-DELEGATION: register a child with an explicit initial `status`
    /// (`queued` | `running`) and `background` flag.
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

    /// Same as [`register_child_task_full`](Self::register_child_task_full)
    /// but also records the spawn intent (`prompt` + `agent`) as a hash so a
    /// duplicate live `task` can be refused instead of spawned twice.
    /// `prompt` is `None` for `fleet` broadcast children (fan-out of one
    /// prompt to N members is legitimate) and legacy callers.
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

    /// WP-DELEGATION: flip a live child's `status` (`queued` -> `running`).
    pub async fn set_child_task_status(&self, task_id: &str, status: &str) -> Option<ChildTask> {
        let mut tasks = self.child_tasks.lock().await;
        let (_, info) = tasks.get_mut(task_id)?;
        info.status = status.to_string();
        Some(info.clone())
    }

    /// Watchdog: record a restart of a live child.
    pub async fn set_restarts(&self, task_id: &str, restarts: u32) -> Option<ChildTask> {
        let mut tasks = self.child_tasks.lock().await;
        let (_, info) = tasks.get_mut(task_id)?;
        info.restarts = restarts;
        Some(info.clone())
    }

    /// WP-DELEGATION: look up one live child by task id or by name.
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

    /// Find a live (`queued` | `running`) child spawned by `task` for the
    /// same prompt + agent. Finished children do not match (a re-audit after
    /// `completed` / `error` / `aborted` is legitimate); `fleet` broadcast
    /// children carry no prompt hash and never match.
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

    /// WP-DELEGATION: the per-session gate that caps concurrently running
    /// children (`delegation.max_concurrent`).
    pub fn child_slots(&self) -> &crate::agent::delegation::SlotGate {
        &self.child_slots
    }

    /// WP-DELEGATION: record a finished child's outcome and wake `task_wait`.
    pub async fn push_task_result(&self, result: TaskResult) {
        self.task_results.lock().await.push(result);
        self.task_done.notify_waiters();
    }

    /// WP-DELEGATION: every recorded result (collected or not), oldest first.
    pub async fn task_results_snapshot(&self) -> Vec<TaskResult> {
        self.task_results.lock().await.clone()
    }

    /// WP-DELEGATION: mark results as handed to the model. Returns the ones
    /// that were newly collected.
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

    /// WP-DELEGATION: resolves when the next child result is pushed (a
    /// `Notified` future armed *before* the caller re-checks the results, so
    /// a result landing in between is not missed).
    pub fn task_done_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.task_done.notified()
    }

    /// Unregister a child task (when it finishes or is aborted).
    pub async fn unregister_child_task(&self, task_id: &str) {
        self.child_tasks.lock().await.remove(task_id);
    }

    /// Cancel a specific child task. Returns `true` if it existed and was cancelled.
    pub async fn abort_child_task(&self, task_id: &str) -> bool {
        if let Some((token, _info)) = self.child_tasks.lock().await.get(task_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Snapshot of active child tasks (for listing / rendering).
    pub async fn child_tasks_snapshot(&self) -> Vec<ChildTask> {
        self.child_tasks
            .lock()
            .await
            .values()
            .map(|(_, info)| info.clone())
            .collect()
    }

    /// Abort all child tasks and cancel the parent turn.
    /// Called when any child is aborted — propagates up to the orchestrator.
    pub async fn abort_children_and_parent(&self, reason: &str) {
        // Cancel all child tokens.
        {
            let mut tasks = self.child_tasks.lock().await;
            for (token, _) in tasks.values() {
                token.cancel();
            }
            tasks.clear();
        }
        // Cancel the parent turn.
        if let Some(token) = self.abort.lock().await.clone() {
            token.cancel();
        }
        tracing::info!("session {}: abort_children_and_parent: {reason}", self.id);
    }

    // -- permission -----------------------------------------------------------

    /// Register a pending permission request under its unique request id.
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

    /// Snapshot unresolved asks for clients reconnecting after lost SSE events.
    pub async fn pending_permission_requests(&self) -> Vec<Value> {
        self.pending_asks
            .lock()
            .await
            .values()
            .map(|request| request.properties.clone())
            .collect()
    }

    /// The registered properties of one pending ask (`None` once resolved).
    pub async fn pending_permission_request(&self, request_id: &str) -> Option<Value> {
        self.pending_asks
            .lock()
            .await
            .get(request_id)
            .map(|request| request.properties.clone())
    }

    /// Drop a pending permission request (the turn moved on / aborted).
    pub async fn unregister_permission_request(&self, request_id: &str) {
        self.pending_asks.lock().await.remove(request_id);
    }

    /// Answer a pending `ask`. First resolver wins; later calls for the same
    /// id get [`ResolveOutcome::NotFound`] (no duplicated decisions).
    pub async fn resolve_permission_request(
        &self,
        request_id: &str,
        answer: PermissionAnswer,
    ) -> ResolveOutcome {
        let sender = self.pending_asks.lock().await.remove(request_id);
        match sender {
            Some(request) => {
                // If the turn ended/aborted in the meantime the receiver is
                // gone and the answer is dropped silently.
                let _ = request.sender.send(answer);
                ResolveOutcome::Resolved
            }
            None => ResolveOutcome::NotFound,
        }
    }

    /// Look up the cached decision for one `(tool, pattern)`.
    pub async fn cached_decision(&self, key: &DecisionKey) -> Option<CachedDecision> {
        self.decision_cache.lock().await.get(key).copied()
    }

    /// Remember a decision for the rest of the session.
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
        // A queued child matches.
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
        // Different agent does not match.
        assert!(
            state
                .find_live_child_by_prompt("audit the auth flow", "code")
                .await
                .is_none()
        );
        // After finishing (unregistered) it no longer blocks a re-audit.
        state.unregister_child_task("t1").await;
        assert!(
            state
                .find_live_child_by_prompt("audit the auth flow", "ask")
                .await
                .is_none()
        );
        // Fleet children (no prompt hash) never match.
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
