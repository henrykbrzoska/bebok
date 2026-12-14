//! Global event bus (SPEC §3.11).
//!
//! One stream (`GET /event`), every event carries the envelope
//! `{ type, directory, sessionID, properties }` so clients can route by
//! directory. No polling anywhere.
//!
//! Known event types include `session.*`, `message.updated`,
//! `message.part.updated`, `permission.asked` / `permission.resolved`,
//! `task.started` / `task.progress` / `task.ended` / `task.restarted`
//! (`properties` carries `{ taskID, reason, attempt }`), `fleet.revived`
//! (`POST /session/{id}/fleet/revive` ran: `properties` carries the
//! `FleetRevive` report — `{ toolsRestored, staleChildren, slotsFreed,
//! agentSwitched, status }`), `browser.frame`,
//! `agent.list.changed`, `config.changed`, `pty.exited`,
//! `plugin.changed` (plugin declaration installed / enabled / disabled:
//! `properties` carries `{ name, change }` with `change` one of
//! `installed` / `enabled` / `disabled`),
//! `plugin.install.progress` (`properties`: `{ name, stage, detail }`),
//! `batch.submitted` (`properties`: `{ batchID, count }`),
//! `batch.completed` (`properties`: `{ batchID, ok, failed }`),
//! `batch.failed` (`properties`: `{ batchID, error }`), and
//! `batch.progress` (`properties`: `{ batchID, done, total }`), and
//! `git.changed` (`properties`: `{ op, branch, dirty_count }`), and
//! `ssh.prompt` (a persistent SSH session needs a password:
//! `properties`: `{ requestID, sessionID, directory, host, prompt }`, where
//! `prompt` is `password` (SSH login) or `sudo`).
//!
//! `question.asked` (the `ask_user` tool is blocked on the user:
//! `properties`: `{ requestID, sessionID, messageIndex, questions }`, where
//! `questions` is the validated array of `{ id, question, header?, options:
//! [{ label, description? }], multiSelect? }`) and `question.resolved`
//! (`properties`: `{ requestID, messageIndex, outcome, answers? }`, `outcome`
//! one of `answered` / `timeout` / `aborted`; `answers` only when answered).
//! Answer with `POST /session/{id}/question/{requestID}` `{ answers }`.
//!
//! Xdebug (DBGp) debugger events (`sessionID` is empty; the debug session id
//! is `properties.debugSessionId`, see `crate::xdebug`):
//! `xdebug.listening` (`{ listening, port, bind, error? }`),
//! `xdebug.session.started` (`{ debugSessionId, session }`),
//! `xdebug.running` (`{ debugSessionId, command }`),
//! `xdebug.break` (`{ debugSessionId, file, remoteFile, line, reason,
//! exception, frames }`, `file` project-relative or null when unmapped),
//! `xdebug.output` (`{ debugSessionId, stream, text }`),
//! `xdebug.session.ended` (`{ debugSessionId }`),
//! `xdebug.breakpoints.changed` (`{ breakpoints }`) and
//! `xdebug.tunnel` (`{ server, target, remote_port, state, error? }`, `state`
//! one of `starting` / `up` / `failed` / `closed`).
//!
//! `cli.turn.stopped` (`properties`: `{ changedFiles }`) is published by
//! `POST /cli-hook/{session}/stop` when a managed-profile CLI turn (Claude Code)
//! ends. `changedFiles` is the number of paths the change tracker holds for the
//! session at that moment (`Tracker::tracked_count`), not a per-turn diff.
//!
//! Session sharing (PR1): `share.tunnel` (`properties`:
//! `{ state, url?, error? }`, `state` one of `starting` / `up` / `failed` /
//! `closed`), `share.join.asked` (`properties`:
//! `{ requestID, inviteID, nick }` — a guest waits for host approval; answer
//! with `POST /share/join/{requestID}/decide` `{ approve }`),
//! `share.join.resolved` (`properties`: `{ requestID, outcome }`, `outcome`
//! one of `approved` / `rejected`), `share.guest.joined` (`properties`:
//! `{ guestID, nick, inviteID }`) and `share.guest.left` (`properties`:
//! `{ guestID, nick? }`).
//!
//! Session sharing cz.2 (collaboration): `share.lock.changed`
//! (`{ action, path, by, lock? }`), `share.chat.message` (the chat message),
//! `share.presence` (`{ action, guestID?, nick? }`), `share.conflict.asked` /
//! `share.conflict.resolved` (`share_negotiate`), and on the guest side
//! `share.remote.changed` (`{ shareID, state, ... }`) plus
//! `share.remote.event` (`{ shareID, event }`, a host event re-published
//! locally). See the constructors below for the payloads.

use tokio::sync::broadcast;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    pub directory: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub properties: serde_json::Value,
}

impl Event {
    pub fn new(kind: &str, directory: &str, session_id: &str) -> Self {
        Self {
            kind: kind.to_string(),
            directory: directory.to_string(),
            session_id: session_id.to_string(),
            properties: serde_json::Value::Null,
        }
    }

    pub fn with_properties(mut self, properties: serde_json::Value) -> Self {
        self.properties = properties;
        self
    }

    /// TOR B plugin declarations: `plugin.changed` for an instance
    /// directory, with `properties = { name, change }`. `change` is one of
    /// `installed` (declaration + slot dir created) / `enabled` /
    /// `disabled` (the `enabled` switch flipped).
    pub fn plugin_changed(directory: &str, name: &str, change: &str) -> Self {
        Self::new("plugin.changed", directory, "").with_properties(serde_json::json!({
            "name": name,
            "change": change,
        }))
    }

    /// Plugin install progress: `plugin.install.progress` for an instance
    /// directory, with `properties = { name, stage, detail }`.
    /// `stage` is one of `download` / `verify` / `unpack` / `install`.
    pub fn plugin_install_progress(directory: &str, name: &str, stage: &str, detail: &str) -> Self {
        Self::new("plugin.install.progress", directory, "").with_properties(serde_json::json!({
            "name": name,
            "stage": stage,
            "detail": detail,
        }))
    }

    /// Git state changed: `git.changed` for an instance directory, with
    /// `properties = { op, branch, dirty_count }`. Emitted by every mutating
    /// git route (stage/commit/reset/stash/checkout/branch/cherry-pick/sync)
    /// so the client panel can refresh.
    pub fn git_changed(
        directory: &str,
        op: &str,
        branch: Option<&str>,
        dirty_count: Option<usize>,
    ) -> Self {
        Self::new("git.changed", directory, "").with_properties(serde_json::json!({
            "op": op,
            "branch": branch,
            "dirty_count": dirty_count,
        }))
    }

    /// Batch submitted: `batch.submitted` — items uploaded and job created.
    pub fn batch_submitted(
        directory: &str,
        session_id: &str,
        batch_id: &str,
        count: usize,
    ) -> Self {
        Self::new("batch.submitted", directory, session_id).with_properties(serde_json::json!({
            "batchID": batch_id,
            "count": count,
        }))
    }

    /// Batch completed: `batch.completed` — all items processed.
    pub fn batch_completed(
        directory: &str,
        session_id: &str,
        batch_id: &str,
        ok: usize,
        failed: usize,
    ) -> Self {
        Self::new("batch.completed", directory, session_id).with_properties(serde_json::json!({
            "batchID": batch_id,
            "ok": ok,
            "failed": failed,
        }))
    }

    /// Batch failed: `batch.failed` — unrecoverable top-level error.
    pub fn batch_failed(directory: &str, session_id: &str, batch_id: &str, error: &str) -> Self {
        Self::new("batch.failed", directory, session_id).with_properties(serde_json::json!({
            "batchID": batch_id,
            "error": error,
        }))
    }

    /// `ask_user` is waiting for the user: `question.asked` (see the module
    /// header for the payload).
    pub fn question_asked(
        directory: &str,
        session_id: &str,
        request_id: &str,
        message_index: usize,
        questions: serde_json::Value,
    ) -> Self {
        Self::new("question.asked", directory, session_id).with_properties(serde_json::json!({
            "requestID": request_id,
            "sessionID": session_id,
            "messageIndex": message_index,
            "questions": questions,
        }))
    }

    /// `ask_user` finished: `question.resolved` with `outcome` `answered`,
    /// `timeout` or `aborted`; `answers` is set only for `answered`.
    pub fn question_resolved(
        directory: &str,
        session_id: &str,
        request_id: &str,
        message_index: usize,
        outcome: &str,
        answers: Option<serde_json::Value>,
    ) -> Self {
        let mut properties = serde_json::json!({
            "requestID": request_id,
            "messageIndex": message_index,
            "outcome": outcome,
        });
        if let Some(answers) = answers {
            properties["answers"] = answers;
        }
        Self::new("question.resolved", directory, session_id).with_properties(properties)
    }

    /// Batch progress: `batch.progress` — periodic update while polling.
    pub fn batch_progress(
        directory: &str,
        session_id: &str,
        batch_id: &str,
        done: usize,
        total: usize,
    ) -> Self {
        Self::new("batch.progress", directory, session_id).with_properties(serde_json::json!({
            "batchID": batch_id,
            "done": done,
            "total": total,
        }))
    }

    /// Share tunnel state: `share.tunnel` with `{ state, url?, error? }`.
    pub fn share_tunnel(
        directory: &str,
        state: &str,
        url: Option<&str>,
        error: Option<&str>,
    ) -> Self {
        let mut properties = serde_json::json!({ "state": state });
        if let Some(url) = url {
            properties["url"] = serde_json::json!(url);
        }
        if let Some(error) = error {
            properties["error"] = serde_json::json!(error);
        }
        Self::new("share.tunnel", directory, "").with_properties(properties)
    }

    /// A guest asked to join: `share.join.asked` with `{ requestID, inviteID, nick }`.
    pub fn share_join_asked(
        directory: &str,
        session_id: &str,
        request_id: &str,
        invite_id: &str,
        nick: &str,
    ) -> Self {
        Self::new("share.join.asked", directory, session_id).with_properties(serde_json::json!({
            "requestID": request_id,
            "inviteID": invite_id,
            "nick": nick,
        }))
    }

    /// A join request was resolved: `share.join.resolved` with `{ requestID, outcome }`.
    pub fn share_join_resolved(
        directory: &str,
        session_id: &str,
        request_id: &str,
        outcome: &str,
    ) -> Self {
        Self::new("share.join.resolved", directory, session_id).with_properties(serde_json::json!({
            "requestID": request_id,
            "outcome": outcome,
        }))
    }

    /// A guest joined: `share.guest.joined` with `{ guestID, nick, inviteID }`.
    pub fn share_guest_joined(
        directory: &str,
        session_id: &str,
        guest_id: &str,
        nick: &str,
        invite_id: &str,
    ) -> Self {
        Self::new("share.guest.joined", directory, session_id).with_properties(serde_json::json!({
            "guestID": guest_id,
            "nick": nick,
            "inviteID": invite_id,
        }))
    }

    /// A guest left: `share.guest.left` with `{ guestID }`.
    pub fn share_guest_left(directory: &str, session_id: &str, guest_id: &str) -> Self {
        Self::new("share.guest.left", directory, session_id).with_properties(serde_json::json!({
            "guestID": guest_id,
        }))
    }

    /// A guest's role or nickname changed: `share.guest.updated` with
    /// `{ guestID, nick, role }`.
    pub fn share_guest_updated(
        directory: &str,
        session_id: &str,
        guest_id: &str,
        nick: &str,
        role: &str,
    ) -> Self {
        Self::new("share.guest.updated", directory, session_id)
            .with_properties(serde_json::json!({ "guestID": guest_id, "nick": nick, "role": role }))
    }

    /// A guest turn lease started or ended. `kind` is `share.turn.started` or
    /// `share.turn.ended`; `outcome` (ended only) is `completed`, `aborted`
    /// or `revoked`.
    pub fn share_turn(
        kind: &str,
        directory: &str,
        session_id: &str,
        lease_id: &str,
        guest_id: &str,
        nick: &str,
        outcome: Option<&str>,
    ) -> Self {
        let mut properties = serde_json::json!({
            "leaseID": lease_id,
            "guestID": guest_id,
            "nick": nick,
        });
        if let Some(outcome) = outcome {
            properties["outcome"] = serde_json::json!(outcome);
        }
        Self::new(kind, directory, session_id).with_properties(properties)
    }

    /// A file lock changed: `share.lock.changed` with
    /// `{ action, path, by, lock? }` (`action` one of `locked` / `unlocked` /
    /// `transferred` / `expired`; `lock` is the lock after the change, absent
    /// once it is gone). Guests of every shared session of `directory` get it.
    pub fn share_lock_changed(
        directory: &str,
        session_id: &str,
        action: &str,
        path: &str,
        by: &str,
        lock: Option<serde_json::Value>,
    ) -> Self {
        let mut properties = serde_json::json!({ "action": action, "path": path, "by": by });
        if let Some(lock) = lock {
            properties["lock"] = lock;
        }
        Self::new("share.lock.changed", directory, session_id).with_properties(properties)
    }

    /// A chat message of a shared session: `share.chat.message` with the
    /// message (`{ id, sessionID, at, author, agent, text, to_model }`).
    pub fn share_chat_message(
        directory: &str,
        session_id: &str,
        message: serde_json::Value,
    ) -> Self {
        Self::new("share.chat.message", directory, session_id).with_properties(message)
    }

    /// Who is in a shared session changed: `share.presence` with
    /// `{ action, guestID?, nick? }`, `action` one of `joined` / `left` /
    /// `turn.started` / `turn.ended`. Clients refetch the participant list.
    pub fn share_presence(
        directory: &str,
        session_id: &str,
        action: &str,
        guest_id: Option<&str>,
        nick: Option<&str>,
    ) -> Self {
        Self::new("share.presence", directory, session_id).with_properties(serde_json::json!({
            "action": action,
            "guestID": guest_id,
            "nick": nick,
        }))
    }

    /// `share_negotiate` asks the other side: `share.conflict.asked` with
    /// `{ requestID, kind: "conflict", path, intent, question, from, to,
    /// toGuestID?, diff, options, questions, timeoutSecs }`. Answer with
    /// `POST /session/{id}/question/{requestID}` (host) or
    /// `POST /s/api/question/{requestID}/answer` (guest), `{ answers:
    /// { decision, note? } }`.
    pub fn share_conflict_asked(
        directory: &str,
        session_id: &str,
        properties: serde_json::Value,
    ) -> Self {
        Self::new("share.conflict.asked", directory, session_id).with_properties(properties)
    }

    /// A negotiation ended: `share.conflict.resolved` with
    /// `{ requestID, outcome, decision? }`, `outcome` one of `answered` /
    /// `timeout` / `aborted`.
    pub fn share_conflict_resolved(
        directory: &str,
        session_id: &str,
        request_id: &str,
        outcome: &str,
        decision: Option<&str>,
    ) -> Self {
        Self::new("share.conflict.resolved", directory, session_id).with_properties(
            serde_json::json!({
                "requestID": request_id,
                "outcome": outcome,
                "decision": decision,
            }),
        )
    }

    /// Guest side: a joined remote session changed: `share.remote.changed`
    /// with `{ shareID, state, turn? }`, `state` one of `joined` / `left` /
    /// `connected` / `disconnected` / `busy` / `idle`. Local only; `sessionID`
    /// is empty.
    pub fn share_remote_changed(share_id: &str, state: &str, extra: serde_json::Value) -> Self {
        let mut properties = serde_json::json!({ "shareID": share_id, "state": state });
        if let (Some(obj), Some(more)) = (properties.as_object_mut(), extra.as_object()) {
            for (k, v) in more {
                obj.insert(k.clone(), v.clone());
            }
        }
        Self::new("share.remote.changed", "", "").with_properties(properties)
    }

    /// Guest side: an event of a joined remote session, re-published on the
    /// local bus as `share.remote.event` with `{ shareID, event }` (`event`
    /// is the host's envelope). Lets the GUI see conflicts, chat, locks and
    /// presence without holding the remote SSE open.
    pub fn share_remote_event(share_id: &str, event: serde_json::Value) -> Self {
        Self::new("share.remote.event", "", "")
            .with_properties(serde_json::json!({ "shareID": share_id, "event": event }))
    }
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Event>,
}
impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    /// Publish an event; a missing subscriber is not an error.
    pub fn publish(&self, event: Event) {
        let kind = event.kind.clone();
        if self.tx.send(event).is_err() {
            tracing::debug!("event {kind} dropped: no active subscribers");
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(1024)
    }
}
