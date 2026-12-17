//! WorkBuddy Code (`codebuddy`, formerly CodeBuddy Code) backend.
//!
//! WorkBuddy Code is a Claude Code fork: the headless flags (`-p
//! --output-format stream-json --input-format stream-json`, `--permission-mode`,
//! `--allowedTools`/`--disallowedTools`, `--settings`, `--setting-sources`,
//! `--mcp-config`, `--strict-mcp-config`, `--resume`, `--include-partial-messages`,
//! `--append-system-prompt`, `--system-prompt-file`), the `stream-json` event
//! dialect and the hook protocol (`PreToolUse`/`PostToolUse`/`Stop` with
//! `hookSpecificOutput.permissionDecision`) are the same as Claude Code's, so
//! this backend shares every code path with [`claude`] and only swaps the
//! identity: id `workbuddy`, binary `codebuddy` (also installed as `cbc`),
//! `BEBOK_WORKBUDDY_BIN`, its own model list, and `CODEBUDDY_CONFIG_DIR` for
//! `isolated` mode.
//!
//! Verified against `codebuddy --help` of 2.191.3: every flag above is listed.
//! Unlike Claude it has no `--append-system-prompt-file` (only
//! `--append-system-prompt` and `--system-prompt-file`), so Bebok's appended
//! system prompt is never put on argv: it rides as a leading text block of the
//! `stream-json` user message on stdin (`<system_instructions>…`), which has no
//! size limit and works on Windows too. `system_prompt_mode: "replace"` still
//! uses `--system-prompt-file` through the managed profile. There is no TUI
//! model probe: the settings card falls back to the provider entry's models,
//! then [`default_models`].
//!
//! [`default_models`]: CliBackend::default_models

use crate::backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliProbe, CliRequest, CliStreamState,
    PreparedTurn, ProfileDir, ToolReadiness, TurnScratch,
};
use crate::backends::claude::{self, ClaudeBackend, ClaudeFamily};
use crate::profile::{ProfileInput, ProfileWriter, RenderedProfile};
use crate::spec::CliSpec;
use serde_json::{Value, json};

pub(crate) const WORKBUDDY: ClaudeFamily = ClaudeFamily {
    id: "workbuddy",
    label: "WorkBuddy Code",
    cli_name: "codebuddy",
    binary_names: &["codebuddy", "cbc"],
    env_override: "BEBOK_WORKBUDDY_BIN",
    config_dir_env: "CODEBUDDY_CONFIG_DIR",
    default_models: &[
        "default-model",
        "deepseek-v4.1-flash",
        "gpt-5.6-sol",
        "gemini-3.5-flash",
        "glm-5.3",
        "kimi-k3",
        "hy4-preview",
    ],
    tui_probe: false,
    // codebuddy has --append-system-prompt but no -file variant; a real system
    // prompt does not fit Windows' argv limit, so it travels in the stdin
    // stream-json user message instead (see `stdin_with_system`).
    system_prompt_on_argv: false,
};

pub struct WorkBuddyBackend;

impl ProfileWriter for WorkBuddyBackend {
    fn render(&self, input: &ProfileInput<'_>) -> Result<RenderedProfile, CliError> {
        claude::render_profile(&WORKBUDDY, input)
    }
}

impl CliBackend for WorkBuddyBackend {
    fn id(&self) -> &'static str {
        WORKBUDDY.id
    }

    fn label(&self) -> &'static str {
        WORKBUDDY.label
    }

    fn capabilities(&self) -> CliCapabilities {
        claude::capabilities(&WORKBUDDY)
    }

    fn default_models(&self) -> Vec<String> {
        WORKBUDDY
            .default_models
            .iter()
            .map(|m| (*m).to_string())
            .collect()
    }

    fn binary_names(&self) -> &'static [&'static str] {
        WORKBUDDY.binary_names
    }

    fn env_override(&self) -> &'static str {
        WORKBUDDY.env_override
    }

    fn profile_writer(&self) -> Option<&dyn ProfileWriter> {
        Some(self)
    }

    fn resume_flag_available(&self, probe: &CliProbe) -> bool {
        probe.has("--resume")
    }

    fn bebok_tools_readiness(&self, probe: &CliProbe) -> ToolReadiness {
        claude::bebok_tools_readiness(&WORKBUDDY, probe)
    }

    fn build_command(
        &self,
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError> {
        claude::build_command(&WORKBUDDY, spec, req, probe, scratch)
    }

    fn prepare(
        &self,
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        profile: &ProfileDir,
    ) -> Result<PreparedTurn, CliError> {
        let mut env = req.extra_env.clone();
        let dir = profile.resolve(&req.cwd, self.id())?;
        let rendered = self
            .profile_writer()
            .expect("workbuddy has a profile writer")
            .render(&ProfileInput {
                spec,
                req,
                probe,
                dir: &dir,
            })?;
        crate::profile::sync_profile(&dir, &rendered)?;
        let profile_hash = Some(crate::profile::content_hash(&rendered));
        env.extend(rendered.env.iter().cloned());
        let stdin = stdin_with_system(spec, req, probe)?;
        Ok(PreparedTurn {
            args_extra: rendered.args,
            env,
            stdin,
            profile_hash,
        })
    }

    fn stdin_payload(&self, req: &CliRequest, probe: &CliProbe) -> Option<Vec<u8>> {
        <ClaudeBackend as CliBackend>::stdin_payload(&ClaudeBackend, req, probe)
    }

    fn live_message(&self, text: &str, probe: &CliProbe) -> Option<Vec<u8>> {
        <ClaudeBackend as CliBackend>::live_message(&ClaudeBackend, text, probe)
    }

    fn is_turn_end(&self, ev: &CliEvent) -> bool {
        <ClaudeBackend as CliBackend>::is_turn_end(&ClaudeBackend, ev)
    }

    fn supports_persistent(&self, probe: &CliProbe) -> bool {
        <ClaudeBackend as CliBackend>::supports_persistent(&ClaudeBackend, probe)
    }

    fn interrupt_message(&self, probe: &CliProbe) -> Option<Vec<u8>> {
        <ClaudeBackend as CliBackend>::interrupt_message(&ClaudeBackend, probe)
    }

    fn catalog_model(&self, cli_model: &str, init_model: Option<&str>) -> Option<String> {
        <ClaudeBackend as CliBackend>::catalog_model(&ClaudeBackend, cli_model, init_model)
    }

    fn log_line(&self, line: &str) -> bool {
        <ClaudeBackend as CliBackend>::log_line(&ClaudeBackend, line)
    }

    fn parse_line(
        &self,
        line: &str,
        st: &mut CliStreamState,
    ) -> Result<Option<CliEvent>, CliError> {
        claude::parse_line(&WORKBUDDY, line, st)
    }
}

/// Builds the `stream-json` user message for one turn. Bebok's appended system
/// prompt becomes a leading text block (unless the profile carries it as a
/// file in `replace` mode), so it never touches argv and a prompt larger than
/// Windows' command-line limit still reaches the CLI.
fn stdin_with_system(
    spec: &CliSpec,
    req: &CliRequest,
    probe: &CliProbe,
) -> Result<Option<Vec<u8>>, CliError> {
    if !claude::supports_stream_input(probe) {
        return Ok(None);
    }
    let system = if claude::profile_owns_system(&WORKBUDDY, spec, probe)? {
        None
    } else {
        claude::appended_system(&WORKBUDDY, spec, req, probe)?
    };
    let mut content: Vec<Value> = Vec::new();
    if let Some(text) = system.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        content.push(json!({
            "type": "text",
            "text": format!("<system_instructions>\n{text}\n</system_instructions>"),
        }));
    }
    if req.blocks.is_empty() {
        content.push(json!({ "type": "text", "text": req.prompt }));
    } else {
        content.extend(req.blocks.iter().map(claude::prompt_block_json));
    }
    let message = json!({
        "type": "user",
        "message": { "role": "user", "content": content },
    });
    let mut line = message.to_string().into_bytes();
    line.push(b'\n');
    Ok(Some(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CliMode;
    use crate::profile::ProfileInput;
    use crate::spec::{CliSpec, ProfileMode};
    use serde_json::json;
    use std::path::PathBuf;
    use std::time::Duration;

    fn spec() -> CliSpec {
        CliSpec {
            backend: "workbuddy".into(),
            command: None,
            args: Vec::new(),
            mode: CliMode::Agent,
            allow_write: false,
            timeout_secs: 900,
            max_turns: None,
            profile: ProfileMode::Bebok,
            profile_overrides: None,
            system_prompt_mode: Default::default(),
            bebok_tools: true,
        }
    }

    fn request() -> CliRequest {
        CliRequest {
            prompt: "hello".into(),
            blocks: Vec::new(),
            system: None,
            model: Some("deepseek-v4.1-flash".into()),
            cwd: std::env::temp_dir(),
            resume_key: None,
            write: false,
            max_turns: None,
            timeout: Duration::from_secs(900),
            extra_env: Vec::new(),
        }
    }

    fn probe(flags: &[&str]) -> CliProbe {
        let mut help = String::from("Usage: codebuddy [options] [prompt]\n");
        for flag in flags {
            help.push_str(&format!("  {flag} <value>  test\n"));
        }
        CliProbe::new(help)
    }

    #[test]
    fn identity_is_workbuddy_with_codebuddy_binary() {
        assert_eq!(WorkBuddyBackend.id(), "workbuddy");
        assert_eq!(WorkBuddyBackend.label(), "WorkBuddy Code");
        assert_eq!(WorkBuddyBackend.binary_names(), &["codebuddy", "cbc"]);
        assert_eq!(WorkBuddyBackend.env_override(), "BEBOK_WORKBUDDY_BIN");
        assert!(WorkBuddyBackend.capabilities().permission_hooks);
        assert!(WorkBuddyBackend.capabilities().mcp);
        assert!(
            WorkBuddyBackend
                .default_models()
                .contains(&"default-model".into())
        );
    }

    #[test]
    fn build_command_speaks_claude_stream_json_with_codebuddy_program() {
        let p = probe(&[
            "--input-format",
            "--mcp-config",
            "--settings",
            "--resume",
            "--include-partial-messages",
        ]);
        let mut scratch = TurnScratch::default();
        let (program, args) = WorkBuddyBackend
            .build_command(&spec(), &request(), &p, &mut scratch)
            .unwrap();
        assert_eq!(program, "codebuddy");
        assert_eq!(args[0], "-p");
        assert!(args.contains(&"--output-format".to_string()));
        assert!(args.contains(&"stream-json".to_string()));
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--model" && w[1] == "deepseek-v4.1-flash")
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--permission-mode" && w[1] == "plan")
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--disallowedTools" && w[1] == "Edit")
        );
    }

    #[test]
    fn parse_line_reads_the_claude_dialect() {
        let mut st = CliStreamState::default();
        let line = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]},"session_id":"s1"}"#;
        match WorkBuddyBackend.parse_line(line, &mut st).unwrap() {
            Some(CliEvent::Text(text)) => assert_eq!(text, "hi"),
            other => panic!("expected text, got {other:?}"),
        }
        let result = r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1","usage":{"input_tokens":3,"output_tokens":2}}"#;
        match WorkBuddyBackend.parse_line(result, &mut st).unwrap() {
            Some(CliEvent::Usage(u)) => {
                assert_eq!(u.input_tokens, 3);
                assert_eq!(u.output_tokens, 2);
            }
            other => panic!("expected usage, got {other:?}"),
        }
        assert_eq!(st.session_key.as_deref(), Some("s1"));
    }

    #[test]
    fn large_system_prompt_travels_on_stdin_not_argv() {
        let help = "Usage: codebuddy [options]\n\
            \x20 --input-format <format>  \"text\" or \"stream-json\"\n\
            \x20 --settings <file>  x\n\
            \x20 --setting-sources <s>  x\n\
            \x20 --mcp-config <file>  x\n\
            \x20 --strict-mcp-config  x\n";
        let p = CliProbe::new(help.to_string());
        let big = "S".repeat(50_000);
        let mut req = request();
        req.system = Some(big.clone());
        let tag = format!("{}", std::process::id());
        let cwd = std::env::temp_dir().join(format!("bebok-workbuddy-cwd-{tag}"));
        let profile_dir = std::env::temp_dir().join(format!("bebok-workbuddy-profile-{tag}"));
        std::fs::create_dir_all(&cwd).unwrap();
        req.cwd = cwd.clone();

        let mut scratch = TurnScratch::default();
        let (_, args) = WorkBuddyBackend
            .build_command(&spec(), &req, &p, &mut scratch)
            .unwrap();
        assert!(
            !args.iter().any(|a| a.starts_with("--append-system-prompt")),
            "the system prompt must not travel on argv: {args:?}"
        );

        let prepared = WorkBuddyBackend
            .prepare(
                &spec(),
                &req,
                &p,
                &ProfileDir {
                    dir: Some(profile_dir.clone()),
                },
            )
            .unwrap();
        let stdin = prepared.stdin.expect("stream-json payload on stdin");
        let line = String::from_utf8(stdin).unwrap();
        let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        let content = value["message"]["content"].as_array().unwrap();
        let first = content[0]["text"].as_str().unwrap();
        assert!(first.starts_with("<system_instructions>\n"));
        assert!(first.contains(&big));
        assert_eq!(content.last().unwrap()["text"], "hello");

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&profile_dir);
    }

    #[test]
    fn isolated_profile_points_codebuddy_config_dir_at_the_profile() {
        let p = probe(&[
            "--settings",
            "--setting-sources",
            "--mcp-config",
            "--strict-mcp-config",
        ]);
        let dir = PathBuf::from("/profiles/workbuddy");
        let mut s = spec();
        s.profile = ProfileMode::Isolated;
        let rendered = WorkBuddyBackend
            .render(&ProfileInput {
                spec: &s,
                req: &request(),
                probe: &p,
                dir: &dir,
            })
            .unwrap();
        assert!(
            rendered
                .env
                .iter()
                .any(|(k, v)| k == "CODEBUDDY_CONFIG_DIR" && v == "/profiles/workbuddy")
        );
        assert!(rendered.files.iter().any(|f| f.name == "settings.json"));
        assert!(rendered.files.iter().any(|f| f.name == "mcp.json"));
        let settings: serde_json::Value = serde_json::from_str(
            &rendered
                .files
                .iter()
                .find(|f| f.name == "settings.json")
                .unwrap()
                .contents,
        )
        .unwrap();
        assert_eq!(
            settings.pointer("/permissions/defaultMode"),
            Some(&json!("plan"))
        );
    }
}
