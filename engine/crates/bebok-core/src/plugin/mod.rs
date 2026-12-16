//! Plugin host + event-observer API (pluginowalność).

pub mod index_rescan;

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::event::{Event, EventBus};

/// A hook point in the agent lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hook(pub &'static str);

impl Hook {
    pub const BEFORE_REQUEST: Hook = Hook("before.request");
    pub const BEFORE_TOOL: Hook = Hook("before.tool");
    pub const AFTER_TOOL: Hook = Hook("after.tool");
    pub const TURN_END: Hook = Hook("turn.end");
    pub const PERMISSION_RESOLVED: Hook = Hook("permission.resolved");
    pub const AFTER_FILE_WRITE: Hook = Hook("after.file_write");
    pub const INSTANCE_CREATED: Hook = Hook("instance.created");
    pub const BEFORE_PERMISSION_ASK: Hook = Hook("before.permission.ask");
}

impl fmt::Display for Hook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Payload for [`Hook::BEFORE_REQUEST`]: the provider request a plugin may
/// inspect and mutate (append system text, ...).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestHook {
    pub model: String,
    pub system: String,
    pub messages: Vec<RequestMessage>,
}

/// One provider-request message, mirrored for plugins (role + text + counts).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestMessage {
    pub role: String,
    pub text: String,
    pub tool_calls: usize,
    pub tool_results: usize,
}

impl RequestHook {
    pub fn new(
        model: impl Into<String>,
        system: impl Into<String>,
        messages: Vec<RequestMessage>,
    ) -> Self {
        Self {
            model: model.into(),
            system: system.into(),
            messages,
        }
    }

    pub fn push_system(&mut self, text: &str) {
        if !self.system.is_empty() {
            self.system.push('\n');
        }
        self.system.push_str(text);
    }
}

/// Payload for [`Hook::BEFORE_TOOL`]: veto gate before execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallHook {
    pub tool: String,
    pub input: serde_json::Value,
    pub allowed: bool,
}

impl ToolCallHook {
    pub fn deny(&mut self) {
        self.allowed = false;
    }
}

/// Payload for [`Hook::AFTER_TOOL`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResultHook {
    pub tool: String,
    pub ok: bool,
    pub output: String,
}

/// Payload for [`Hook::TURN_END`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnHook {
    pub ok: bool,
    pub messages: usize,
}

/// Payload for [`Hook::BEFORE_PERMISSION_ASK`]: lets a plugin
/// auto-decide before the user popup appears.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionAskHook {
    pub tool: String,
    pub input: serde_json::Value,
    pub pattern: String,
    pub agent: String,
    pub directory: String,
    #[serde(default)]
    pub decision: Option<String>,
}

/// Payload for [`Hook::PERMISSION_RESOLVED`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionHook {
    pub tool: String,
    pub decision: String,
    pub pattern: String,
}

/// Payload for [`Hook::AFTER_FILE_WRITE`]: a tool successfully mutated a
/// file. `path` is the tool's `path` argument (instance-relative); tools
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileWriteHook {
    pub tool: String,
    pub path: Option<String>,
    pub directory: String,
}

/// Payload for [`Hook::INSTANCE_CREATED`]: a store instance was created
/// (or lazily attached).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceCreatedHook {
    pub directory: String,
}

/// Result of running one plugin at one hook.
#[derive(Debug)]
pub enum HookResult {
    Continue,
    Changed,
    Stop(Option<String>),
}

/// A plugin: event observer + typed hook filters + action handler.
#[async_trait]
pub trait BebokPlugin: Send + Sync {
    fn name(&self) -> &str;

    async fn on_event(&self, _event: &Event) {}

    async fn on_hook(&self, _hook: Hook, _payload: &mut serde_json::Value) -> HookResult {
        HookResult::Continue
    }

    async fn on_action(
        &self,
        _action: &str,
        _input: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        None
    }
}

struct PluginInner {
    plugins: RwLock<Vec<Arc<dyn BebokPlugin>>>,
    bus: RwLock<Option<EventBus>>,
    dispatch: tokio::sync::mpsc::UnboundedSender<Event>,
}

/// The plugin host: owns plugins, fans events out to them, runs hooks.
#[derive(Clone)]
pub struct PluginHost {
    inner: Arc<PluginInner>,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost {
    pub fn new() -> Self {
        let (dispatch, mut rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
        let inner = Arc::new(PluginInner {
            plugins: RwLock::new(Vec::new()),
            bus: RwLock::new(None),
            dispatch,
        });
        let inner2 = inner.clone();
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                let plugins = inner2.plugins.read().await.clone();
                for p in plugins {
                    p.on_event(&event).await;
                }
            }
        });
        Self { inner }
    }

    pub fn global() -> PluginHost {
        static GLOBAL: OnceLock<PluginHost> = OnceLock::new();
        GLOBAL.get_or_init(PluginHost::new).clone()
    }

    pub async fn attach(&self, bus: &EventBus) {
        let mut slot = self.inner.bus.write().await;
        if slot.is_some() {
            return;
        }
        *slot = Some(bus.clone());
        let mut rx = bus.subscribe();
        let dispatch = self.inner.dispatch.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if dispatch.send(event).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("plugin event pipe lagged, dropped {n} events");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    pub async fn register(&self, plugin: Arc<dyn BebokPlugin>) {
        let mut plugins = self.inner.plugins.write().await;
        if let Some(pos) = plugins.iter().position(|p| p.name() == plugin.name()) {
            tracing::warn!(
                "plugin '{}' already registered; replacing it",
                plugin.name()
            );
            plugins[pos] = plugin;
            return;
        }
        plugins.push(plugin);
    }

    pub async fn unregister(&self, name: &str) -> bool {
        let mut plugins = self.inner.plugins.write().await;
        let before = plugins.len();
        plugins.retain(|p| p.name() != name);
        plugins.len() != before
    }

    pub async fn names(&self) -> Vec<String> {
        self.inner
            .plugins
            .read()
            .await
            .iter()
            .map(|p| p.name().to_string())
            .collect()
    }

    pub async fn has_plugins(&self) -> bool {
        !self.inner.plugins.read().await.is_empty()
    }

    pub async fn invoke(
        &self,
        name: &str,
        action: &str,
        input: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        let plugins = self.inner.plugins.read().await.clone();
        for p in plugins {
            if p.name() == name {
                return p.on_action(action, input).await;
            }
        }
        None
    }

    pub async fn run_hook<T>(&self, hook: Hook, payload: &mut T)
    where
        T: Send + Clone + Serialize + serde::de::DeserializeOwned + 'static,
    {
        let plugins = self.inner.plugins.read().await.clone();
        for p in plugins {
            let mut value = match serde_json::to_value(payload.clone()) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match p.on_hook(hook, &mut value).await {
                HookResult::Continue => {}
                HookResult::Changed => {
                    if let Ok(decoded) = serde_json::from_value::<T>(value) {
                        *payload = decoded;
                    }
                }
                HookResult::Stop(message) => {
                    if let Some(m) = message {
                        tracing::warn!("plugin '{}' stopped hook {hook}: {m}", p.name());
                    }
                    break;
                }
            }
        }
    }
}

/// List the hook points the engine currently exposes (for tooling/docs).
pub fn hook_names() -> Vec<&'static str> {
    vec![
        Hook::BEFORE_REQUEST.0,
        Hook::BEFORE_TOOL.0,
        Hook::AFTER_TOOL.0,
        Hook::TURN_END.0,
        Hook::PERMISSION_RESOLVED.0,
        Hook::AFTER_FILE_WRITE.0,
        Hook::INSTANCE_CREATED.0,
        Hook::BEFORE_PERMISSION_ASK.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Spy {
        events: AtomicUsize,
        veto: bool,
    }

    #[async_trait::async_trait]
    impl BebokPlugin for Spy {
        fn name(&self) -> &str {
            "spy"
        }
        async fn on_event(&self, _event: &Event) {
            self.events.fetch_add(1, Ordering::SeqCst);
        }
        async fn on_hook(&self, hook: Hook, payload: &mut serde_json::Value) -> HookResult {
            if hook == Hook::BEFORE_TOOL
                && let Some(serde_json::Value::Bool(allowed)) = payload.get_mut("allowed")
                && self.veto
                && *allowed
            {
                *allowed = false;
                return HookResult::Changed;
            }
            HookResult::Continue
        }
    }

    #[tokio::test]
    async fn observer_gets_bus_events() {
        let host = PluginHost::new();
        let spy = Arc::new(Spy {
            events: AtomicUsize::new(0),
            veto: false,
        });
        host.register(spy.clone()).await;

        let bus = EventBus::default();
        host.attach(&bus).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        for _ in 0..3 {
            bus.publish(Event::new("session.updated", "/tmp", "s1"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(spy.events.load(Ordering::SeqCst), 3);

        assert!(host.names().await.contains(&"spy".to_string()));
        assert!(host.unregister("spy").await);
        assert!(!host.names().await.contains(&"spy".to_string()));
    }

    #[tokio::test]
    async fn hook_can_veto_tool_call() {
        let host = PluginHost::new();
        let spy = Arc::new(Spy {
            events: AtomicUsize::new(0),
            veto: true,
        });
        host.register(spy).await;

        let mut payload = ToolCallHook {
            tool: "bash".into(),
            input: serde_json::json!({ "command": "rm -rf /" }),
            allowed: true,
        };
        host.run_hook(Hook::BEFORE_TOOL, &mut payload).await;
        assert!(!payload.allowed, "plugin must veto the call");
    }

    #[tokio::test]
    async fn hook_can_mutate_system_prompt() {
        let host = PluginHost::new();
        struct SysInject;
        #[async_trait::async_trait]
        impl BebokPlugin for SysInject {
            fn name(&self) -> &str {
                "sysinject"
            }
            async fn on_hook(&self, hook: Hook, payload: &mut serde_json::Value) -> HookResult {
                if hook == Hook::BEFORE_REQUEST
                    && let Some(serde_json::Value::String(sys)) = payload.get_mut("system")
                    && !sys.contains("plugin note")
                {
                    sys.push_str("\nplugin note: injected");
                    return HookResult::Changed;
                }
                HookResult::Continue
            }
        }
        host.register(Arc::new(SysInject)).await;
        let mut payload = RequestHook::new("m", "base", vec![]);
        host.run_hook(Hook::BEFORE_REQUEST, &mut payload).await;
        assert!(payload.system.contains("plugin note: injected"));
    }
}
