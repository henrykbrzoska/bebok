use serde::{Deserialize, Serialize};
use serde_json::Value;

use bebok_llm::ProviderSpec;

pub const DEFAULT_MODEL: &str = "opencode/mimo-v2.6-flash-free";
pub const DEFAULT_MAX_TOKENS: u32 = 8192;
/// Default context budget in tokens before pruning/compaction kicks in.
pub const DEFAULT_CONTEXT_BUDGET: usize = 64_000;
/// Default cap on a single tool output (bytes, tail preserved).
pub const DEFAULT_TOOL_OUTPUT_CAP: usize = 32 * 1024;
/// Max length for `ui.customCss` (plain text, truncated when longer).
pub const MAX_CUSTOM_CSS_LEN: usize = 200 * 1024;
/// Max number of entries in `ui.customCssFiles`.
pub const MAX_CUSTOM_CSS_FILES: usize = 32;

/// Client-only UI overrides. Both fields are plain text (CSS), stored and
/// served verbatim; the engine never executes them (consumed by the client).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiConfig {
    #[serde(
        default,
        rename = "customCss",
        alias = "custom_css",
        skip_serializing_if = "String::is_empty"
    )]
    pub custom_css: String,
    #[serde(
        default,
        rename = "customCssFiles",
        alias = "custom_css_files",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub custom_css_files: Vec<String>,
}

impl UiConfig {
    pub fn sanitize_css(s: &str) -> String {
        if s.len() > MAX_CUSTOM_CSS_LEN {
            let mut end = MAX_CUSTOM_CSS_LEN;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            s[..end].to_string()
        } else {
            s.to_string()
        }
    }

    pub fn sanitize_files(files: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in files {
            let t = f.trim();
            if t.is_empty() {
                continue;
            }
            let t: String = t.chars().take(1024).collect();
            if !out.contains(&t) {
                out.push(t);
            }
            if out.len() >= MAX_CUSTOM_CSS_FILES {
                break;
            }
        }
        out
    }
}

/// One member of the parallel-agents fleet.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FleetMember {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: String,
}

/// Toggleable parallel-agents fleet configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FleetConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub members: Vec<FleetMember>,
}

/// Default cap on the code-map prompt section (tokens).
pub const DEFAULT_CODE_MAP_MAX_TOKENS: usize = 400;
/// Default directory depth scanned for the code map (root children = 1).
pub const DEFAULT_CODE_MAP_MAX_DEPTH: usize = 3;

/// Default max files for the code graph index.
pub const DEFAULT_CODE_GRAPH_MAX_FILES: usize = 5000;

/// Default max files scanned by the built-in full-text code index.
pub const DEFAULT_CODE_INDEX_MAX_FILES: usize = 10_000;

/// Default max files parsed per `code_ast` query.
pub const DEFAULT_AST_SEARCH_MAX_FILES: usize = 2000;

/// Code-graph configuration (`code_graph`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeGraphConfig {
    pub enabled: bool,
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
    pub max_files: usize,
}

impl Default for CodeGraphConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ignore_patterns: Vec::new(),
            max_files: DEFAULT_CODE_GRAPH_MAX_FILES,
        }
    }
}

/// Built-in full-text code index (`code_index`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeIndexConfig {
    pub enabled: bool,
    pub max_files: usize,
}

impl Default for CodeIndexConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_files: DEFAULT_CODE_INDEX_MAX_FILES,
        }
    }
}

/// Pre-computed project code map configuration (`code_map`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeMapConfig {
    pub enabled: bool,
    pub max_tokens: usize,
    pub max_depth: usize,
    #[serde(default)]
    pub overrides: std::collections::HashMap<String, String>,
}

impl Default for CodeMapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_tokens: DEFAULT_CODE_MAP_MAX_TOKENS,
            max_depth: DEFAULT_CODE_MAP_MAX_DEPTH,
            overrides: std::collections::HashMap::new(),
        }
    }
}

/// `verify.buildTest` policy â€” whether the agent runs builds/tests autonomously.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildTestMode {
    #[default]
    Auto,
    Ask,
    Off,
}

impl BuildTestMode {
    pub fn from_config(section: &serde_json::Value) -> Self {
        section
            .get("buildTest")
            .and_then(serde_json::Value::as_str)
            .and_then(Self::parse)
            .unwrap_or_default()
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "ask" => Some(Self::Ask),
            "off" | "none" | "never" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }
}

/// Remote-server access config (`ssh`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshConfig {
    pub enabled: bool,
}

impl Default for SshConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Local (on-machine) model runtime config (`local_models`, global only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LocalModelsConfig {
    /// Optional override path to a `llama-server` binary; empty = use the
    /// engine-managed download under `<data dir>/bebok/llama/<tag>/`.
    pub llama_server_path: String,
}

/// Default step cap for one `computer_use` run.
pub const DEFAULT_COMPUTER_USE_MAX_STEPS: u32 = 10;

/// Computer-use config (`computer_use`, project-overridable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComputerUseConfig {
    pub enabled: bool,
    pub model: String,
    pub max_steps: u32,
    pub display: u32,
}

impl Default for ComputerUseConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: String::new(),
            max_steps: DEFAULT_COMPUTER_USE_MAX_STEPS,
            display: 0,
        }
    }
}

/// Session sharing config (`share`, PR1 host cz.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareConfig {
    pub enabled: bool,
    pub ngrok_authtoken: String,
    pub default_ttl_minutes: u32,
    pub max_guests: u32,
    pub guest_tools: Vec<String>,
    pub guest_policy: GuestPolicy,
}

impl Default for ShareConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ngrok_authtoken: String::new(),
            default_ttl_minutes: 60,
            max_guests: 4,
            guest_tools: Vec::new(),
            guest_policy: GuestPolicy::default(),
        }
    }
}

/// `share.guest_policy`: collaboration features of a shared session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuestPolicy {
    pub enabled: bool,
    pub locks: ShareLocksPolicy,
    pub negotiation: ShareNegotiationPolicy,
    pub chat: ShareChatPolicy,
    pub expose_changes: bool,
    pub expose_files: bool,
}

impl Default for GuestPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            locks: ShareLocksPolicy::default(),
            negotiation: ShareNegotiationPolicy::default(),
            chat: ShareChatPolicy::default(),
            expose_changes: true,
            expose_files: true,
        }
    }
}

/// `share.guest_policy.locks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareLocksPolicy {
    pub enabled: bool,
    pub auto_lock_on_write: bool,
    pub manual_ttl_secs: u64,
    pub guest_can_lock: bool,
}

impl Default for ShareLocksPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_lock_on_write: true,
            manual_ttl_secs: 1800,
            guest_can_lock: true,
        }
    }
}

/// `share.guest_policy.negotiation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareNegotiationPolicy {
    pub enabled: bool,
    pub timeout_secs: u64,
    pub max_patch_bytes: usize,
}

impl Default for ShareNegotiationPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout_secs: 300,
            max_patch_bytes: 200_000,
        }
    }
}

/// `share.guest_policy.chat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareChatPolicy {
    pub enabled: bool,
    pub to_model_default: bool,
}

impl Default for ShareChatPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            to_model_default: false,
        }
    }
}

/// AST-aware structural search config (`ast_search`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AstSearchConfig {
    pub enabled: bool,
    /// Max files to parse per query (safety cap).
    pub max_files: usize,
    #[serde(default = "default_ast_languages")]
    pub languages: Vec<String>,
}

fn default_ast_languages() -> Vec<String> {
    vec![
        "rs".into(),
        "ts".into(),
        "tsx".into(),
        "js".into(),
        "jsx".into(),
        "mjs".into(),
        "cjs".into(),
        "php".into(),
        "py".into(),
    ]
}

impl Default for AstSearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_files: DEFAULT_AST_SEARCH_MAX_FILES,
            languages: default_ast_languages(),
        }
    }
}

/// WP-DELEGATION: concurrency cap for sub-agent fan-out. Sub-agents are only
/// ever spawned from the configured fleet list; this is the only remaining
pub const DEFAULT_DELEGATION_MAX_CONCURRENT: usize = 3;
/// Hard ceiling for `delegation.max_concurrent` (guards against typos).
pub const MAX_DELEGATION_MAX_CONCURRENT: usize = 16;
/// Default cap on watchdog-triggered restarts per child.
pub const DEFAULT_DELEGATION_MAX_RESTARTS: u32 = 2;
/// Default watchdog tick (seconds) for child supervision.
pub const DEFAULT_DELEGATION_WATCHDOG_SECS: u64 = 60;

/// `delegation` config section: concurrency cap + watchdog knobs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DelegationConfig {
    pub max_concurrent: usize,
    pub max_restarts: u32,
    pub watchdog_secs: u64,
}

impl Default for DelegationConfig {
    fn default() -> Self {
        Self {
            max_concurrent: DEFAULT_DELEGATION_MAX_CONCURRENT,
            max_restarts: DEFAULT_DELEGATION_MAX_RESTARTS,
            watchdog_secs: DEFAULT_DELEGATION_WATCHDOG_SECS,
        }
    }
}

impl DelegationConfig {
    pub fn effective_max_concurrent(&self) -> usize {
        self.max_concurrent.clamp(1, MAX_DELEGATION_MAX_CONCURRENT)
    }
}

fn sampling_from_value(v: &Value) -> bebok_llm::Sampling {
    let get_f = |k: &str| v.get(k).and_then(Value::as_f64).map(|f| f as f32);
    bebok_llm::Sampling {
        temperature: get_f("temperature"),
        top_p: get_f("top_p"),
        frequency_penalty: get_f("frequency_penalty"),
        presence_penalty: get_f("presence_penalty"),
        seed: v.get("seed").and_then(Value::as_i64),
        top_k: v.get("top_k").and_then(Value::as_u64).map(|k| k as u32),
    }
}

/// Fully resolved configuration for one instance.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedConfig {
    pub model: String,
    pub provider: String,
    pub max_tokens: u32,
    pub thinking: bebok_llm::Thinking,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    pub models: Value,
    #[serde(default)]
    pub sampling: Value,
    pub providers: Vec<ProviderSpec>,
    pub context_budget: usize,
    pub tool_output_cap: usize,
    pub yolo: bool,
    #[serde(default)]
    pub allowed_paths: Vec<String>,
    pub permission: Value,
    pub mcp: Value,
    pub skills: Value,
    pub terminal: Value,
    pub runtimes: Value,
    pub browser: Value,
    pub verify: Value,
    #[serde(default)]
    pub xdebug: Value,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub fleet: FleetConfig,
    /// WP-CHAT4 (F7-7): explicit per-tool safety categories,
    /// `{ "<tool name or glob>": "safe" | "caution" | "dangerous" | "uncategorized" }`.
    /// Merged per key (global, then project overrides). Informational only -
    /// parsed by `crate::tool_safety`, never consulted by the permission engine.
    pub tool_safety: Value,
    #[serde(default)]
    pub tool_config: Value,
    #[serde(default)]
    pub delegation: DelegationConfig,
    #[serde(default)]
    pub code_map: CodeMapConfig,
    #[serde(default)]
    pub code_graph: CodeGraphConfig,
    #[serde(default)]
    pub code_index: CodeIndexConfig,
    #[serde(default)]
    pub ast_search: AstSearchConfig,
    #[serde(default)]
    pub ssh: SshConfig,
    #[serde(default)]
    pub share: ShareConfig,
    #[serde(default)]
    pub local_models: LocalModelsConfig,
    #[serde(default)]
    pub computer_use: ComputerUseConfig,
}

impl Default for ResolvedConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.to_string(),
            provider: "opencode".to_string(),
            max_tokens: DEFAULT_MAX_TOKENS,
            thinking: bebok_llm::Thinking::Off,
            api_key: None,
            models: Value::Object(serde_json::Map::new()),
            sampling: Value::Object(serde_json::Map::new()),
            providers: Vec::new(),
            context_budget: DEFAULT_CONTEXT_BUDGET,
            tool_output_cap: DEFAULT_TOOL_OUTPUT_CAP,
            yolo: false,
            allowed_paths: Vec::new(),
            permission: Value::Object(serde_json::Map::new()),
            mcp: Value::Object(serde_json::Map::new()),
            skills: Value::Object(serde_json::Map::new()),
            terminal: Value::Object(serde_json::Map::new()),
            runtimes: Value::Object(serde_json::Map::new()),
            browser: Value::Object(serde_json::Map::new()),
            verify: Value::Object(serde_json::Map::new()),
            xdebug: Value::Object(serde_json::Map::new()),
            ui: UiConfig::default(),
            fleet: FleetConfig::default(),
            tool_safety: Value::Object(serde_json::Map::new()),
            tool_config: Value::Object(serde_json::Map::new()),
            delegation: DelegationConfig::default(),
            code_map: CodeMapConfig::default(),
            code_graph: CodeGraphConfig::default(),
            code_index: CodeIndexConfig::default(),
            ast_search: AstSearchConfig::default(),
            ssh: SshConfig::default(),
            share: ShareConfig::default(),
            local_models: LocalModelsConfig::default(),
            computer_use: ComputerUseConfig::default(),
        }
    }
}

impl ResolvedConfig {
    pub fn builder() -> ResolvedConfigBuilder {
        ResolvedConfigBuilder::new()
    }

    pub fn resolved_providers(&self) -> Vec<ProviderSpec> {
        let mut specs = bebok_llm::resolve_provider_specs(&self.providers);
        // Local models are served by an engine-managed `llama-server`, not an
        // API-key provider, yet they are addressed as `local/<id>` like any
        // other provider. Expose a synthetic `local` spec (with the dummy key
        // `llama-server` expects) so availability checks and
        // `provider_spec("local")` resolve; `provider.rs::build_provider_for`
        // routes to the running server's real port and errors when stopped.
        let manifest_models: Vec<String> = crate::local_model::manifests()
            .iter()
            .map(|m| m.id.to_string())
            .collect();
        if !manifest_models.is_empty()
            && !specs
                .iter()
                .any(|s| s.name == crate::local_model::LOCAL_PROVIDER)
        {
            specs.push(ProviderSpec {
                name: crate::local_model::LOCAL_PROVIDER.to_string(),
                kind: bebok_llm::ProviderKind::Openai,
                endpoint: Some("http://127.0.0.1:0/v1".to_string()),
                api_key: Some("local".to_string()),
                models: manifest_models,
                extra: Default::default(),
            });
        }
        specs
    }

    pub fn provider_spec(&self, name: &str) -> Option<ProviderSpec> {
        bebok_llm::find_provider_spec(&self.resolved_providers(), name).cloned()
    }

    pub fn model_for(&self, agent_type: &str) -> String {
        self.models
            .get(agent_type)
            .and_then(|m| m.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| self.model.clone())
    }

    pub fn is_model_available(&self, model: &str) -> bool {
        let model = model.trim();
        if model.is_empty() {
            return false;
        }
        let norm = |s: &str| -> String {
            let s = s.trim();
            let s = s.strip_prefix('~').unwrap_or(s);
            let s = if s.len() >= 6 && s[s.len() - 6..].eq_ignore_ascii_case(":batch") {
                &s[..s.len() - 6]
            } else {
                s
            };
            s.to_string()
        };
        let model_norm = norm(model);
        let Some((provider_name, rest)) = model_norm.split_once('/') else {
            return false;
        };
        let provider_name = provider_name.trim().to_ascii_lowercase();
        let rest = rest.trim();
        if provider_name.is_empty() || rest.is_empty() {
            return false;
        }
        let Some(spec) = self.provider_spec(&provider_name) else {
            return false;
        };
        spec.models.iter().any(|m| {
            let m_norm = norm(m);
            m_norm.eq_ignore_ascii_case(rest) || m_norm.eq_ignore_ascii_case(&model_norm)
        })
    }

    pub fn sampling_for(&self, agent_type: &str) -> bebok_llm::Sampling {
        let mut out = super::super::agent::sampling_defaults::default_sampling(agent_type);
        out = out.merge(sampling_from_value(&self.sampling));
        if let Some(per_agent) = self.sampling.get(agent_type) {
            out = out.merge(sampling_from_value(per_agent));
        }
        out
    }

    pub fn is_fleet_enabled(&self) -> bool {
        self.fleet.enabled
    }

    pub fn fleet_members(&self) -> &[FleetMember] {
        &self.fleet.members
    }

    pub fn is_model_available_or_in_fleet(&self, model: &str) -> bool {
        self.is_model_available(model) || self.is_model_in_fleet(model)
    }

    pub fn is_model_in_fleet(&self, model: &str) -> bool {
        let norm = Self::normalize_model_id(model);
        if norm.is_empty() {
            return false;
        }
        self.fleet.members.iter().any(|m| {
            let n = Self::normalize_model_id(&m.model);
            !n.is_empty() && n.eq_ignore_ascii_case(&norm)
        })
    }

    fn normalize_model_id(model: &str) -> String {
        let s = model.trim();
        let s = s.strip_prefix('~').unwrap_or(s);
        let s = if s.len() >= 6 && s[s.len() - 6..].eq_ignore_ascii_case(":batch") {
            &s[..s.len() - 6]
        } else {
            s
        };
        s.trim().to_string()
    }

    pub fn frontend_verify(&self) -> super::verify::FrontendVerify {
        super::verify::FrontendVerify::from_config(&self.verify)
    }

    pub fn build_test_mode(&self) -> BuildTestMode {
        BuildTestMode::from_config(&self.verify)
    }
}

/// Fluent builder for [`ResolvedConfig`] (layer order still
/// defaults -> global -> project in the loader; the builder only assembles
#[derive(Debug, Clone)]
pub struct ResolvedConfigBuilder {
    inner: ResolvedConfig,
}

impl Default for ResolvedConfigBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ResolvedConfigBuilder {
    pub fn new() -> Self {
        Self {
            inner: ResolvedConfig::default(),
        }
    }

    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.inner.model = model.into();
        self
    }

    pub fn provider(mut self, provider: impl Into<String>) -> Self {
        self.inner.provider = provider.into();
        self
    }

    pub fn max_tokens(mut self, max_tokens: u32) -> Self {
        self.inner.max_tokens = max_tokens;
        self
    }

    pub fn thinking(mut self, thinking: bebok_llm::Thinking) -> Self {
        self.inner.thinking = thinking;
        self
    }

    pub fn api_key(mut self, api_key: Option<String>) -> Self {
        self.inner.api_key = api_key;
        self
    }

    pub fn models(mut self, models: Value) -> Self {
        self.inner.models = models;
        self
    }

    pub fn providers(mut self, providers: Vec<ProviderSpec>) -> Self {
        self.inner.providers = providers;
        self
    }

    pub fn context_budget(mut self, budget: usize) -> Self {
        self.inner.context_budget = budget;
        self
    }

    pub fn tool_output_cap(mut self, cap: usize) -> Self {
        self.inner.tool_output_cap = cap;
        self
    }

    pub fn yolo(mut self, yolo: bool) -> Self {
        self.inner.yolo = yolo;
        self
    }

    pub fn allowed_paths(mut self, paths: Vec<String>) -> Self {
        self.inner.allowed_paths = paths;
        self
    }

    pub fn fleet(mut self, fleet: FleetConfig) -> Self {
        self.inner.fleet = fleet;
        self
    }

    pub fn permission(mut self, v: Value) -> Self {
        self.inner.permission = v;
        self
    }

    pub fn mcp(mut self, v: Value) -> Self {
        self.inner.mcp = v;
        self
    }

    pub fn skills(mut self, v: Value) -> Self {
        self.inner.skills = v;
        self
    }

    pub fn terminal(mut self, v: Value) -> Self {
        self.inner.terminal = v;
        self
    }

    pub fn runtimes(mut self, v: Value) -> Self {
        self.inner.runtimes = v;
        self
    }

    pub fn tool_safety(mut self, v: Value) -> Self {
        self.inner.tool_safety = v;
        self
    }

    pub fn tool_config(mut self, v: Value) -> Self {
        self.inner.tool_config = v;
        self
    }

    pub fn verify(mut self, v: Value) -> Self {
        self.inner.verify = v;
        self
    }

    pub fn delegation(mut self, d: DelegationConfig) -> Self {
        self.inner.delegation = d;
        self
    }

    pub fn code_map(mut self, code_map: CodeMapConfig) -> Self {
        self.inner.code_map = code_map;
        self
    }

    pub fn code_graph(mut self, code_graph: CodeGraphConfig) -> Self {
        self.inner.code_graph = code_graph;
        self
    }

    pub fn code_index(mut self, code_index: CodeIndexConfig) -> Self {
        self.inner.code_index = code_index;
        self
    }

    pub fn ast_search(mut self, ast_search: AstSearchConfig) -> Self {
        self.inner.ast_search = ast_search;
        self
    }

    pub fn ssh(mut self, ssh: SshConfig) -> Self {
        self.inner.ssh = ssh;
        self
    }

    pub fn share(mut self, share: ShareConfig) -> Self {
        self.inner.share = share;
        self
    }

    pub fn ui(mut self, ui: UiConfig) -> Self {
        self.inner.ui = ui;
        self
    }

    pub fn custom_css(mut self, css: impl Into<String>) -> Self {
        self.inner.ui.custom_css = UiConfig::sanitize_css(&css.into());
        self
    }

    pub fn custom_css_files(mut self, files: Vec<String>) -> Self {
        self.inner.ui.custom_css_files = UiConfig::sanitize_files(&files);
        self
    }

    pub fn build(self) -> ResolvedConfig {
        self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_truncates_css() {
        let long = "x".repeat(MAX_CUSTOM_CSS_LEN + 10);
        let out = UiConfig::sanitize_css(&long);
        assert_eq!(out.len(), MAX_CUSTOM_CSS_LEN);
    }

    #[test]
    fn build_test_mode_parses_every_value_case_insensitively() {
        assert_eq!(BuildTestMode::parse("auto"), Some(BuildTestMode::Auto));
        assert_eq!(BuildTestMode::parse("Auto"), Some(BuildTestMode::Auto));
        assert_eq!(BuildTestMode::parse(" AUTO "), Some(BuildTestMode::Auto));
        assert_eq!(BuildTestMode::parse("ask"), Some(BuildTestMode::Ask));
        assert_eq!(BuildTestMode::parse("ASK"), Some(BuildTestMode::Ask));
        assert_eq!(BuildTestMode::parse("off"), Some(BuildTestMode::Off));
        assert_eq!(BuildTestMode::parse(" Off "), Some(BuildTestMode::Off));
        assert_eq!(BuildTestMode::parse("none"), Some(BuildTestMode::Off));
        assert_eq!(BuildTestMode::parse("never"), Some(BuildTestMode::Off));
    }

    #[test]
    fn local_fleet_member_resolves_to_synthetic_provider() {
        let fleet = FleetConfig {
            enabled: true,
            members: vec![FleetMember {
                name: "eyes".into(),
                agent: "ask".into(),
                model: "local/minicpm-v-4.7-1b".into(),
            }],
        };
        let cfg = ResolvedConfig::builder().fleet(fleet).build();
        let model = "local/minicpm-v-4.7-1b";
        assert!(cfg.is_model_in_fleet(model));
        assert!(cfg.is_model_available(model));
        assert!(cfg.is_model_available_or_in_fleet(model));
        let spec = cfg
            .provider_spec("local")
            .expect("synthetic local provider spec");
        assert!(
            spec.is_configured(),
            "dummy key must make the local provider configured"
        );
        assert!(
            spec.models.iter().any(|m| m == "minicpm-v-4.7-1b"),
            "local spec must list manifest models: {:?}",
            spec.models
        );
    }

    #[test]
    fn build_test_mode_follows_the_resolved_config() {
        let cfg = |mode: &str| {
            ResolvedConfig::builder()
                .verify(serde_json::json!({ "buildTest": mode }))
                .build()
        };
        assert_eq!(cfg("ask").build_test_mode(), BuildTestMode::Ask);
        assert_eq!(cfg("off").build_test_mode(), BuildTestMode::Off);
        assert_eq!(
            ResolvedConfig::default().build_test_mode(),
            BuildTestMode::Auto
        );
        assert_eq!(
            ResolvedConfig::builder()
                .verify(serde_json::json!({ "frontend": "ask" }))
                .build()
                .build_test_mode(),
            BuildTestMode::Auto
        );
    }
}
