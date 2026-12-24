use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::profile::{ProfileInput, ProfileWriter};

/// What a backend can do. The runner and the provider consult these instead of
/// probing the binary at call time.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CliCapabilities {
    pub streaming: bool,
    pub resume: bool,
    pub system_prompt: bool,
    pub tool_events: bool,
    pub usage: bool,
    pub images: bool,
    pub mcp: bool,
    #[serde(default)]
    pub permission_hooks: bool,
}

impl Default for CliCapabilities {
    fn default() -> Self {
        Self {
            streaming: true,
            resume: false,
            system_prompt: true,
            tool_events: false,
            usage: false,
            images: false,
            mcp: false,
            permission_hooks: false,
        }
    }
}

/// How the CLI should be driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CliMode {
    #[default]
    Agent,
    Text,
}

/// One piece of a prompt that can travel as structured content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptBlock {
    Text(String),
    Image { media_type: String, data: String },
}

/// What the installed binary says about itself, read once per binary (see
/// [`crate::probe`]). Backends gate every flag they are not certain of on
#[derive(Debug, Clone, Default)]
pub struct CliProbe {
    features: crate::probe::CliFeatures,
}

impl CliProbe {
    pub fn new(help: String) -> Self {
        Self {
            features: crate::probe::CliFeatures::from_outputs(None, &help),
        }
    }

    pub fn from_features(features: crate::probe::CliFeatures) -> Self {
        Self { features }
    }

    pub fn features(&self) -> &crate::probe::CliFeatures {
        &self.features
    }

    pub fn mentions(&self, needle: &str) -> bool {
        self.features.mentions(needle)
    }

    pub fn has(&self, flag: &str) -> bool {
        self.features.has(flag)
    }

    pub fn mentions_ci(&self, needle: &str) -> bool {
        self.features.mentions_ci(needle)
    }
}

/// Files a single turn must leave on disk while the CLI runs (for example a
/// system prompt passed by path). The directory is created lazily and removed
#[derive(Debug, Default)]
pub struct TurnScratch {
    dir: Option<PathBuf>,
}

impl TurnScratch {
    pub fn write_file(&mut self, name: &str, contents: &str) -> Result<PathBuf, CliError> {
        let dir = self.dir()?;
        let path = dir.join(name);
        if let Some(parent) = path.parent()
            && parent != dir
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| CliError::Scratch(format!("{}: {e}", parent.display())))?;
        }
        std::fs::write(&path, contents)
            .map_err(|e| CliError::Scratch(format!("{}: {e}", path.display())))?;
        Ok(path)
    }

    pub(crate) fn dir(&mut self) -> Result<PathBuf, CliError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = match &self.dir {
            Some(dir) => dir.clone(),
            None => {
                let unique = format!(
                    "bebok-cli-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                );
                let dir = std::env::temp_dir().join(unique);
                std::fs::create_dir(&dir)
                    .map_err(|e| CliError::Scratch(format!("{}: {e}", dir.display())))?;
                self.dir = Some(dir.clone());
                dir
            }
        };
        Ok(dir)
    }
}

impl Drop for TurnScratch {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// One turn handed to a CLI backend.
#[derive(Debug, Clone)]
pub struct CliRequest {
    pub prompt: String,
    pub blocks: Vec<PromptBlock>,
    pub system: Option<String>,
    pub model: Option<String>,
    pub cwd: PathBuf,
    pub resume_key: Option<String>,
    pub write: bool,
    pub max_turns: Option<u32>,
    pub timeout: Duration,
    pub extra_env: Vec<(String, String)>,
}

/// Where the managed CLI profile lives.
#[derive(Debug, Clone, Default)]
pub struct ProfileDir {
    pub dir: Option<PathBuf>,
}

/// Everything a backend prepares for one turn beyond `build_command`'s argv:
#[derive(Debug, Default)]
pub struct PreparedTurn {
    pub args_extra: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<Vec<u8>>,
    pub profile_hash: Option<String>,
}

/// An event parsed out of the CLI's output.
#[derive(Debug, Clone)]
pub enum CliEvent {
    Text(String),
    Thinking(String),
    ToolActivity {
        name: String,
        detail: String,
    },
    ExternalTool {
        id: String,
        name: String,
        input: serde_json::Value,
        output: String,
        is_error: bool,
    },
    Usage(bebok_llm::Usage),
    SessionKey(String),
}

/// Mutable per-stream parse state (a backend often needs to remember whether it
/// already emitted a partial chunk, and the last session id it saw).
#[derive(Debug, Default, Clone)]
pub struct CliStreamState {
    pub session_key: Option<String>,
    pub buffer: String,
    pub pending: VecDeque<CliEvent>,
    pub failure: Option<String>,
    pub message_id: Option<String>,
    pub streamed: Vec<String>,
    pub block: Option<String>,
    pub context_tokens: Option<u64>,
    pub pending_tools: std::collections::HashMap<String, (String, serde_json::Value)>,
}

/// Errors a backend or the runner can produce.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("CLI backend '{0}' is not registered")]
    UnknownBackend(String),
    #[error("CLI binary not found (looked for {names}); set {env_var} to point at it")]
    BinaryMissing { names: String, env_var: String },
    #[error("failed to spawn CLI: {0}")]
    Spawn(String),
    #[error("CLI exited with status {status}: {stderr}")]
    Exit { status: i32, stderr: String },
    #[error("CLI timed out after {0:?}")]
    Timeout(Duration),
    #[error("CLI stream error: {0}")]
    Stream(String),
    #[error("CLI run failed: {0}")]
    RunFailed(String),
    #[error("cannot prepare files for the CLI turn: {0}")]
    Scratch(String),
    #[error("invalid CLI provider config: {0}")]
    Config(String),
    #[error("the CLI no longer has the resumed conversation: {0}")]
    ResumeLost(String),
}

impl CliError {
    pub fn is_transient(&self) -> bool {
        matches!(self, CliError::Stream(_))
    }
}

impl From<CliError> for bebok_llm::LlmError {
    fn from(e: CliError) -> Self {
        bebok_llm::LlmError::Provider(e.to_string())
    }
}

/// Verdict of [`CliBackend::bebok_tools_readiness`]. The payload is the
/// human-readable reason, shown verbatim by the deploy check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolReadiness {
    NotSupported,
    Ready(String),
    Missing(String),
}

/// The trait every CLI backend implements. Implementing it plus one registry
/// line is the whole cost of adding a CLI.
pub trait CliBackend: Send + Sync {
    fn id(&self) -> &'static str;
    fn label(&self) -> &'static str;
    fn capabilities(&self) -> CliCapabilities;
    fn mcp_name_prefix(&self) -> &'static str {
        "mcp__bebok__"
    }
    /// Translates this CLI's tool names/inputs into canonical invocations.
    fn tool_adapter(&self) -> &'static dyn crate::tool_adapter::CliToolAdapter {
        crate::tool_adapter::default_adapter()
    }
    fn default_models(&self) -> Vec<String>;
    fn binary_names(&self) -> &'static [&'static str];
    fn env_override(&self) -> &'static str;
    fn build_command(
        &self,
        spec: &crate::spec::CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError>;
    fn profile_writer(&self) -> Option<&dyn ProfileWriter> {
        None
    }
    fn prepare(
        &self,
        spec: &crate::spec::CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        profile: &ProfileDir,
    ) -> Result<PreparedTurn, CliError> {
        let mut env = req.extra_env.clone();
        let Some(writer) = self.profile_writer() else {
            return Ok(PreparedTurn {
                args_extra: Vec::new(),
                env,
                stdin: None,
                profile_hash: None,
            });
        };
        let dir = profile.resolve(&req.cwd, self.id())?;
        let rendered = writer.render(&ProfileInput {
            spec,
            req,
            probe,
            dir: &dir,
        })?;
        crate::profile::sync_profile(&dir, &rendered)?;
        let profile_hash = Some(crate::profile::content_hash(&rendered));
        env.extend(rendered.env.iter().cloned());
        Ok(PreparedTurn {
            args_extra: rendered.args,
            env,
            stdin: None,
            profile_hash,
        })
    }
    fn resume_flag_available(&self, _probe: &CliProbe) -> bool {
        self.capabilities().resume
    }
    fn bebok_tools_readiness(&self, _probe: &CliProbe) -> ToolReadiness {
        ToolReadiness::NotSupported
    }
    fn stdin_payload(&self, _req: &CliRequest, _probe: &CliProbe) -> Option<Vec<u8>> {
        None
    }
    fn live_message(&self, _text: &str, _probe: &CliProbe) -> Option<Vec<u8>> {
        None
    }
    fn is_turn_end(&self, _ev: &CliEvent) -> bool {
        false
    }
    fn supports_persistent(&self, _probe: &CliProbe) -> bool {
        false
    }
    fn interrupt_message(&self, _probe: &CliProbe) -> Option<Vec<u8>> {
        None
    }
    fn catalog_model(&self, _cli_model: &str, _init_model: Option<&str>) -> Option<String> {
        None
    }
    fn parse_line(&self, line: &str, st: &mut CliStreamState)
    -> Result<Option<CliEvent>, CliError>;
    fn probe_args(&self) -> &'static [&'static str] {
        &["--version"]
    }
    fn models_args(&self) -> Option<&'static [&'static str]> {
        None
    }
    fn parse_models(&self, _stdout: &str) -> Vec<String> {
        Vec::new()
    }
    fn local_models(&self) -> Vec<String> {
        Vec::new()
    }
    #[cfg(not(target_os = "android"))]
    fn tui_model_probe(&self) -> Option<crate::tui_probe::TuiModelProbe> {
        None
    }
    fn log_line(&self, _line: &str) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stream_errors_are_transient() {
        assert!(CliError::Stream("blip".into()).is_transient());
        assert!(
            !CliError::BinaryMissing {
                names: "claude".into(),
                env_var: "BEBOK_CLAUDE_BIN".into()
            }
            .is_transient()
        );
        assert!(
            !CliError::Exit {
                status: 1,
                stderr: String::new()
            }
            .is_transient()
        );
    }

    #[test]
    fn turn_scratch_writes_under_a_temp_dir_and_removes_it_on_drop() {
        let mut scratch = TurnScratch::default();
        let path = scratch.write_file("system-prompt.txt", "be terse").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "be terse");
        assert!(path.is_absolute());

        let second = scratch.write_file("other.txt", "x").unwrap();
        assert_eq!(second.parent(), path.parent(), "one directory per turn");

        let dir = path.parent().unwrap().to_path_buf();
        drop(scratch);
        assert!(!dir.exists(), "scratch dir must be removed on drop");
    }
}
