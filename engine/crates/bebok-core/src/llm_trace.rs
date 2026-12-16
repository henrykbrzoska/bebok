use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, RwLock};

use serde::Serialize;

/// Global trace singleton — push from the agent loop, read from the debug
/// route. `Arc` inside so every clone refers to the same ring.
pub static LLM_TRACE: LazyLock<Arc<LlmTrace>> = LazyLock::new(|| Arc::new(LlmTrace::new(2)));

/// One captured LLM call: request body + response summary (or error).
#[derive(Debug, Clone, Serialize)]
pub struct LlmCall {
    pub id: u64,
    pub ts: i64,
    pub model: String,
    pub request: serde_json::Value,
    pub response: serde_json::Value,
}

/// Thread-safe ring buffer holding the last `capacity` LLM calls.
#[derive(Debug)]
pub struct LlmTrace {
    inner: RwLock<VecDeque<LlmCall>>,
    capacity: usize,
    counter: std::sync::atomic::AtomicU64,
}

impl LlmTrace {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: RwLock::new(VecDeque::with_capacity(capacity)),
            capacity,
            counter: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn next_id(&self) -> u64 {
        self.counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub fn push(&self, call: LlmCall) {
        let mut q = self.inner.write().unwrap();
        if q.len() >= self.capacity {
            q.pop_front();
        }
        q.push_back(call);
    }

    pub fn complete(&self, id: u64, response: serde_json::Value) {
        let mut q = self.inner.write().unwrap();
        if let Some(call) = q.iter_mut().find(|c| c.id == id) {
            call.response = response;
        }
    }

    pub fn list(&self) -> Vec<LlmCall> {
        self.inner.read().unwrap().iter().cloned().collect()
    }

    pub fn clear(&self) {
        self.inner.write().unwrap().clear();
    }
}

/// Convenience: push to the global trace. Call from the agent loop.
pub fn push_llm_call(call: LlmCall) {
    LLM_TRACE.push(call);
}

/// Begin a call: visible in `GET /debug/log` immediately with
/// `response = { pending: true }`, so the in-flight (last) request is never
pub fn begin_llm_call(model: String, request: serde_json::Value) -> u64 {
    let id = LLM_TRACE.next_id();
    LLM_TRACE.push(LlmCall {
        id,
        ts: crate::util::now_ms(),
        model,
        request,
        response: serde_json::json!({ "pending": true }),
    });
    id
}

/// Finish a call started with [`begin_llm_call`].
pub fn complete_llm_call(id: u64, response: serde_json::Value) {
    LLM_TRACE.complete(id, response);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_call(id: u64) -> LlmCall {
        LlmCall {
            id,
            ts: 1000 + id as i64,
            model: format!("model-{id}"),
            request: serde_json::json!({"seq": id}),
            response: serde_json::json!({"ok": true}),
        }
    }

    #[test]
    fn ring_cap_2() {
        let trace = LlmTrace::new(2);
        trace.push(dummy_call(1));
        trace.push(dummy_call(2));
        trace.push(dummy_call(3));

        let calls = trace.list();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, 2);
        assert_eq!(calls[1].id, 3);
    }

    #[test]
    fn complete_updates_pending_in_place() {
        let trace = LlmTrace::new(2);
        trace.push(LlmCall {
            id: 7,
            ts: 1000,
            model: "m".to_string(),
            request: serde_json::json!({}),
            response: serde_json::json!({ "pending": true }),
        });
        trace.complete(7, serde_json::json!({ "ok": true }));
        let calls = trace.list();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].response, serde_json::json!({ "ok": true }));
    }
}
