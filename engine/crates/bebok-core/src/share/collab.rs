//! Collaboration in a shared session (session sharing cz.2): the lock gate
//! every file-mutating tool passes, the agent tools (`file_lock`,
//! `file_unlock`, `file_locks`, `share_negotiate`, `share_message`), conflict
//! negotiation on top of the `ask_user` pending registry, and the presence
//! snapshot.
//!
//! The gate ([`before_tool`] / [`after_tool`]) runs for the host's turns
//! (`agent/exec.rs`, right after the `before.tool` plugin veto) and for guest
//! tool calls (`POST /s/api/mcp`), so both sides obey the same locks. It is a
//! no-op unless a guest is admitted to a session of the project directory.
//! The host's `bash` bypasses it, just as it bypasses change tracking.
//!
//! Lives in `bebok-core` (not `bebok-tools`) because it needs the store, the
//! event bus and the share registry.

use std::sync::{Arc, Weak};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use bebok_tools::{Tool, ToolCtx, ToolOutput};
use chrono::Duration;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::ShareManager;
use super::chat;
use super::locks::{self, FileLock, LockKind, Party, UnlockError};
use crate::agent::question_tool::{self, Audience};
use crate::config::ShareConfig;
use crate::event::{Event, EventBus};
use crate::store::{InstanceStore, SessionState};

pub const FILE_LOCK: &str = "file_lock";
pub const FILE_UNLOCK: &str = "file_unlock";
pub const FILE_LOCKS: &str = "file_locks";
pub const SHARE_NEGOTIATE: &str = "share_negotiate";
pub const SHARE_MESSAGE: &str = "share_message";

/// The collaboration tools. Advertised to a model only while its session is
/// shared (host) or when it answers in a joined session (guest).
pub const SHARE_TOOLS: &[&str] = &[
    FILE_LOCK,
    FILE_UNLOCK,
    FILE_LOCKS,
    SHARE_NEGOTIATE,
    SHARE_MESSAGE,
];

/// How often an unanswered `share.conflict.asked` is re-published.
const CONFLICT_REPUBLISH: StdDuration = StdDuration::from_secs(5);
/// A guest's negotiation runs inside one HTTP tool call (330 s client
/// timeout), so it never waits longer than this.
const GUEST_MAX_NEGOTIATION_SECS: u64 = 300;
/// Longest preview diff in a conflict question.
const MAX_CONFLICT_DIFF: usize = 20 * 1024;

/// The one switch for all of session sharing cz. 2: sharing itself is on
/// and `share.guest_policy.enabled` is set. Every collaboration code path
/// checks this first; when false, nothing here runs.
pub fn enabled(cfg: &ShareConfig) -> bool {
    cfg.enabled && cfg.guest_policy.enabled
}

pub fn is_share_tool(name: &str) -> bool {
    SHARE_TOOLS.contains(&name)
}

/// True for one path component a guest must never touch. Case-insensitive;
/// glob characters are ignored so `.git*` or `**/*.env` are caught too.
pub fn is_forbidden_component(component: &str) -> bool {
    let c: String = component
        .chars()
        .filter(|ch| !matches!(ch, '*' | '?' | '[' | ']' | '{' | '}' | '!'))
        .collect::<String>()
        .to_lowercase();
    c == ".bebok"
        || c == ".git"
        || c.starts_with(".env")
        || c.ends_with(".env")
        || c.contains("secret")
}

/// True when any component of `path` is protected from guests.
pub fn is_forbidden_path(path: &str) -> bool {
    path.split(['/', '\\']).any(is_forbidden_component)
}

/// True when a guest is admitted to any session of `directory`.
pub fn is_active(directory: &str) -> bool {
    ShareManager::global()
        .registry
        .directory_has_guests(directory)
}

/// Raw path arguments a file-mutating tool writes to.
pub fn write_targets(tool: &str, input: &Value) -> Vec<String> {
    let arg = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let keys: &[&str] = match tool {
        "write_file" | "edit_file" | "append_file" | "rm" | "mkdir" | "touch" | "chmod" => {
            &["path"]
        }
        "mv" => &["from", "to"],
        "cp" => &["to"],
        "ln" => &["link"],
        _ => &[],
    };
    keys.iter().filter_map(|k| arg(k)).collect()
}

fn rel_of(raw: &str) -> Option<String> {
    crate::change_tracking::normalize_rel(raw).ok()
}

fn read_current(directory: &str, rel: &str) -> Option<Vec<u8>> {
    let full = bebok_tools::resolve_in_root(std::path::Path::new(directory), rel).ok()?;
    std::fs::read(full).ok()
}

fn lock_json(lock: &FileLock) -> Value {
    serde_json::to_value(lock).unwrap_or(Value::Null)
}

/// Publish `share.lock.changed`; `keep` = the lock still exists afterwards.
pub fn publish_lock(
    bus: &EventBus,
    directory: &str,
    session_id: &str,
    action: &str,
    lock: &FileLock,
    by: &Party,
    keep: bool,
) {
    bus.publish(Event::share_lock_changed(
        directory,
        session_id,
        action,
        &lock.path,
        &by.label(),
        keep.then(|| lock_json(lock)),
    ));
}

/// The lock gate, before a tool runs. `Err` carries the structured tool
/// error (`{locked: true, ...}` or `{stale: true, ...}`). On success the
/// written files get a turn lock (`auto_lock_on_write`).
pub fn before_tool(
    bus: &EventBus,
    cfg: &ShareConfig,
    directory: &str,
    session_id: &str,
    party: &Party,
    tool: &str,
    input: &Value,
) -> Result<(), Value> {
    let policy = &cfg.guest_policy.locks;
    if !enabled(cfg) || !policy.enabled {
        return Ok(());
    }
    let targets: Vec<String> = write_targets(tool, input)
        .iter()
        .filter_map(|t| rel_of(t))
        .collect();
    if targets.is_empty() || !is_active(directory) {
        return Ok(());
    }
    let reg = locks::for_directory(directory);
    for rel in &targets {
        reg.check(party, rel).map_err(|c| c.to_json())?;
    }
    if matches!(tool, "write_file" | "edit_file" | "append_file")
        && let Some(stale) = reg.check_stale(
            party,
            &targets[0],
            read_current(directory, &targets[0]).as_deref(),
        )
    {
        return Err(stale.to_json());
    }
    if policy.auto_lock_on_write {
        let ttl = Duration::seconds(policy.manual_ttl_secs as i64);
        for rel in &targets {
            match reg.acquire(party, session_id, rel, LockKind::Turn, "editing", None) {
                Ok((lock, true)) => {
                    publish_lock(bus, directory, session_id, "locked", &lock, party, true)
                }
                Ok(_) => reg.touch(party, rel, ttl),
                Err(c) => return Err(c.to_json()),
            }
        }
    }
    Ok(())
}

/// After a tool ran: remember what the party has now seen of the file
/// (`read_file`, or its own successful write) for the stale check.
pub fn after_tool(
    cfg: &ShareConfig,
    directory: &str,
    party: &Party,
    tool: &str,
    input: &Value,
    ok: bool,
) {
    if !ok || !enabled(cfg) || !cfg.guest_policy.locks.enabled || !is_active(directory) {
        return;
    }
    let reg = locks::for_directory(directory);
    let path = input.get("path").and_then(Value::as_str).and_then(rel_of);
    match tool {
        "read_file" | "write_file" | "edit_file" | "append_file" => {
            if let Some(rel) = path
                && let Some(bytes) = read_current(directory, &rel)
            {
                reg.record_read(party, &rel, &bytes);
            }
        }
        "rm" => {
            if let Some(rel) = path {
                reg.forget_read(party, &rel);
            }
        }
        _ => {}
    }
}

/// A turn of `session_id` ended: drop its turn locks.
pub fn release_turn_locks(bus: &EventBus, directory: &str, session_id: &str) {
    for lock in locks::for_directory(directory).release_turn(session_id) {
        let owner = lock.owner.clone();
        publish_lock(bus, directory, session_id, "unlocked", &lock, &owner, false);
    }
}

/// A guest left: drop all of its locks in `directory`.
pub fn release_party_locks(bus: &EventBus, directory: &str, session_id: &str, party: &Party) {
    for lock in locks::for_directory(directory).release_party(&party.key()) {
        publish_lock(bus, directory, session_id, "unlocked", &lock, party, false);
    }
}

/// Open negotiations: request id -> directory key (for [`shutdown`]).
fn negotiations() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, String>> {
    static OPEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    OPEN.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Collaboration was switched off for `directory` (`PUT /config`): release
/// every lock (announced as `unlocked`) and abort the open negotiations
/// (each publishes `share.conflict.resolved` with `aborted`). Returns how
/// many locks and negotiations were ended.
pub fn shutdown(bus: &EventBus, directory: &str) -> (usize, usize) {
    let released = locks::for_directory(directory).release_all();
    for lock in &released {
        let owner = lock.owner.clone();
        publish_lock(
            bus,
            directory,
            &lock.session_id,
            "unlocked",
            lock,
            &owner,
            false,
        );
    }
    let key = locks::directory_key(directory);
    let ids: Vec<String> = negotiations()
        .iter()
        .filter(|(_, d)| **d == key)
        .map(|(id, _)| id.clone())
        .collect();
    for id in &ids {
        // Dropping the sender wakes `negotiate` with an abort.
        question_tool::drop_pending(id);
    }
    (released.len(), ids.len())
}

/// Participants of a shared session: host, guests, who runs the turn, and
/// the project's locks.
pub fn presence(session: &SessionState) -> Value {
    let registry = &ShareManager::global().registry;
    let sid = session.id().to_string();
    let guests: Vec<Value> = registry
        .session_guests(&sid)
        .iter()
        .map(|g| json!({ "id": g.id, "nick": g.nick, "role": g.role }))
        .collect();
    let turn = match registry.lease_holder(&sid) {
        Some((id, nick)) => json!({ "by": nick, "guestID": id }),
        None if session.is_running() => json!({ "by": "host" }),
        None => Value::Null,
    };
    json!({
        "sessionID": sid,
        "host": { "label": "host" },
        "guests": guests,
        "turn": turn,
        "locks": locks::for_directory(session.directory()).list(),
    })
}

// ---------------------------------------------------------------------------
// Agent tools
// ---------------------------------------------------------------------------

/// One collaboration tool, run on behalf of the host's agent. Guests' calls
/// reach [`run_share_tool`] directly from `POST /s/api/mcp`.
pub struct ShareTool {
    name: &'static str,
    store: Weak<InstanceStore>,
}

impl ShareTool {
    /// All collaboration tools, ready to register.
    pub fn all(store: Weak<InstanceStore>) -> Vec<Arc<dyn Tool>> {
        SHARE_TOOLS
            .iter()
            .map(|name| {
                Arc::new(ShareTool {
                    name,
                    store: store.clone(),
                }) as Arc<dyn Tool>
            })
            .collect()
    }
}

/// Description of a collaboration tool (shared with the guest side).
pub fn tool_description(name: &str) -> &'static str {
    match name {
        FILE_LOCK => {
            "Lock a file in this shared session so the other side cannot change it while you \
             work on it. Locks expire after a while unless you keep working on the file."
        }
        FILE_UNLOCK => "Release a file lock you hold in this shared session.",
        FILE_LOCKS => "List the file locks of this shared project, with their owners.",
        SHARE_NEGOTIATE => {
            "Ask the other side of the shared session about a file it has locked (or that you \
             both want to change) and wait for the answer. Describe your intent and, if you \
             can, a proposed_patch: {content} for a whole file or {old_string, new_string}. \
             The answer is one of: handover (you now hold the lock), apply (your patch was \
             applied), wait (returns once the lock is released), reject. Silence means reject."
        }
        SHARE_MESSAGE => {
            "Send a short note to the other side of the shared session (for example 'done with \
             auth.rs, lock released'). Does not wait for an answer; use share_negotiate for \
             questions."
        }
        _ => "",
    }
}

/// JSON schema of a collaboration tool (shared with the guest side).
pub fn tool_schema(name: &str) -> Value {
    let path = json!({ "type": "string", "description": "File path relative to the project root" });
    match name {
        FILE_LOCK => json!({
            "type": "object",
            "properties": {
                "path": path,
                "reason": { "type": "string", "description": "Why (shown to the other side)" }
            },
            "required": ["path"]
        }),
        FILE_UNLOCK => json!({
            "type": "object",
            "properties": { "path": path },
            "required": ["path"]
        }),
        FILE_LOCKS => json!({ "type": "object", "properties": {} }),
        SHARE_NEGOTIATE => json!({
            "type": "object",
            "properties": {
                "path": path,
                "intent": { "type": "string", "description": "What you want to change and why" },
                "proposed_patch": {
                    "type": "object",
                    "description": "Optional change: {content} or {old_string, new_string}",
                    "properties": {
                        "content": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" }
                    }
                },
                "question": { "type": "string", "description": "Optional question to show" },
                "options": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 4,
                    "description": "Optional extra answers to offer"
                }
            },
            "required": ["path", "intent"]
        }),
        SHARE_MESSAGE => json!({
            "type": "object",
            "properties": {
                "text": { "type": "string" },
                "to_model": {
                    "type": "boolean",
                    "description": "Also show the note to the other side's model"
                }
            },
            "required": ["text"]
        }),
        _ => json!({ "type": "object" }),
    }
}

/// Whether a collaboration tool changes state (drives the permission gate).
pub fn tool_is_read_only(name: &str) -> bool {
    matches!(name, FILE_LOCKS | SHARE_MESSAGE)
}

#[async_trait]
impl Tool for ShareTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        tool_description(self.name)
    }

    fn parameters_schema(&self) -> Value {
        tool_schema(self.name)
    }

    fn is_read_only(&self) -> bool {
        tool_is_read_only(self.name)
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        let fail = |msg: &str| {
            ToolOutput::new(
                json!({ "ok": false, "error": msg }).to_string(),
                self.name.to_string(),
            )
        };
        let Some(store) = self.store.upgrade() else {
            return fail("the engine is shutting down");
        };
        let Ok(id) = Uuid::parse_str(&ctx.session_id) else {
            return fail("invalid session id");
        };
        let session = match store.open_session(id).await {
            Ok(s) => s,
            Err(e) => return fail(&e.to_string()),
        };
        run_share_tool(&store, &session, Party::Host, self.name, args, ctx.abort).await
    }
}

fn err(msg: impl Into<String>) -> Value {
    json!({ "ok": false, "error": msg.into() })
}

/// Run one collaboration tool for `party` in `session`.
pub async fn run_share_tool(
    store: &InstanceStore,
    session: &Arc<SessionState>,
    party: Party,
    name: &str,
    args: Value,
    abort: CancellationToken,
) -> ToolOutput {
    let value = if !session.collab_enabled() {
        err(format!("unknown tool {name}"))
    } else if !is_active(session.directory()) {
        err("this project is not shared with anyone right now")
    } else {
        match name {
            FILE_LOCK => file_lock(&store.bus(), session, &party, &args),
            FILE_UNLOCK => file_unlock(&store.bus(), session, &party, &args, false),
            FILE_LOCKS => json!({
                "ok": true,
                "locks": locks::for_directory(session.directory()).list(),
            }),
            SHARE_MESSAGE => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                let to_model = args
                    .get("to_model")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                post_chat(&store.bus(), session, &party, text, to_model, true)
            }
            SHARE_NEGOTIATE => negotiate(store, session, &party, &args, abort).await,
            _ => err(format!("unknown share tool {name}")),
        }
    };
    ToolOutput::new(value.to_string(), name.to_string())
}

/// The `path` argument, normalised; guests may not name protected paths.
fn target_path(args: &Value, party: &Party) -> Result<String, String> {
    let raw = args
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| !p.trim().is_empty())
        .ok_or("missing required parameter 'path'")?;
    let rel = crate::change_tracking::normalize_rel(raw)?;
    if !party.is_host() && is_forbidden_path(&rel) {
        return Err(format!("path {rel} is protected and not shared"));
    }
    Ok(rel)
}

/// Take a manual lock on `args.path` for `party` (agent tool and the
/// `POST .../locks` routes). Returns the tool-style JSON answer.
pub fn file_lock(bus: &EventBus, session: &SessionState, party: &Party, args: &Value) -> Value {
    let policy = session.share_config().guest_policy.locks;
    if !policy.enabled {
        return err("file locks are disabled in this project");
    }
    if !party.is_host() && !policy.guest_can_lock {
        return err("the host does not let guests take file locks");
    }
    let rel = match target_path(args, party) {
        Ok(r) => r,
        Err(e) => return err(e),
    };
    let reason = args.get("reason").and_then(Value::as_str).unwrap_or("");
    let sid = session.id().to_string();
    let ttl = Duration::seconds(policy.manual_ttl_secs as i64);
    match locks::for_directory(session.directory()).acquire(
        party,
        &sid,
        &rel,
        LockKind::Manual,
        reason,
        Some(ttl),
    ) {
        Ok((lock, _)) => {
            publish_lock(bus, session.directory(), &sid, "locked", &lock, party, true);
            json!({ "ok": true, "lock": lock })
        }
        Err(conflict) => conflict.to_json(),
    }
}

/// Release the lock on `args.path`; `force` lets the host drop anyone's
/// lock (ignored for guests by the registry).
pub fn file_unlock(
    bus: &EventBus,
    session: &SessionState,
    party: &Party,
    args: &Value,
    force: bool,
) -> Value {
    let rel = match target_path(args, party) {
        Ok(r) => r,
        Err(e) => return err(e),
    };
    let sid = session.id().to_string();
    match locks::for_directory(session.directory()).release(party, &rel, force) {
        Ok(lock) => {
            publish_lock(
                bus,
                session.directory(),
                &sid,
                "unlocked",
                &lock,
                party,
                false,
            );
            json!({ "ok": true, "path": rel })
        }
        Err(UnlockError::NotLocked) => json!({ "ok": true, "path": rel, "note": "was not locked" }),
        Err(UnlockError::HostLock(_)) => err("the host holds this lock; guests cannot remove it"),
        Err(UnlockError::NotOwner(lock)) => err(format!(
            "{} holds this lock; ask with share_negotiate",
            lock.owner.label()
        )),
    }
}

/// Post one chat message (`agent` = written by a model via `share_message`)
/// and publish `share.chat.message`.
pub fn post_chat(
    bus: &EventBus,
    session: &SessionState,
    party: &Party,
    text: &str,
    to_model: bool,
    agent: bool,
) -> Value {
    if !session.share_config().guest_policy.chat.enabled {
        return err("the shared-session chat is disabled in this project");
    }
    let sid = session.id().to_string();
    match chat::post(&sid, party.clone(), text, to_model, agent) {
        Ok(message) => {
            publish_chat(bus, session.directory(), &message);
            json!({ "ok": true, "id": message.id, "message": message })
        }
        Err(e) => err(e),
    }
}

/// Publish `share.chat.message` for a stored message.
pub fn publish_chat(bus: &EventBus, directory: &str, message: &chat::ChatMessage) {
    bus.publish(Event::share_chat_message(
        directory,
        &message.session_id,
        serde_json::to_value(message).unwrap_or(Value::Null),
    ));
}

// ---------------------------------------------------------------------------
// Negotiation
// ---------------------------------------------------------------------------

/// A validated `proposed_patch`: the tool + input that applies it and the
/// resulting file content (for the preview diff).
struct Patch {
    tool: &'static str,
    input: Value,
    new_content: String,
}

fn build_patch(rel: &str, patch: &Value, current: Option<&str>) -> Result<Patch, String> {
    if let Some(content) = patch.get("content").and_then(Value::as_str) {
        return Ok(Patch {
            tool: "write_file",
            input: json!({ "path": rel, "content": content }),
            new_content: content.to_string(),
        });
    }
    let old = patch.get("old_string").and_then(Value::as_str);
    let new = patch.get("new_string").and_then(Value::as_str);
    match (old, new) {
        (Some(old), Some(new)) if !old.is_empty() => {
            let current = current.ok_or_else(|| format!("{rel} does not exist"))?;
            match current.matches(old).count() {
                0 => Err(format!("old_string was not found in {rel}")),
                1 => Ok(Patch {
                    tool: "edit_file",
                    input: json!({ "path": rel, "old_string": old, "new_string": new }),
                    new_content: current.replacen(old, new, 1),
                }),
                n => Err(format!(
                    "old_string occurs {n} times in {rel}; make it unique"
                )),
            }
        }
        _ => Err("proposed_patch must be {content} or {old_string, new_string}".into()),
    }
}

enum Answer {
    Answered(question_tool::Answers),
    Aborted,
    TimedOut,
}

fn answer_text(answers: &question_tool::Answers, key: &str) -> Option<String> {
    match answers.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => items.first().and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
    .filter(|s| !s.trim().is_empty())
}

async fn negotiate(
    store: &InstanceStore,
    session: &Arc<SessionState>,
    party: &Party,
    args: &Value,
    abort: CancellationToken,
) -> Value {
    let policy = session.share_config().guest_policy;
    if !policy.negotiation.enabled {
        return err("negotiation is disabled in this project");
    }
    let rel = match target_path(args, party) {
        Ok(r) => r,
        Err(e) => return err(e),
    };
    let intent = args
        .get("intent")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if intent.is_empty() {
        return err("missing required parameter 'intent'");
    }
    let question = args.get("question").and_then(Value::as_str).unwrap_or("");
    let extra: Vec<String> = args
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(4)
        .map(str::to_string)
        .collect();
    let directory = session.directory().to_string();
    let current = read_current(&directory, &rel).map(|b| String::from_utf8_lossy(&b).into_owned());
    let patch = match args.get("proposed_patch").filter(|p| !p.is_null()) {
        Some(p) => {
            if p.to_string().len() > policy.negotiation.max_patch_bytes {
                return err(format!(
                    "proposed_patch is larger than {} bytes",
                    policy.negotiation.max_patch_bytes
                ));
            }
            match build_patch(&rel, p, current.as_deref()) {
                Ok(p) => Some(p),
                Err(e) => return err(e),
            }
        }
        None => None,
    };
    let diff = patch.as_ref().map(|p| {
        let mut d = bebok_tools::diff::unified_diff(
            current.as_deref().unwrap_or(""),
            &p.new_content,
            &format!("a/{rel}"),
            &format!("b/{rel}"),
            3,
        );
        d = crate::util::scrub_secrets_strict(&d);
        if d.len() > MAX_CONFLICT_DIFF {
            let mut cut = MAX_CONFLICT_DIFF;
            while !d.is_char_boundary(cut) {
                cut -= 1;
            }
            d.truncate(cut);
            d.push_str("\n... (diff truncated)");
        }
        d
    });

    // Who answers: the lock holder; otherwise the other side.
    let sid = session.id().to_string();
    let reg = locks::for_directory(&directory);
    let holder = reg.get(&rel).filter(|l| l.owner.key() != party.key());
    let audience = match (&holder, party) {
        (Some(lock), _) => match &lock.owner {
            Party::Host => Audience::Host,
            Party::Guest { id, .. } => Audience::Guest(Some(id.clone())),
        },
        (None, Party::Host) => {
            if !ShareManager::global().registry.session_has_guests(&sid) {
                return err("no guest is in this session to ask");
            }
            Audience::Guest(None)
        }
        (None, Party::Guest { .. }) => Audience::Host,
    };
    let (to, to_guest) = match &audience {
        Audience::Host => ("host", None),
        Audience::Guest(id) => ("guest", id.clone()),
    };
    let mut timeout_secs = policy.negotiation.timeout_secs;
    if !party.is_host() {
        timeout_secs = timeout_secs.min(GUEST_MAX_NEGOTIATION_SECS);
    }

    let mut options = vec![json!({ "id": "handover", "label": "Hand over the lock" })];
    if patch.is_some() {
        options.push(json!({ "id": "apply", "label": "Apply their change" }));
    }
    options.push(json!({ "id": "wait", "label": "Wait until I am done" }));
    options.push(json!({ "id": "reject", "label": "Reject" }));
    let request_id = Uuid::new_v4().to_string();
    let properties = json!({
        "requestID": request_id,
        "sessionID": sid,
        "kind": "conflict",
        "path": rel,
        "intent": crate::util::scrub_secrets_strict(intent),
        "question": crate::util::scrub_secrets_strict(question),
        "from": party,
        "fromLabel": party.label(),
        "to": to,
        "toGuestID": to_guest,
        "lock": holder,
        "diff": diff,
        "options": options,
        "extraOptions": extra,
        "questions": [
            { "id": "decision", "question": "decision", "options": [] },
            { "id": "note", "question": "note", "options": [] }
        ],
        "timeoutSecs": timeout_secs,
    });
    negotiations().insert(request_id.clone(), locks::directory_key(&directory));
    let mut rx = question_tool::register_pending(&request_id, &sid, audience, properties.clone());
    let bus = store.bus();
    let ask = || {
        bus.publish(Event::share_conflict_asked(
            &directory,
            &sid,
            properties.clone(),
        ))
    };
    ask();
    let mut republish = tokio::time::interval(CONFLICT_REPUBLISH);
    republish.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    republish.tick().await;
    let deadline = StdDuration::from_secs(timeout_secs);
    let outcome = {
        let mut timeout = std::pin::pin!(tokio::time::sleep(deadline));
        loop {
            tokio::select! {
                biased;
                _ = abort.cancelled() => break Answer::Aborted,
                answer = &mut rx => {
                    break match answer {
                        Ok(a) => Answer::Answered(a),
                        Err(_) => Answer::Aborted,
                    };
                }
                _ = &mut timeout => break Answer::TimedOut,
                _ = republish.tick() => ask(),
            }
        }
    };
    question_tool::drop_pending(&request_id);
    negotiations().remove(&request_id);

    let answers = match outcome {
        Answer::Aborted => {
            bus.publish(Event::share_conflict_resolved(
                &directory,
                &sid,
                &request_id,
                "aborted",
                None,
            ));
            return err("share_negotiate: aborted");
        }
        Answer::TimedOut => {
            bus.publish(Event::share_conflict_resolved(
                &directory,
                &sid,
                &request_id,
                "timeout",
                None,
            ));
            return json!({
                "ok": true,
                "decision": "reject",
                "reason": format!("no answer within {timeout_secs} s (silence means no)"),
            });
        }
        Answer::Answered(a) => a,
    };
    let decision = answer_text(&answers, "decision").unwrap_or_else(|| "reject".into());
    let note = answer_text(&answers, "note");
    bus.publish(Event::share_conflict_resolved(
        &directory,
        &sid,
        &request_id,
        "answered",
        Some(&decision),
    ));
    let answered_by = holder
        .as_ref()
        .map(|l| l.owner.label())
        .unwrap_or_else(|| to.to_string());

    match decision.as_str() {
        "handover" => {
            let ttl = Duration::seconds(policy.locks.manual_ttl_secs as i64);
            let lock = reg.transfer(
                &rel,
                party,
                &sid,
                &format!("handed over by {answered_by}"),
                ttl,
            );
            publish_lock(&bus, &directory, &sid, "transferred", &lock, party, true);
            json!({
                "ok": true,
                "decision": "handover",
                "lock": lock,
                "note": note,
                "hint": "you hold the lock now; read the file again before writing it",
            })
        }
        "apply" => {
            let Some(patch) = patch else {
                return json!({ "ok": false, "decision": "apply", "error": "there was no proposed_patch to apply" });
            };
            match apply_patch(store, session, party, &rel, patch, abort).await {
                Ok(output) => json!({
                    "ok": true,
                    "decision": "apply",
                    "applied": true,
                    "output": output,
                    "note": note,
                }),
                Err(e) => json!({ "ok": false, "decision": "apply", "error": e }),
            }
        }
        "wait" => {
            let rx = reg.wait_unlocked(&rel);
            let unlocked = tokio::select! {
                r = rx => r.is_ok(),
                _ = abort.cancelled() => false,
                _ = tokio::time::sleep(deadline) => false,
            };
            json!({
                "ok": true,
                "decision": "wait",
                "unlocked": unlocked,
                "note": note,
                "hint": if unlocked {
                    "the lock is free now; read the file again, then write it"
                } else {
                    "the lock is still held; work on something else"
                },
            })
        }
        "reject" => json!({ "ok": true, "decision": "reject", "note": note }),
        other => json!({ "ok": true, "decision": "custom", "answer": other, "note": note }),
    }
}

/// Apply an accepted patch as `party` (lock bypass is the point: the holder
/// agreed), with change tracking so it can be reverted like any edit.
async fn apply_patch(
    store: &InstanceStore,
    session: &Arc<SessionState>,
    party: &Party,
    rel: &str,
    patch: Patch,
    abort: CancellationToken,
) -> Result<String, String> {
    let instance = store
        .get_or_create_instance(session.directory())
        .await
        .map_err(|e| e.to_string())?;
    let tool = instance
        .tools
        .get(patch.tool)
        .ok_or_else(|| format!("{} is not available", patch.tool))?;
    let tracker = crate::change_tracking::Tracker::new(session.directory(), session.disk_dir());
    let path = rel.to_string();
    let author = party.change_author();
    let snapshot = tokio::task::spawn_blocking(move || {
        tracker.snapshot_before_write_by(&path, author.as_deref())
    })
    .await;
    match snapshot {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!("share_negotiate: change tracking for {rel}: {e}"),
        Err(e) => tracing::warn!("share_negotiate: change tracking task failed: {e}"),
    }
    let output = tool
        .execute(
            ToolCtx {
                root: session.directory().into(),
                session_id: session.id().to_string(),
                abort,
            },
            patch.input,
        )
        .await;
    if output.text.trim_start().starts_with("error:") {
        return Err(output.text);
    }
    if let Some(bytes) = read_current(session.directory(), rel) {
        locks::for_directory(session.directory()).record_read(party, rel, &bytes);
    }
    Ok(output.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_targets_cover_mutating_tools() {
        assert_eq!(
            write_targets("edit_file", &json!({"path": "a.rs"})),
            vec!["a.rs"]
        );
        assert_eq!(
            write_targets("mv", &json!({"from": "a", "to": "b"})),
            vec!["a", "b"]
        );
        assert_eq!(
            write_targets("cp", &json!({"from": "a", "to": "b"})),
            vec!["b"]
        );
        assert!(write_targets("read_file", &json!({"path": "a"})).is_empty());
        assert!(write_targets("bash", &json!({"command": "rm a"})).is_empty());
    }

    #[test]
    fn protected_paths() {
        assert!(is_forbidden_path(".env"));
        assert!(is_forbidden_path("a/.git/config"));
        assert!(is_forbidden_path("keys/secrets.json"));
        assert!(!is_forbidden_path("src/main.rs"));
    }

    #[test]
    fn patches_are_validated() {
        let p = build_patch("a.txt", &json!({"content": "x"}), None).unwrap();
        assert_eq!(p.tool, "write_file");
        let p = build_patch(
            "a.txt",
            &json!({"old_string": "one", "new_string": "two"}),
            Some("one three"),
        )
        .unwrap();
        assert_eq!(p.tool, "edit_file");
        assert_eq!(p.new_content, "two three");
        assert!(
            build_patch(
                "a.txt",
                &json!({"old_string": "x", "new_string": "y"}),
                Some("abc")
            )
            .is_err()
        );
        assert!(
            build_patch(
                "a.txt",
                &json!({"old_string": "a", "new_string": "y"}),
                Some("aa")
            )
            .is_err()
        );
        assert!(build_patch("a.txt", &json!({"foo": 1}), Some("a")).is_err());
    }

    #[test]
    fn gate_is_a_noop_without_guests() {
        let bus = EventBus::new(8);
        let cfg = collab_cfg();
        let dir = format!("/tmp/collab-{}", Uuid::new_v4());
        locks::for_directory(&dir)
            .acquire(
                &Party::guest("g", "Ala"),
                "s",
                "a.rs",
                LockKind::Manual,
                "",
                None,
            )
            .unwrap();
        // No guest is admitted to any session of `dir`, so nothing is enforced.
        assert!(
            before_tool(
                &bus,
                &cfg,
                &dir,
                "s",
                &Party::Host,
                "write_file",
                &json!({"path": "a.rs"})
            )
            .is_ok()
        );
    }

    fn collab_cfg() -> ShareConfig {
        let mut cfg = ShareConfig {
            enabled: true,
            ..ShareConfig::default()
        };
        cfg.guest_policy.enabled = true;
        cfg
    }

    /// An admitted guest of a fresh temp project; revoke the invite after.
    fn shared_project() -> (std::path::PathBuf, String, crate::share::Invite, Party) {
        let base = std::env::temp_dir().join(format!("collab-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.to_string_lossy().into_owned();
        let registry = &ShareManager::global().registry;
        let invite = registry.create_invite(
            "s-host",
            &dir,
            crate::share::Role::Collaborator,
            chrono::Utc::now() + Duration::hours(1),
            2,
            false,
        );
        let guest = registry.add_guest(&invite.token, "Ala").unwrap();
        let ala = Party::guest(&guest.id, "Ala");
        (base, dir, invite, ala)
    }

    #[test]
    fn master_switch_is_off_by_default_and_needs_sharing() {
        let mut cfg = ShareConfig::default();
        assert!(!enabled(&cfg));
        cfg.guest_policy.enabled = true;
        assert!(!enabled(&cfg), "needs share.enabled too");
        cfg.enabled = true;
        assert!(enabled(&cfg));
    }

    #[test]
    fn gate_is_a_noop_when_the_switch_is_off() {
        let bus = EventBus::new(8);
        let mut rx = bus.subscribe();
        let (base, dir, invite, ala) = shared_project();
        let mut cfg = collab_cfg();
        cfg.guest_policy.enabled = false;
        locks::for_directory(&dir)
            .acquire(&ala, "s-host", "a.rs", LockKind::Manual, "", None)
            .unwrap();
        let input = json!({"path": "a.rs"});
        // The guest's lock is not enforced and no turn lock is taken.
        before_tool(
            &bus,
            &cfg,
            &dir,
            "s-host",
            &Party::Host,
            "write_file",
            &input,
        )
        .unwrap();
        assert!(rx.try_recv().is_err(), "no events while off");
        after_tool(&cfg, &dir, &Party::Host, "read_file", &input, true);
        assert_eq!(locks::for_directory(&dir).list().len(), 1);

        ShareManager::global().registry.revoke_invite(&invite.id);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shutdown_releases_every_lock_and_announces_it() {
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let dir = format!("/tmp/collab-off-{}", Uuid::new_v4());
        let reg = locks::for_directory(&dir);
        reg.acquire(&Party::Host, "s", "a.rs", LockKind::Turn, "", None)
            .unwrap();
        reg.acquire(
            &Party::guest("g", "Ala"),
            "s",
            "b.rs",
            LockKind::Manual,
            "",
            None,
        )
        .unwrap();
        let (released, aborted) = shutdown(&bus, &dir);
        assert_eq!((released, aborted), (2, 0));
        assert!(reg.list().is_empty());
        for _ in 0..2 {
            let ev = rx.try_recv().unwrap();
            assert_eq!(ev.kind, "share.lock.changed");
            assert_eq!(ev.properties["action"], "unlocked");
        }
    }

    /// `PUT /config` -> `reload_instance`: the switch flips live (no restart)
    /// and switching it off frees the project's locks.
    #[tokio::test]
    async fn toggling_the_switch_at_runtime_frees_locks() {
        let base = std::env::temp_dir().join(format!("collab-reload-{}", Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let dir = root.to_string_lossy().into_owned();
        let write = |on: bool| {
            crate::config::store::write_delta_at(
                &store.config_db_path(),
                crate::config::GLOBAL_SCOPE,
                &json!({ "share": { "enabled": true, "guest_policy": { "enabled": on } } }),
            )
            .unwrap();
        };
        let session = store.create_session(&dir, "code", None).await.unwrap();
        assert!(!session.collab_enabled(), "off by default");

        write(true);
        let instance = store.reload_instance(&dir).await.unwrap();
        assert!(session.collab_enabled(), "on without a restart");
        let reg = locks::for_directory(&instance.directory);
        reg.acquire(&Party::Host, "s", "a.rs", LockKind::Manual, "", None)
            .unwrap();

        write(false);
        store.reload_instance(&dir).await.unwrap();
        assert!(!session.collab_enabled());
        assert!(reg.list().is_empty(), "locks released on switch-off");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// With a guest admitted, the collaboration tools and the prompt section
    /// reach the model only while the switch is on.
    #[tokio::test]
    async fn request_carries_collab_only_when_switched_on() {
        let base = std::env::temp_dir().join(format!("collab-req-{}", Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let store = InstanceStore::with_data_dir(base.join("data"));
        let dir = root.to_string_lossy().into_owned();
        let session = store.create_session(&dir, "code", None).await.unwrap();
        let registry = &ShareManager::global().registry;
        let invite = registry.create_invite(
            &session.id().to_string(),
            session.directory(),
            crate::share::Role::Collaborator,
            chrono::Utc::now() + Duration::hours(1),
            2,
            false,
        );
        registry.add_guest(&invite.token, "Ala").unwrap();
        session
            .append_message(crate::session::Message::user("hi"))
            .await;

        let build = || async {
            let instance = store.get_or_create_instance(&dir).await.unwrap();
            let agent = instance.resolve_agent("code");
            crate::agent::request::build_request(
                &session,
                &agent,
                &instance.tools,
                "test/model",
                1024,
                Default::default(),
            )
            .await
            .unwrap()
        };
        let req = build().await;
        assert!(!req.tools.iter().any(|t| is_share_tool(&t.name)));
        assert!(!req.system.contains("## Shared session"));

        crate::config::store::write_delta_at(
            &store.config_db_path(),
            crate::config::GLOBAL_SCOPE,
            &json!({ "share": { "enabled": true, "guest_policy": { "enabled": true } } }),
        )
        .unwrap();
        store.reload_instance(&dir).await.unwrap();
        let req = build().await;
        assert!(req.tools.iter().any(|t| t.name == FILE_LOCK));
        assert!(req.system.contains("## Shared session"));

        registry.revoke_invite(&invite.id);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn gate_enforces_locks_and_auto_locks_while_shared() {
        let bus = EventBus::new(32);
        let mut rx = bus.subscribe();
        let cfg = collab_cfg();
        let (base, dir, invite, ala) = shared_project();
        let registry = &ShareManager::global().registry;
        let input = json!({"path": "src/x.rs"});

        // The host's first write takes a turn lock and announces it.
        before_tool(
            &bus,
            &cfg,
            &dir,
            "s-host",
            &Party::Host,
            "write_file",
            &input,
        )
        .unwrap();
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev.kind, "share.lock.changed");
        assert_eq!(ev.properties["action"], "locked");

        // The guest is refused with a structured error.
        let refused =
            before_tool(&bus, &cfg, &dir, "s-host", &ala, "edit_file", &input).unwrap_err();
        assert_eq!(refused["locked"], true);
        assert_eq!(refused["by"], "host");

        // The host's turn ends: the lock goes, the guest may write.
        release_turn_locks(&bus, &dir, "s-host");
        before_tool(&bus, &cfg, &dir, "s-host", &ala, "edit_file", &input).unwrap();

        // Stale check: the host read the file, the guest changed it since.
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::write(base.join("src/y.rs"), "one\n").unwrap();
        let y = json!({"path": "src/y.rs"});
        after_tool(&cfg, &dir, &Party::Host, "read_file", &y, true);
        std::fs::write(base.join("src/y.rs"), "two\n").unwrap();
        let stale =
            before_tool(&bus, &cfg, &dir, "s-host", &Party::Host, "write_file", &y).unwrap_err();
        assert_eq!(stale["stale"], true);
        after_tool(&cfg, &dir, &Party::Host, "read_file", &y, true);
        before_tool(&bus, &cfg, &dir, "s-host", &Party::Host, "write_file", &y).unwrap();

        registry.revoke_invite(&invite.id);
        let _ = std::fs::remove_dir_all(&base);
    }
}
