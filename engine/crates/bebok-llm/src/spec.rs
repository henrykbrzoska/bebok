use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::provider::LlmError;

pub(crate) fn model_name(model: &str) -> &str {
    match model.split_once('/') {
        Some((_, rest)) => rest,
        None => model,
    }
}

/// How a provider speaks to its models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum ProviderKind {
    #[default]
    Openai,
    Anthropic,
    Cli,
}

/// One named provider. `api_key` is intentionally plain (empty = not given /
/// fall back to the provider-specific environment variable); the engine never
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub name: String,
    #[serde(default)]
    pub kind: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

impl ProviderSpec {
    pub fn chat_url(&self) -> String {
        let base = self
            .endpoint
            .clone()
            .unwrap_or_else(|| default_endpoint(&self.name, self.kind).to_string());
        let base = base.trim_end_matches('/');
        match self.kind {
            ProviderKind::Openai => format!("{base}/chat/completions"),
            ProviderKind::Anthropic => format!("{base}/messages"),
            ProviderKind::Cli => base.to_string(),
        }
    }

    pub fn models_url(&self) -> String {
        let base = self
            .endpoint
            .clone()
            .unwrap_or_else(|| default_endpoint(&self.name, self.kind).to_string());
        base.trim_end_matches('/').to_string()
    }

    pub fn env_var(&self) -> String {
        format!(
            "{}_API_KEY",
            self.name.to_ascii_uppercase().replace('-', "_")
        )
    }

    pub fn has_key(&self) -> bool {
        resolve_api_key(self).is_some()
    }

    pub fn auth(&self) -> ProviderAuth {
        provider_auth(&self.name, self.kind)
    }

    pub fn needs_api_key(&self) -> bool {
        self.auth().needs_api_key()
    }

    pub fn is_configured(&self) -> bool {
        !self.needs_api_key() || self.has_key()
    }

    pub fn base_url(&self) -> String {
        self.endpoint
            .as_deref()
            .unwrap_or_else(|| default_endpoint(&self.name, self.kind))
            .trim_end_matches('/')
            .to_string()
    }
}

/// Check whether a model name targets the batch API (suffix `:batch`).
pub fn is_batch_model(model: &str) -> bool {
    model_name(model).to_ascii_lowercase().ends_with(":batch")
}

fn default_endpoint(name: &str, kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Anthropic => "https://api.anthropic.com/v1",
        ProviderKind::Openai => match name {
            "xai" => "https://api.x.ai/v1",
            "deepseek" => "https://api.deepseek.com/v1",
            "openrouter" => "https://openrouter.ai/api/v1",
            "opencode" => "https://opencode.ai/inference/v1",
            "ollama" => "http://localhost:11434/v1",
            "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
            "mistralai" => "https://api.mistral.ai/v1",
            "groq" => "https://api.groq.com/openai/v1",
            "qwen" => "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            "openai" => "https://api.openai.com/v1",
            "copilot" => "https://api.githubcopilot.com",
            _ => "https://api.openai.com/v1",
        },
        ProviderKind::Cli => "",
    }
}

/// Providers present on a fresh install. Every other built-in is only a
/// template in the catalog: it becomes active once the user adds it (a
pub const DEFAULT_PROVIDERS: &[&str] = &["openrouter", "opencode"];

/// The providers active without any config: the [`DEFAULT_PROVIDERS`] subset
/// of [`builtin_provider_specs`].
pub fn default_provider_specs() -> Vec<ProviderSpec> {
    builtin_provider_specs()
        .into_iter()
        .filter(|s| DEFAULT_PROVIDERS.contains(&s.name.as_str()))
        .collect()
}

/// Built-in provider templates (the catalog the GUI offers when adding a
/// provider). Only [`DEFAULT_PROVIDERS`] are active without config; the rest
pub fn builtin_provider_specs() -> Vec<ProviderSpec> {
    vec![
        ProviderSpec {
            name: "openai".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.openai.com/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "anthropic".into(),
            kind: ProviderKind::Anthropic,
            endpoint: Some("https://api.anthropic.com/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "xai".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.x.ai/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "deepseek".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.deepseek.com/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "google".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://generativelanguage.googleapis.com/v1beta/openai".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "mistralai".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.mistral.ai/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "groq".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.groq.com/openai/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "qwen".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "openrouter".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://openrouter.ai/api/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "opencode".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://opencode.ai/inference/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "ollama".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("http://localhost:11434/v1".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
        ProviderSpec {
            name: "copilot".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.githubcopilot.com".into()),
            api_key: None,
            models: Vec::new(),
            extra: Map::new(),
        },
    ]
}

/// How a provider authenticates. Separate from [`ProviderKind`] (the wire
/// protocol), because two providers speaking the same protocol can differ here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProviderAuth {
    #[default]
    Bearer,
    #[serde(rename = "x-api-key")]
    XApiKey,
    None,
    #[serde(rename = "github-oauth")]
    GithubOAuth,
}

impl ProviderAuth {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderAuth::Bearer => "bearer",
            ProviderAuth::XApiKey => "x-api-key",
            ProviderAuth::None => "none",
            ProviderAuth::GithubOAuth => "github-oauth",
        }
    }

    pub fn needs_api_key(&self) -> bool {
        !matches!(self, ProviderAuth::None)
    }
}

/// Input type for a [`ProviderExtraField`] (a hint for the settings form).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderFieldType {
    Text,
    Password,
    Url,
    Number,
    Bool,
}

/// One provider-specific configuration field, declared by the engine and
/// rendered by the GUI. Values land in [`ProviderSpec::extra`] under `key`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderExtraField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: ProviderFieldType,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

impl ProviderExtraField {
    fn of_type(key: &str, label: &str, placeholder: &str, field_type: ProviderFieldType) -> Self {
        Self {
            key: key.to_string(),
            label: label.to_string(),
            field_type,
            required: false,
            placeholder: (!placeholder.is_empty()).then(|| placeholder.to_string()),
        }
    }

    fn text(key: &str, label: &str, placeholder: &str) -> Self {
        Self::of_type(key, label, placeholder, ProviderFieldType::Text)
    }

    fn password(key: &str, label: &str, placeholder: &str) -> Self {
        Self::of_type(key, label, placeholder, ProviderFieldType::Password)
    }

    fn url(key: &str, label: &str, placeholder: &str) -> Self {
        Self::of_type(key, label, placeholder, ProviderFieldType::Url)
    }

    #[allow(dead_code)]
    fn required(mut self) -> Self {
        self.required = true;
        self
    }
}

/// The machine-readable descriptor of a provider, for building a settings UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUiSpec {
    pub id: String,
    pub label: String,
    pub kind: ProviderKind,
    pub auth: ProviderAuth,
    pub env_var: String,
    pub base_url_default: String,
    pub extra_fields: Vec<ProviderExtraField>,
    pub is_default: bool,
}

fn builtin_extra_fields(name: &str) -> Vec<ProviderExtraField> {
    match name {
        "openai" => vec![
            ProviderExtraField::text("organization", "Organization ID", "org-..."),
            ProviderExtraField::text("project", "Project ID", "proj_..."),
        ],
        "openrouter" => vec![
            ProviderExtraField::text("http_referer", "HTTP-Referer", "https://your.app"),
            ProviderExtraField::text("x_title", "X-Title", "Bebok"),
        ],
        "opencode" => vec![
            ProviderExtraField::text("user_agent", "User-Agent", "opencode/1.18.31"),
            ProviderExtraField::text("x_opencode_client", "X-Opencode-Client", "cli"),
            ProviderExtraField::text("http_referer", "HTTP-Referer", "https://opencode.ai/"),
            ProviderExtraField::text("x_title", "X-Title", "opencode"),
            ProviderExtraField::text("x_source", "X-Source", "opencode"),
            ProviderExtraField::text(
                "x_opencode_session_id",
                "X-Opencode-Session-Id",
                "ses_… (auto-generated per turn)",
            ),
            ProviderExtraField::text("x_opencode_project", "X-Opencode-Project", "bebok"),
        ],
        "copilot" => vec![
            ProviderExtraField::text(
                "oauth_client_id",
                "OAuth client ID",
                "optional: default device flow client (VS Code), or your GitHub OAuth App client ID",
            ),
            ProviderExtraField::password(
                "oauth_client_secret",
                "OAuth client secret",
                "optional: only for the web flow (GitHub OAuth App secret)",
            ),
            ProviderExtraField::url(
                "oauth_redirect_uri",
                "Redirect URI",
                "http://127.0.0.1:8787/providers/copilot/callback",
            ),
            ProviderExtraField::text("editor_version", "Editor-Version", "vscode/1.99.3"),
            ProviderExtraField::text("integration_id", "Copilot-Integration-Id", "vscode-chat"),
        ],
        _ => Vec::new(),
    }
}

fn provider_label(name: &str) -> String {
    match name {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "xai" => "xAI",
        "deepseek" => "DeepSeek",
        "google" => "Google Gemini",
        "mistralai" => "Mistral AI",
        "groq" => "Groq",
        "qwen" => "Qwen (DashScope)",
        "openrouter" => "OpenRouter",
        "opencode" => "OpenCode Zen",
        "ollama" => "Ollama",
        "copilot" => "GitHub Copilot",
        other => return other.to_string(),
    }
    .to_string()
}

fn provider_auth(name: &str, kind: ProviderKind) -> ProviderAuth {
    match name {
        "ollama" => ProviderAuth::None,
        "copilot" => ProviderAuth::GithubOAuth,
        _ => match kind {
            ProviderKind::Anthropic => ProviderAuth::XApiKey,
            ProviderKind::Openai => ProviderAuth::Bearer,
            ProviderKind::Cli => ProviderAuth::None,
        },
    }
}

/// Describe one provider spec for the settings UI.
pub fn provider_ui_spec(spec: &ProviderSpec) -> ProviderUiSpec {
    ProviderUiSpec {
        id: spec.name.clone(),
        label: provider_label(&spec.name),
        kind: spec.kind,
        auth: provider_auth(&spec.name, spec.kind),
        env_var: spec.env_var(),
        base_url_default: default_endpoint(&spec.name, spec.kind).to_string(),
        extra_fields: builtin_extra_fields(&spec.name),
        is_default: DEFAULT_PROVIDERS.contains(&spec.name.as_str()),
    }
}

/// The provider catalog: one [`ProviderUiSpec`] per built-in provider, in the
/// order of [`builtin_provider_specs`]. Served by `GET /providers/catalog`.
pub fn provider_catalog() -> Vec<ProviderUiSpec> {
    builtin_provider_specs()
        .iter()
        .map(provider_ui_spec)
        .collect()
}

/// Resolve the effective provider specs: start from the
/// [`DEFAULT_PROVIDERS`]; a config entry overrides the default of the same
pub fn resolve_provider_specs(config_specs: &[ProviderSpec]) -> Vec<ProviderSpec> {
    let templates = builtin_provider_specs();
    let mut out = default_provider_specs();
    for spec in config_specs {
        if !out.iter().any(|b| b.name == spec.name)
            && let Some(template) = templates.iter().find(|t| t.name == spec.name)
        {
            out.push(template.clone());
        }
        match out.iter_mut().find(|b| b.name == spec.name) {
            Some(builtin) => {
                builtin.kind = spec.kind;
                if let Some(endpoint) = spec.endpoint.as_deref()
                    && !is_retired_opencode_endpoint(&builtin.name, endpoint)
                {
                    builtin.endpoint = spec.endpoint.clone();
                }
                if spec.api_key.is_some() {
                    builtin.api_key = spec.api_key.clone();
                }
                if !spec.models.is_empty() {
                    builtin.models = spec.models.clone();
                }
                for (k, v) in &spec.extra {
                    builtin.extra.insert(k.clone(), v.clone());
                }
            }
            None => out.push(spec.clone()),
        }
    }
    out
}

fn is_retired_opencode_endpoint(name: &str, endpoint: &str) -> bool {
    name == "opencode" && endpoint.trim_end_matches('/') == "https://opencode.ai/zen/v1"
}

/// Look up one provider spec by name (falling back to built-ins).
pub fn find_provider_spec<'a>(specs: &'a [ProviderSpec], name: &str) -> Option<&'a ProviderSpec> {
    specs.iter().find(|s| s.name == name)
}

/// Resolve the API key for a spec: explicit key -> provider env var -> `None`.
pub fn resolve_api_key(spec: &ProviderSpec) -> Option<String> {
    if let Some(key) = spec.api_key.as_ref().filter(|s| !s.trim().is_empty()) {
        return Some(key.clone());
    }
    std::env::var(spec.env_var())
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// List available model ids for a provider by calling its `GET /models` (or
/// Ollama's `/v1/models`) endpoint. This is the engine-side implementation of
pub async fn list_models(spec: &ProviderSpec) -> Result<Vec<String>, LlmError> {
    if spec.kind == ProviderKind::Cli {
        return Ok(spec.models.clone());
    }
    if spec.name == "copilot" {
        return crate::providers::copilot::list_models(spec).await;
    }
    if spec.name == "openrouter" {
        verify_openrouter_key(spec).await?;
    }
    let client = reqwest::Client::new();
    let url = format!("{}/models", spec.models_url());
    let mut req = client.get(&url);

    match spec.auth() {
        ProviderAuth::GithubOAuth | ProviderAuth::None => {}
        ProviderAuth::Bearer => {
            if let Some(key) = resolve_api_key(spec) {
                req = req.header("authorization", format!("Bearer {key}"));
            }
        }
        ProviderAuth::XApiKey => {
            if let Some(key) = resolve_api_key(spec) {
                req = req
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01");
            }
        }
    }

    let resp = req.send().await.map_err(LlmError::Request)?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let retry_after = crate::provider::retry_after_from_headers(resp.headers());
        let body = resp.text().await.unwrap_or_default();
        return Err(LlmError::Http {
            status,
            body,
            retry_after,
        });
    }

    let value: serde_json::Value = resp.json().await.map_err(LlmError::Request)?;
    parse_models(&value)
}

/// OpenRouter's `/models` is public and returns 200 even for a bogus key, so
/// "Test connection" would accept any key. `GET /key` is authenticated and
/// fails with 401 for a missing or invalid credential. A 404 means the custom
/// endpoint does not expose `/key`; skip the check there.
async fn verify_openrouter_key(spec: &ProviderSpec) -> Result<(), LlmError> {
    let mut req = reqwest::Client::new().get(format!("{}/key", spec.models_url()));
    if let Some(key) = resolve_api_key(spec) {
        req = req.header("authorization", format!("Bearer {key}"));
    }
    let resp = req.send().await.map_err(LlmError::Request)?;
    let status = resp.status();
    if status.is_success() || status.as_u16() == 404 {
        return Ok(());
    }
    let retry_after = crate::provider::retry_after_from_headers(resp.headers());
    let body = resp.text().await.unwrap_or_default();
    Err(LlmError::Http {
        status: status.as_u16(),
        body,
        retry_after,
    })
}

/// Parse a models-list response across provider shapes:
pub fn parse_models(value: &serde_json::Value) -> Result<Vec<String>, LlmError> {
    if value.get("success").and_then(|s| s.as_bool()) == Some(false) {
        let msg = value
            .get("msg")
            .or_else(|| value.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("unknown error")
            .to_string();
        return Err(LlmError::Provider(msg));
    }
    if let Some(err) = value.get("error")
        && !err.is_null()
    {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .or_else(|| err.as_str())
            .unwrap_or("unknown error")
            .to_string();
        return Err(LlmError::Provider(msg));
    }

    if let Some(data) = value.get("data").and_then(|d| d.as_array()) {
        let ids: Vec<String> = data
            .iter()
            .filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(str::to_string))
            .filter(|s| !s.is_empty())
            .collect();
        if !ids.is_empty() {
            return Ok(ids);
        }
    }

    if let Some(models) = value.get("models").and_then(|d| d.as_array()) {
        let ids: Vec<String> = models
            .iter()
            .filter_map(|m| {
                m.get("id")
                    .or_else(|| m.get("name"))
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
            })
            .filter(|s| !s.is_empty())
            .collect();
        return Ok(ids);
    }

    Ok(Vec::new())
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn builtin_model_lists_come_only_from_the_connection_test() {
        for spec in builtin_provider_specs() {
            assert!(
                spec.models.is_empty(),
                "{} ships no models; GET /models fills them",
                spec.name
            );
        }
        let catalog = crate::ModelCatalog::global();
        let caps = catalog.get("openai/gpt-4.1");
        assert!(caps.supports_tools);
        assert!(catalog.pricing("openai/gpt-4.1").is_some());
        assert!(!catalog.provider_models("openai").is_empty());
    }

    #[test]
    fn catalog_covers_every_builtin_provider() {
        let specs = builtin_provider_specs();
        let catalog = provider_catalog();
        assert_eq!(catalog.len(), specs.len());
        assert_eq!(catalog.len(), 12, "12 built-in providers today");
        let ids: Vec<&str> = catalog.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "openai",
                "anthropic",
                "xai",
                "deepseek",
                "google",
                "mistralai",
                "groq",
                "qwen",
                "openrouter",
                "opencode",
                "ollama",
                "copilot",
            ]
        );
    }

    #[test]
    fn fresh_install_resolves_only_the_default_providers() {
        let names: Vec<String> = resolve_provider_specs(&[])
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["openrouter", "opencode"]);
        let defaults: Vec<String> = provider_catalog()
            .into_iter()
            .filter(|p| p.is_default)
            .map(|p| p.id)
            .collect();
        assert_eq!(defaults, vec!["openrouter", "opencode"]);
    }

    #[test]
    fn added_builtin_is_filled_from_its_template() {
        let added = ProviderSpec {
            name: "anthropic".into(),
            kind: ProviderKind::Anthropic,
            api_key: Some("k".into()),
            ..Default::default()
        };
        let resolved = resolve_provider_specs(&[added]);
        let names: Vec<&str> = resolved.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["openrouter", "opencode", "anthropic"]);
        let anthropic = find_provider_spec(&resolved, "anthropic").unwrap();
        assert_eq!(
            anthropic.endpoint.as_deref(),
            Some("https://api.anthropic.com/v1")
        );
        assert_eq!(anthropic.api_key.as_deref(), Some("k"));
    }

    #[test]
    fn env_var_and_base_url_match_the_runtime_spec() {
        let specs = builtin_provider_specs();
        for entry in provider_catalog() {
            let spec = find_provider_spec(&specs, &entry.id).expect("built-in spec");
            assert_eq!(entry.env_var, spec.env_var());
            assert_eq!(entry.kind, spec.kind);
            assert_eq!(entry.base_url_default, spec.models_url());
        }
    }

    #[test]
    fn copilot_uses_github_oauth_with_web_flow_fields() {
        let catalog = provider_catalog();
        let copilot = catalog.iter().find(|p| p.id == "copilot").unwrap();
        assert_eq!(copilot.auth, ProviderAuth::GithubOAuth);
        assert_eq!(copilot.auth.as_str(), "github-oauth");
        assert_eq!(
            serde_json::to_string(&ProviderAuth::GithubOAuth).unwrap(),
            "\"github-oauth\""
        );
        assert!(ProviderAuth::GithubOAuth.needs_api_key());
        let fields: Vec<(&str, ProviderFieldType, bool)> = copilot
            .extra_fields
            .iter()
            .map(|f| (f.key.as_str(), f.field_type, f.required))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("oauth_client_id", ProviderFieldType::Text, false),
                ("oauth_client_secret", ProviderFieldType::Password, false),
                ("oauth_redirect_uri", ProviderFieldType::Url, false),
                ("editor_version", ProviderFieldType::Text, false),
                ("integration_id", ProviderFieldType::Text, false),
            ]
        );
        assert_eq!(
            copilot.extra_fields[0].placeholder.as_deref(),
            Some(
                "optional: default device flow client (VS Code), or your GitHub OAuth App client ID"
            )
        );
    }

    #[test]
    fn extra_fields_are_declared_where_the_provider_has_them() {
        let catalog = provider_catalog();
        let openai = catalog.iter().find(|p| p.id == "openai").unwrap();
        let keys: Vec<&str> = openai.extra_fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, vec!["organization", "project"]);
        assert!(openai.extra_fields.iter().all(|f| !f.required));

        let openrouter = catalog.iter().find(|p| p.id == "openrouter").unwrap();
        let keys: Vec<&str> = openrouter
            .extra_fields
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(keys, vec!["http_referer", "x_title"]);

        let anthropic = catalog.iter().find(|p| p.id == "anthropic").unwrap();
        assert!(anthropic.extra_fields.is_empty());
    }

    #[test]
    fn custom_provider_is_described_from_its_spec() {
        let spec = ProviderSpec {
            name: "my-llm".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("http://10.0.0.5:8000/v1".into()),
            api_key: None,
            models: vec!["local-7b".into()],
            extra: Map::new(),
        };
        let ui = provider_ui_spec(&spec);
        assert_eq!(ui.id, "my-llm");
        assert_eq!(ui.label, "my-llm");
        assert_eq!(ui.auth, ProviderAuth::Bearer);
        assert_eq!(ui.env_var, "MY_LLM_API_KEY");
        assert!(ui.extra_fields.is_empty());
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    #[test]
    fn keyless_provider_is_configured_without_a_key() {
        let specs = builtin_provider_specs();
        let ollama = find_provider_spec(&specs, "ollama").unwrap();
        assert_eq!(ollama.auth(), ProviderAuth::None);
        assert!(!ollama.needs_api_key());
        assert!(ollama.is_configured(), "keyless provider is ready as-is");

        let openai = find_provider_spec(&specs, "openai").unwrap();
        assert!(openai.needs_api_key());
        assert_eq!(openai.is_configured(), openai.has_key());
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    fn spec_with_extra() -> ProviderSpec {
        let mut extra = Map::new();
        extra.insert("organization".into(), Value::String("org-abc".into()));
        extra.insert("project".into(), Value::String("proj_1".into()));
        extra.insert("api-version".into(), Value::String("2024-10-21".into()));
        ProviderSpec {
            name: "openai".into(),
            kind: ProviderKind::Openai,
            endpoint: Some("https://api.openai.com/v1".into()),
            api_key: Some("sk-test".into()),
            models: vec!["gpt-4.1".into()],
            extra,
        }
    }

    #[test]
    fn resolve_adopts_config_models_onto_empty_builtins() {
        let override_spec = ProviderSpec {
            name: "openai".into(),
            kind: ProviderKind::Openai,
            models: vec!["gpt-4.1".into()],
            ..Default::default()
        };
        let resolved = resolve_provider_specs(&[override_spec]);
        let openai = find_provider_spec(&resolved, "openai").unwrap();
        assert_eq!(openai.models, vec!["gpt-4.1".to_string()]);
        let untouched = find_provider_spec(&resolved, "openrouter").unwrap();
        assert!(untouched.models.is_empty());
        assert!(find_provider_spec(&resolved, "groq").is_none(), "not added");
    }

    #[test]
    fn resolve_merges_extra_into_the_builtin() {
        let mut extra = Map::new();
        extra.insert("organization".into(), Value::String("org-1".into()));
        let override_spec = ProviderSpec {
            name: "openai".into(),
            kind: ProviderKind::Openai,
            extra,
            ..Default::default()
        };
        let resolved = resolve_provider_specs(&[override_spec]);
        let openai = find_provider_spec(&resolved, "openai").unwrap();
        assert_eq!(openai.extra["organization"], Value::String("org-1".into()));
        assert_eq!(
            openai.endpoint.as_deref(),
            Some("https://api.openai.com/v1")
        );

        let mut extra = Map::new();
        extra.insert("project".into(), Value::String("proj-2".into()));
        let second = ProviderSpec {
            name: "openai".into(),
            kind: ProviderKind::Openai,
            extra,
            ..Default::default()
        };
        let resolved = resolve_provider_specs(&[
            ProviderSpec {
                name: "openai".into(),
                kind: ProviderKind::Openai,
                extra: openai.extra.clone(),
                ..Default::default()
            },
            second,
        ]);
        let openai = find_provider_spec(&resolved, "openai").unwrap();
        assert_eq!(openai.extra["organization"], Value::String("org-1".into()));
        assert_eq!(openai.extra["project"], Value::String("proj-2".into()));
    }

    #[tokio::test]
    async fn openrouter_bogus_key_fails_the_connection_test() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Read until the end of the headers: the request may arrive in pieces.
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0, "client closed before sending full headers");
                buf.extend_from_slice(&chunk[..n]);
            }
            let req = String::from_utf8_lossy(&buf);
            assert!(
                req.contains("/key"),
                "must probe the authenticated /key: {req}"
            );
            assert!(
                req.contains("Bearer bad-key"),
                "must send the configured key: {req}"
            );
            socket
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let spec = ProviderSpec {
            name: "openrouter".into(),
            kind: ProviderKind::Openai,
            endpoint: Some(format!("http://{addr}")),
            api_key: Some("bad-key".into()),
            ..Default::default()
        };
        let err = list_models(&spec).await.unwrap_err();
        assert!(matches!(err, LlmError::Http { status: 401, .. }), "{err:?}");
        server.await.unwrap();
    }

    #[test]
    fn declared_extra_fields_match_the_extra_map_keys() {
        let ui = provider_catalog()
            .into_iter()
            .find(|p| p.id == "openai")
            .unwrap();
        let spec = spec_with_extra();
        for field in &ui.extra_fields {
            assert!(
                spec.extra.contains_key(&field.key),
                "declared field {} has no home in extra",
                field.key
            );
        }
    }
}
