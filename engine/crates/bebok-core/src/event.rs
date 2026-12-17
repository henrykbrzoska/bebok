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

    pub fn plugin_changed(directory: &str, name: &str, change: &str) -> Self {
        Self::new("plugin.changed", directory, "").with_properties(serde_json::json!({
            "name": name,
            "change": change,
        }))
    }

    pub fn plugin_install_progress(directory: &str, name: &str, stage: &str, detail: &str) -> Self {
        Self::new("plugin.install.progress", directory, "").with_properties(serde_json::json!({
            "name": name,
            "stage": stage,
            "detail": detail,
        }))
    }

    /// `model.download.progress`: bytes fetched so far for a local model.
    pub fn model_download_progress(directory: &str, id: &str, downloaded: u64, total: u64) -> Self {
        Self::new("model.download.progress", directory, "").with_properties(serde_json::json!({
            "id": id,
            "downloaded": downloaded,
            "total": total,
        }))
    }

    /// `model.state`: lifecycle change of a local model (`downloading`,
    /// `downloaded`, `starting`, `running`, `stopped`, `error`, ...).
    pub fn model_state(directory: &str, id: &str, state: &str, port: Option<u16>) -> Self {
        let mut props = serde_json::json!({ "id": id, "state": state });
        if let Some(port) = port {
            props["port"] = serde_json::json!(port);
        }
        Self::new("model.state", directory, "").with_properties(props)
    }

    /// `computer.frame`: one screen frame of a computer-use session.
    pub fn computer_frame(
        directory: &str,
        session_id: &str,
        properties: serde_json::Value,
    ) -> Self {
        Self::new("computer.frame", directory, session_id).with_properties(properties)
    }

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

    pub fn batch_failed(directory: &str, session_id: &str, batch_id: &str, error: &str) -> Self {
        Self::new("batch.failed", directory, session_id).with_properties(serde_json::json!({
            "batchID": batch_id,
            "error": error,
        }))
    }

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

    pub fn share_guest_left(directory: &str, session_id: &str, guest_id: &str) -> Self {
        Self::new("share.guest.left", directory, session_id).with_properties(serde_json::json!({
            "guestID": guest_id,
        }))
    }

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

    pub fn share_chat_message(
        directory: &str,
        session_id: &str,
        message: serde_json::Value,
    ) -> Self {
        Self::new("share.chat.message", directory, session_id).with_properties(message)
    }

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

    pub fn share_conflict_asked(
        directory: &str,
        session_id: &str,
        properties: serde_json::Value,
    ) -> Self {
        Self::new("share.conflict.asked", directory, session_id).with_properties(properties)
    }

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

    pub fn share_remote_changed(share_id: &str, state: &str, extra: serde_json::Value) -> Self {
        let mut properties = serde_json::json!({ "shareID": share_id, "state": state });
        if let (Some(obj), Some(more)) = (properties.as_object_mut(), extra.as_object()) {
            for (k, v) in more {
                obj.insert(k.clone(), v.clone());
            }
        }
        Self::new("share.remote.changed", "", "").with_properties(properties)
    }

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
