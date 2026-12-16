use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::RwLock;

use crate::tool::Tool;

/// Which slice of the registry a tool came from (F7-7: shown as the
/// `source` column of the tool-safety table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSource {
    Builtin,
    Dynamic,
    Mcp,
}

/// A tool with a config-supplied description (`tool_config.<name>.description`).
///
/// Wraps the real tool so every LLM schema builder sees the custom text while
/// execution, parameters and safety hints stay the built-in ones.
struct DescriptionOverride {
    inner: Arc<dyn Tool>,
    description: String,
}

#[async_trait::async_trait]
impl Tool for DescriptionOverride {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters_schema(&self) -> serde_json::Value {
        self.inner.parameters_schema()
    }
    async fn execute(&self, ctx: crate::ToolCtx, args: serde_json::Value) -> crate::ToolOutput {
        self.inner.execute(ctx, args).await
    }
    fn is_read_only(&self) -> bool {
        self.inner.is_read_only()
    }
    fn is_read_only_for(&self, args: &serde_json::Value) -> bool {
        self.inner.is_read_only_for(args)
    }
    fn destructive_hint(&self) -> Option<bool> {
        self.inner.destructive_hint()
    }
    fn read_only_hint(&self) -> Option<bool> {
        self.inner.read_only_hint()
    }
}

/// A per-instance registry of available tools, keyed by name.
pub struct ToolRegistry {
    builtin: Vec<Arc<dyn Tool>>,
    dynamic: RwLock<HashMap<String, Arc<dyn Tool>>>,
    mcp: RwLock<HashMap<String, Arc<dyn Tool>>>,
    disabled: RwLock<HashSet<String>>,
    descriptions: RwLock<HashMap<String, String>>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl ToolRegistry {
    pub fn new(builtin: Vec<Arc<dyn Tool>>) -> Self {
        Self {
            builtin,
            dynamic: RwLock::new(HashMap::new()),
            mcp: RwLock::new(HashMap::new()),
            disabled: RwLock::new(HashSet::new()),
            descriptions: RwLock::new(HashMap::new()),
        }
    }

    pub fn set_builtin_enabled(&self, name: &str, enabled: bool) {
        if !self.builtin.iter().any(|t| t.name() == name) {
            return;
        }
        self.set_enabled(name, enabled);
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) {
        let mut disabled = self.disabled.write().unwrap();
        if enabled {
            disabled.remove(name);
        } else {
            disabled.insert(name.to_string());
        }
    }

    pub fn is_disabled(&self, name: &str) -> bool {
        self.disabled.read().unwrap().contains(name)
    }

    pub fn builtin_disabled(&self, name: &str) -> bool {
        self.is_disabled(name)
    }

    pub fn clear_disabled(&self) {
        self.disabled.write().unwrap().clear();
    }

    pub fn clear_description_overrides(&self) {
        self.descriptions.write().unwrap().clear();
    }

    pub fn set_description_override(&self, name: &str, description: Option<&str>) {
        let mut map = self.descriptions.write().unwrap();
        match description.map(str::trim).filter(|d| !d.is_empty()) {
            Some(d) => {
                map.insert(name.to_string(), d.to_string());
            }
            None => {
                map.remove(name);
            }
        }
    }

    pub fn description_override(&self, name: &str) -> Option<String> {
        self.descriptions.read().unwrap().get(name).cloned()
    }

    fn with_override(&self, tool: Arc<dyn Tool>) -> Arc<dyn Tool> {
        let name = tool.name();
        match self.descriptions.read().unwrap().get(name) {
            Some(description) => Arc::new(DescriptionOverride {
                inner: tool,
                description: description.clone(),
            }),
            None => tool,
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        if self.is_disabled(name) {
            return None;
        }
        if let Some(t) = self.dynamic.read().unwrap().get(name) {
            return Some(self.with_override(t.clone()));
        }
        if let Some(t) = self.builtin.iter().find(|t| t.name() == name) {
            return Some(self.with_override(t.clone()));
        }
        let mcp = self.mcp.read().unwrap().get(name).cloned();
        mcp.map(|t| self.with_override(t))
    }

    pub fn list(&self) -> Vec<Arc<dyn Tool>> {
        self.list_with_source()
            .into_iter()
            .map(|(_, t)| t)
            .collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.list().iter().map(|t| t.name().to_string()).collect()
    }

    pub fn list_with_source(&self) -> Vec<(ToolSource, Arc<dyn Tool>)> {
        let dynamic = self.dynamic.read().unwrap();
        let disabled = self.disabled.read().unwrap();
        let mut out: Vec<(ToolSource, Arc<dyn Tool>)> = dynamic
            .values()
            .filter(|t| !disabled.contains(t.name()))
            .map(|t| (ToolSource::Dynamic, t.clone()))
            .collect();
        out.extend(
            self.builtin
                .iter()
                .filter(|t| !dynamic.contains_key(t.name()) && !disabled.contains(t.name()))
                .map(|t| (ToolSource::Builtin, t.clone())),
        );
        drop(disabled);
        drop(dynamic);
        out.extend(
            self.mcp
                .read()
                .unwrap()
                .values()
                .filter(|t| !self.is_disabled(t.name()))
                .map(|t| (ToolSource::Mcp, t.clone())),
        );
        out.into_iter()
            .map(|(s, t)| (s, self.with_override(t)))
            .collect()
    }

    pub fn list_all_with_source(&self) -> Vec<(ToolSource, Arc<dyn Tool>)> {
        let dynamic = self.dynamic.read().unwrap();
        let mut out: Vec<(ToolSource, Arc<dyn Tool>)> = dynamic
            .values()
            .map(|t| (ToolSource::Dynamic, t.clone()))
            .collect();
        out.extend(
            self.builtin
                .iter()
                .filter(|t| !dynamic.contains_key(t.name()))
                .map(|t| (ToolSource::Builtin, t.clone())),
        );
        drop(dynamic);
        out.extend(
            self.mcp
                .read()
                .unwrap()
                .values()
                .map(|t| (ToolSource::Mcp, t.clone())),
        );
        out.into_iter()
            .map(|(s, t)| (s, self.with_override(t)))
            .collect()
    }

    pub fn default_description(&self, name: &str) -> Option<String> {
        if let Some(t) = self.dynamic.read().unwrap().get(name) {
            return Some(t.description().to_string());
        }
        if let Some(t) = self.builtin.iter().find(|t| t.name() == name) {
            return Some(t.description().to_string());
        }
        self.mcp
            .read()
            .unwrap()
            .get(name)
            .map(|t| t.description().to_string())
    }

    pub fn source_of(&self, name: &str) -> Option<ToolSource> {
        if self.is_disabled(name) {
            return None;
        }
        if self.dynamic.read().unwrap().contains_key(name) {
            return Some(ToolSource::Dynamic);
        }
        if self.builtin.iter().any(|t| t.name() == name) {
            return Some(ToolSource::Builtin);
        }
        if self.mcp.read().unwrap().contains_key(name) {
            return Some(ToolSource::Mcp);
        }
        None
    }

    pub fn register_tool(&self, tool: Arc<dyn Tool>) -> bool {
        let mut map = self.dynamic.write().unwrap();
        map.insert(tool.name().to_string(), tool).is_none()
    }

    pub fn unregister_tool(&self, name: &str) -> bool {
        self.dynamic.write().unwrap().remove(name).is_some()
    }

    pub fn set_mcp_tools(&self, tools: Vec<Arc<dyn Tool>>) {
        let mut map = HashMap::new();
        for t in tools {
            map.insert(t.name().to_string(), t);
        }
        *self.mcp.write().unwrap() = map;
    }

    pub fn clear_mcp_tools(&self) {
        self.mcp.write().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCtx;
    use crate::tool::ToolOutput;
    use async_trait::async_trait;
    use serde_json::Value;

    struct StubTool(&'static str);

    #[async_trait]
    impl Tool for StubTool {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "stub"
        }
        fn parameters_schema(&self) -> Value {
            serde_json::json!({})
        }
        async fn execute(&self, _ctx: ToolCtx, _args: Value) -> ToolOutput {
            ToolOutput::new("", "")
        }
        fn is_read_only(&self) -> bool {
            true
        }
    }

    #[test]
    fn list_dedups_dynamic_shadow_of_builtin() {
        let reg = ToolRegistry::new(vec![Arc::new(StubTool("grep"))]);
        reg.register_tool(Arc::new(StubTool("grep")));
        let names = reg.names();
        assert_eq!(
            names.iter().filter(|n| *n == "grep").count(),
            1,
            "names: {names:?}"
        );
        assert_eq!(reg.source_of("grep"), Some(ToolSource::Dynamic));
    }

    #[test]
    fn disabling_a_builtin_hides_it_everywhere() {
        let reg = ToolRegistry::new(vec![Arc::new(StubTool("ssh")), Arc::new(StubTool("bash"))]);
        assert!(reg.names().contains(&"ssh".to_string()));

        reg.set_builtin_enabled("ssh", false);
        assert!(reg.builtin_disabled("ssh"));
        assert!(reg.get("ssh").is_none(), "get() still returns the tool");
        assert!(
            !reg.names().contains(&"ssh".to_string()),
            "names() leaks it"
        );
        assert!(
            reg.list().iter().all(|t| t.name() != "ssh"),
            "list() leaks it"
        );
        assert_eq!(reg.source_of("ssh"), None);
        assert!(reg.names().contains(&"bash".to_string()));

        reg.set_builtin_enabled("ssh", true);
        assert!(!reg.builtin_disabled("ssh"));
        assert!(
            reg.get("ssh").is_some(),
            "re-enable did not restore the tool"
        );
        assert!(reg.names().contains(&"ssh".to_string()));
    }

    #[test]
    fn set_enabled_covers_all_slices_and_description_override_applies() {
        let reg = ToolRegistry::new(vec![Arc::new(StubTool("bash"))]);
        reg.register_tool(Arc::new(StubTool("code_ast")));
        reg.set_mcp_tools(vec![Arc::new(StubTool("mcp__srv__thing"))]);

        reg.set_enabled("code_ast", false);
        reg.set_enabled("mcp__srv__thing", false);
        assert!(reg.get("code_ast").is_none());
        assert!(reg.get("mcp__srv__thing").is_none());
        assert!(!reg.names().contains(&"code_ast".to_string()));
        assert!(!reg.names().contains(&"mcp__srv__thing".to_string()));
        assert_eq!(reg.source_of("code_ast"), None);
        let all: Vec<String> = reg
            .list_all_with_source()
            .into_iter()
            .map(|(_, t)| t.name().to_string())
            .collect();
        assert!(all.contains(&"code_ast".to_string()));
        assert!(all.contains(&"mcp__srv__thing".to_string()));

        reg.set_enabled("code_ast", true);
        assert!(reg.get("code_ast").is_some());

        assert_eq!(reg.default_description("bash").as_deref(), Some("stub"));
        reg.set_description_override("bash", Some("custom bash text"));
        let bash = reg.get("bash").unwrap();
        assert_eq!(bash.description(), "custom bash text");
        assert_eq!(reg.default_description("bash").as_deref(), Some("stub"));
        reg.set_description_override("bash", None);
        assert_eq!(reg.get("bash").unwrap().description(), "stub");
    }
}
