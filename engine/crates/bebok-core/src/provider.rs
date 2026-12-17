use std::path::{Path, PathBuf};
use std::sync::Arc;

use bebok_cli_agents::{CliResume, CliSessionSink};
use bebok_llm::{Provider, ProviderKind};
use sha2::{Digest, Sha256};

use crate::config::{ResolvedConfig, provider_from_model};
use crate::error::CoreError;
use crate::session::{CliSessionMeta, Message, Part};

/// A CLI conversation the next turn may continue (see [`cli_resume_hint`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeHint {
    pub key: String,
    pub from_msg: usize,
    pub profile_hash: String,
}

/// Everything a provider may need beyond the config: where to run, the
/// per-turn environment and, for CLI providers, the conversation to continue.
#[derive(Debug, Clone, Default)]
pub struct ProviderCtx {
    pub project_root: Option<PathBuf>,
    pub hook_env: Vec<(String, String)>,
    pub resume: Option<ResumeHint>,
    pub session_sink: Option<CliSessionSink>,
    pub input_slot: Option<bebok_cli_agents::CliInputSlot>,
    pub cli_allow_write: Option<bool>,
    pub cli_pool_session: Option<String>,
}

impl ProviderCtx {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn root(root: impl Into<PathBuf>) -> Self {
        Self {
            project_root: Some(root.into()),
            ..Self::default()
        }
    }

    pub fn with_hook_env(mut self, env: Vec<(String, String)>) -> Self {
        self.hook_env = env;
        self
    }

    pub fn with_resume(mut self, hint: Option<ResumeHint>) -> Self {
        self.resume = hint;
        self
    }

    pub fn with_session_sink(mut self, sink: CliSessionSink) -> Self {
        self.session_sink = Some(sink);
        self
    }

    pub fn with_input_slot(mut self, slot: bebok_cli_agents::CliInputSlot) -> Self {
        self.input_slot = Some(slot);
        self
    }

    pub fn with_cli_allow_write(mut self, allow: Option<bool>) -> Self {
        self.cli_allow_write = allow;
        self
    }

    pub fn with_cli_pool_session(mut self, session: impl Into<String>) -> Self {
        self.cli_pool_session = Some(session.into());
        self
    }

    pub fn project_root(&self) -> Option<&Path> {
        self.project_root.as_deref()
    }
}

/// Build the provider for a model (see module docs for selection rules).
pub fn build_provider(
    config: &ResolvedConfig,
    model: &str,
) -> Result<Arc<dyn Provider>, CoreError> {
    build_provider_for(config, model, &ProviderCtx::none())
}

/// Build the provider for a model, telling CLI providers where to run.
pub fn build_provider_for(
    config: &ResolvedConfig,
    model: &str,
    ctx: &ProviderCtx,
) -> Result<Arc<dyn Provider>, CoreError> {
    let name = provider_from_model(model);
    if name == crate::local_model::LOCAL_PROVIDER {
        if let Some(port) = crate::local_model::running_port_for_model(model) {
            return bebok_llm::build_provider(&local_provider_spec(port), None)
                .map_err(CoreError::ProviderConfig);
        }
        return Err(CoreError::ProviderConfig(format!(
            "local model '{model}' is not running - start it in Settings -> Local models"
        )));
    }
    let spec = config
        .provider_spec(&name)
        .ok_or_else(|| CoreError::ProviderConfig(format!("unknown provider '{name}'")))?;

    if spec.kind == ProviderKind::Cli {
        let root = ctx.project_root().ok_or_else(|| {
            CoreError::ProviderConfig(format!(
                "provider '{name}' is a CLI provider but no project root was supplied"
            ))
        })?;
        let resume = ctx.resume.as_ref().map(|hint| CliResume {
            key: hint.key.clone(),
            from_msg: hint.from_msg,
            profile_hash: hint.profile_hash.clone(),
        });
        return bebok_cli_agents::build_provider_for_turn(
            &spec,
            Some(root.to_path_buf()),
            ctx.hook_env.clone(),
            resume,
            ctx.session_sink.clone(),
            ctx.input_slot.clone(),
            ctx.cli_allow_write,
            ctx.cli_pool_session.clone(),
        )
        .map_err(CoreError::ProviderConfig);
    }

    let resolved_key = config.api_key.clone().filter(|s| !s.trim().is_empty());
    bebok_llm::build_provider(&spec, resolved_key).map_err(CoreError::ProviderConfig)
}

/// OpenAI-compatible spec for a managed local `llama-server` on `port`.
pub fn local_provider_spec(port: u16) -> bebok_llm::ProviderSpec {
    bebok_llm::ProviderSpec {
        name: crate::local_model::LOCAL_PROVIDER.to_string(),
        kind: ProviderKind::Openai,
        endpoint: Some(format!("http://127.0.0.1:{port}/v1")),
        api_key: Some("local".to_string()),
        ..bebok_llm::ProviderSpec::default()
    }
}

pub type ChildProviderFactory =
    dyn Fn(&str) -> Result<(Arc<dyn Provider>, Option<String>), String> + Send + Sync;

/// How a delegated child (`task` / `fleet`) gets its provider.
pub enum ChildProvider {
    Ready(Arc<dyn Provider>),
    PerSession(Box<ChildProviderFactory>),
}

impl ChildProvider {
    pub fn ready(provider: Arc<dyn Provider>) -> Self {
        Self::Ready(provider)
    }

    pub fn resolve(
        &self,
        child_session: &str,
    ) -> Result<(Arc<dyn Provider>, Option<String>), String> {
        match self {
            Self::Ready(provider) => Ok((provider.clone(), None)),
            Self::PerSession(build) => build(child_session),
        }
    }
}

/// Build the provider for a delegated child running in `root`.
pub fn child_provider(
    config: &ResolvedConfig,
    model: &str,
    root: &Path,
    agent_name: Option<&str>,
) -> Result<ChildProvider, CoreError> {
    child_provider_with_catalog(config, model, root, agent_name, None)
}

/// [`child_provider`] with an explicit agent catalog for resolving
/// file-based presets. `None` keeps the old behaviour (built-ins only).
pub fn child_provider_with_catalog(
    config: &ResolvedConfig,
    model: &str,
    root: &Path,
    agent_name: Option<&str>,
    catalog: Option<&crate::agent::AgentCatalog>,
) -> Result<ChildProvider, CoreError> {
    let name = provider_from_model(model);
    let spec = config
        .provider_spec(&name)
        .ok_or_else(|| CoreError::ProviderConfig(format!("unknown provider '{name}'")))?;
    if spec.kind != ProviderKind::Cli {
        return Ok(ChildProvider::Ready(build_provider_for(
            config,
            model,
            &ProviderCtx::root(root),
        )?));
    }

    let config = config.clone();
    let model = model.to_string();
    let root = root.to_path_buf();
    let cli_allow_write = agent_name.and_then(|name| {
        let agent = match catalog {
            Some(catalog) => catalog.resolve(name),
            None => crate::agent::Agent::builtins()
                .into_iter()
                .find(|a| a.name == name)?,
        };
        agent.cli_allow_write()
    });
    Ok(ChildProvider::PerSession(Box::new(move |child_session| {
        let (token, env) = match crate::cli_turn_token::issue_hook_env(child_session) {
            Some((token, env)) => (Some(token), env),
            None => {
                tracing::warn!(
                    provider = %name,
                    "no engine URL for CLI hook callbacks; this CLI child has no permission gate"
                );
                (None, Vec::new())
            }
        };
        build_provider_for(
            &config,
            &model,
            &ProviderCtx::root(&root)
                .with_hook_env(env)
                .with_cli_allow_write(cli_allow_write),
        )
        .map(|provider| (provider, token))
        .map_err(|e| e.to_string())
    })))
}

/// Digest of a system prompt, as recorded in [`CliSessionMeta::system_hash`].
pub fn system_hash(system: &str) -> String {
    Sha256::digest(system.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Decide whether the next CLI turn can continue the recorded conversation.
pub fn cli_resume_hint(
    recorded: Option<&CliSessionMeta>,
    provider: &str,
    model: &str,
    system_hash_now: &str,
    messages: &[Message],
) -> Option<ResumeHint> {
    let recorded = recorded?;
    if recorded.key.trim().is_empty()
        || recorded.provider != provider
        || recorded.model != model
        || recorded.system_hash != system_hash_now
        || recorded.msg_index >= messages.len()
    {
        return None;
    }
    let prefix_is_plain = messages[..recorded.msg_index]
        .iter()
        .all(|m| !m.parts.iter().any(|p| matches!(p, Part::Tool { .. })));
    if !prefix_is_plain {
        return None;
    }
    Some(ResumeHint {
        key: recorded.key.clone(),
        from_msg: recorded.msg_index,
        profile_hash: recorded.profile_hash.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(msg_index: usize) -> CliSessionMeta {
        CliSessionMeta {
            key: "conv-1".into(),
            provider: "claude-cli".into(),
            model: "claude-cli/sonnet".into(),
            system_hash: system_hash("sys"),
            msg_index,
            profile_hash: "prof".into(),
        }
    }

    fn plain_transcript(n: usize) -> Vec<Message> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    Message::user(format!("u{i}"))
                } else {
                    Message::assistant_with("code", "claude-cli/sonnet")
                }
            })
            .collect()
    }

    #[test]
    fn matching_record_resumes_from_the_recorded_index() {
        let messages = plain_transcript(5);
        let hint = cli_resume_hint(
            Some(&recorded(4)),
            "claude-cli",
            "claude-cli/sonnet",
            &system_hash("sys"),
            &messages,
        )
        .expect("resumes");
        assert_eq!(hint.key, "conv-1");
        assert_eq!(hint.from_msg, 4);
        assert_eq!(hint.profile_hash, "prof");
    }

    #[test]
    fn any_change_of_provider_model_or_system_prompt_starts_over() {
        let messages = plain_transcript(5);
        let sys = system_hash("sys");
        let meta = recorded(4);
        assert!(
            cli_resume_hint(Some(&meta), "other", "claude-cli/sonnet", &sys, &messages).is_none()
        );
        assert!(
            cli_resume_hint(
                Some(&meta),
                "claude-cli",
                "claude-cli/opus",
                &sys,
                &messages
            )
            .is_none()
        );
        assert!(
            cli_resume_hint(
                Some(&meta),
                "claude-cli",
                "claude-cli/sonnet",
                &system_hash("changed"),
                &messages
            )
            .is_none()
        );
    }

    #[test]
    fn no_record_or_an_empty_tail_or_an_empty_key_means_no_resume() {
        let messages = plain_transcript(5);
        let sys = system_hash("sys");
        assert!(
            cli_resume_hint(None, "claude-cli", "claude-cli/sonnet", &sys, &messages).is_none()
        );
        assert!(
            cli_resume_hint(
                Some(&recorded(5)),
                "claude-cli",
                "claude-cli/sonnet",
                &sys,
                &messages
            )
            .is_none()
        );
        let mut blank = recorded(4);
        blank.key = " ".into();
        assert!(
            cli_resume_hint(
                Some(&blank),
                "claude-cli",
                "claude-cli/sonnet",
                &sys,
                &messages
            )
            .is_none()
        );
    }

    #[test]
    fn a_tool_call_before_the_record_disables_resume() {
        let mut messages = plain_transcript(5);
        messages[2].add_tool_call("t1".into(), "read_file".into(), serde_json::json!({}));
        assert!(
            cli_resume_hint(
                Some(&recorded(4)),
                "claude-cli",
                "claude-cli/sonnet",
                &system_hash("sys"),
                &messages
            )
            .is_none()
        );
    }

    fn spec(name: &str, kind: ProviderKind, backend: Option<&str>) -> bebok_llm::ProviderSpec {
        let mut extra = serde_json::Map::new();
        if let Some(backend) = backend {
            extra.insert("backend".into(), serde_json::Value::String(backend.into()));
        }
        bebok_llm::ProviderSpec {
            name: name.to_string(),
            kind,
            endpoint: Some(format!("https://{name}.example.com/v1")),
            api_key: None,
            models: vec!["opus".into()],
            extra,
        }
    }

    #[test]
    fn an_http_child_provider_is_built_eagerly_and_needs_no_hook_token() {
        let cfg = ResolvedConfig::builder()
            .providers(vec![spec("openai", ProviderKind::Openai, None)])
            .build();
        let ready = child_provider(&cfg, "openai/opus", Path::new("/tmp/proj"), None).unwrap();
        assert!(matches!(ready, ChildProvider::Ready(_)));
        let (_, token) = ready.resolve("child-1").unwrap();
        assert!(token.is_none(), "HTTP providers have no hooks");
    }

    #[test]
    fn local_model_builds_only_while_running() {
        let cfg = ResolvedConfig::builder().build();
        let model = "local/minicpm-v-4.7-1b";
        let manager = crate::local_model::LocalModelManager::global();
        manager.set_state(
            None,
            "minicpm-v-4.7-1b",
            crate::local_model::ModelState::Running,
            Some(18431),
            None,
        );
        let built = build_provider_for(&cfg, model, &ProviderCtx::none());
        manager.set_state(
            None,
            "minicpm-v-4.7-1b",
            crate::local_model::ModelState::Stopped,
            None,
            None,
        );
        assert!(
            built.is_ok(),
            "running local model must build a provider: {:?}",
            built.err()
        );
        let err = build_provider_for(&cfg, model, &ProviderCtx::none())
            .err()
            .expect("stopped local model must fail");
        assert!(
            err.to_string().contains("not running"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn a_cli_child_provider_is_deferred_until_the_child_session_exists() {
        crate::cli_turn_token::set_engine_base_url("http://127.0.0.1:8787");
        let cfg = ResolvedConfig::builder()
            .providers(vec![spec("claude-cli", ProviderKind::Cli, Some("claude"))])
            .build();
        let deferred = child_provider(
            &cfg,
            "claude-cli/opus",
            Path::new("/tmp/proj"),
            Some("code"),
        )
        .unwrap();
        assert!(matches!(deferred, ChildProvider::PerSession(_)));

        let (_, token) = deferred.resolve("child-42").unwrap();
        let token = token.expect("a CLI child gets hook credentials");
        let scope = crate::cli_turn_token::TurnTokenStore::global()
            .validate(&token)
            .expect("the token is live");
        assert_eq!(scope.session, "child-42");
        crate::cli_turn_token::revoke_hook_token(&token);
        assert!(
            crate::cli_turn_token::TurnTokenStore::global()
                .validate(&token)
                .is_none()
        );
    }
}
