//! GitHub Copilot CLI (`copilot`) backend.
//!
//! Driven headless as `copilot -p <prompt> --output-format json`: the prompt
//! travels on argv (gated by the probe), the system prompt via
//! `--system-prompt-file` (or inlined in `<system_instructions>` when the
//! binary does not advertise the flag), and Bebok's tools arrive per turn
//! through `--additional-mcp-config <file>` mounting `bebok-server mcp` as
//! `bebok_turn` (the JSON lives in the turn scratch and is passed as
//! `@<path>`). Image blocks are written to the scratch and attached with
//! `--attachment <path>` (non-interactive only, probe-gated).
//!
//! The prompt stays on argv: the binary has no `--prompt-file`, and feeding
//! it on stdin has not been verified against a live binary.
//!
//! Permissions are `--deny-tool` / `--allow-tool` rules: read-only turns deny
//! `shell` and `write`, write turns (`extra.allow_write`) allow them.
//! `--allow-all-tools` / `--allow-all-paths` are never emitted (and are
//! refused in `extra.args`, see `spec.rs`).
//!
//! Auth is the CLI's own (`copilot login`); `COPILOT_GITHUB_TOKEN` /
//! `GH_TOKEN` are forwarded to the child when present in the environment.
//!
//! Not verified against a live binary: the JSONL field names below are
//! tolerant (unknown shapes degrade to plain text), and every flag is gated
//! on the probe so an older binary gets the conservative argv path.

use serde_json::Value;

use crate::backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliProbe, CliRequest, CliStreamState,
    PreparedTurn, PromptBlock, ToolReadiness, TurnScratch,
};
use crate::backends::claude::bebok_mcp_server;
use crate::spec::CliSpec;

/// Credentials Copilot CLI reads from the environment. The runner scrubs
/// every `*API_KEY*` variable from the inherited environment, so these are
/// forwarded to the Copilot child only (never to other CLIs). `copilot login`
/// (device flow) works without them.
const FORWARDED_ENV: [&str; 2] = ["COPILOT_GITHUB_TOKEN", "GH_TOKEN"];

/// Name of the per-turn MCP server that carries Bebok's tools.
const BEBOK_TURN_SERVER: &str = "bebok_turn";

/// Tools denied on a read-only turn.
const READ_ONLY_DENIED: [&str; 2] = ["shell", "write"];

/// Tools pre-granted on a write-enabled turn (`extra.allow_write`).
const WRITE_ALLOWED: [&str; 2] = ["write", "shell"];

pub struct CopilotBackend;

impl CopilotBackend {
    fn json_mode(probe: &CliProbe) -> bool {
        probe.has("--output-format")
    }
}

impl CliBackend for CopilotBackend {
    fn id(&self) -> &'static str {
        "copilot"
    }

    fn label(&self) -> &'static str {
        "GitHub Copilot CLI"
    }

    fn capabilities(&self) -> CliCapabilities {
        CliCapabilities {
            streaming: true,
            resume: true,
            system_prompt: true,
            // `parse_line` emits `ToolActivity` (presentation only).
            tool_events: true,
            // The binary does not report token usage in a usable way.
            usage: false,
            // Image blocks travel as `--attachment <path>` (probe-gated).
            images: true,
            // Bebok's tools mount per turn via `--additional-mcp-config`.
            mcp: true,
            permission_hooks: false,
        }
    }

    /// Bebok's tools arrive through the per-turn [`BEBOK_TURN_SERVER`].
    fn mcp_name_prefix(&self) -> &'static str {
        "bebok_turn__"
    }

    /// `auto` lets Copilot pick a model the account can use; the rest is a
    /// seed only - "check available models" asks the CLI for its real list
    /// (`copilot help config`), because Copilot retires models quickly.
    fn default_models(&self) -> Vec<String> {
        vec![
            AUTO_MODEL.to_string(),
            "claude-sonnet-4.6".to_string(),
            "claude-haiku-4.5".to_string(),
            "gpt-5.3-codex".to_string(),
        ]
    }

    fn models_args(&self) -> Option<&'static [&'static str]> {
        Some(&["help", "config"])
    }

    fn parse_models(&self, stdout: &str) -> Vec<String> {
        parse_config_models(stdout)
    }

    fn binary_names(&self) -> &'static [&'static str] {
        &["copilot"]
    }

    fn env_override(&self) -> &'static str {
        "BEBOK_COPILOT_BIN"
    }

    fn resume_flag_available(&self, probe: &CliProbe) -> bool {
        probe.has("--resume") || probe.has("--continue")
    }

    fn bebok_tools_readiness(&self, probe: &CliProbe) -> ToolReadiness {
        if probe.has("--additional-mcp-config") {
            ToolReadiness::Ready(
                "--additional-mcp-config listed; Bebok tools mount per turn".to_string(),
            )
        } else {
            let why = if probe.features().help.is_empty() {
                "its --help did not answer"
            } else {
                "its --help does not list it"
            };
            ToolReadiness::Missing(format!(
                "copilot does not advertise --additional-mcp-config ({why}); \
                 Bebok tools need a Copilot CLI with --additional-mcp-config"
            ))
        }
    }

    fn build_command(
        &self,
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError> {
        let mut args: Vec<String> = Vec::new();

        if probe.has("--no-color") {
            args.push("--no-color".to_string());
        }

        // Structured output when the binary advertises it; otherwise the
        // transcript is plain text and `parse_line` falls back to Text lines.
        if Self::json_mode(probe) {
            args.push("--output-format".to_string());
            args.push("json".to_string());
        }

        if let Some(model) = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            && probe.has("--model")
        {
            args.push("--model".to_string());
            args.push(model.to_string());
        }

        if probe.has("--add-dir") {
            args.push("--add-dir".to_string());
            args.push(req.cwd.display().to_string());
        }

        // Per-turn MCP config carrying Bebok's tools. Gated on the profile
        // (see `CliSpec::bebok_mcp_active_for`) and on the binary advertising the
        // flag; `user` mode never gets it.
        if spec.bebok_mcp_active_for(false) && probe.has("--additional-mcp-config") {
            let mcp = serde_json::json!({
                "mcpServers": { BEBOK_TURN_SERVER: bebok_mcp_server(&req.cwd, req.write) }
            });
            // The flag takes inline JSON or `@<path>` to a JSON file. A bare
            // path (without `@`) is parsed as JSON and fails with `Invalid
            // JSON` (1.0.122); the `@` form keeps the large config off argv.
            let path = scratch.write_file("mcp-config.json", &mcp.to_string())?;
            args.push("--additional-mcp-config".to_string());
            args.push(format!("@{}", path.to_string_lossy()));
        }

        // Images: decoded into the turn scratch and attached by path.
        // `--attachment` is repeatable and non-interactive only (we always run
        // with `-p`). Undecodable payloads are skipped (the text prompt still
        // carries a placeholder for them).
        if probe.has("--attachment") {
            let images = req.blocks.iter().filter_map(|b| match b {
                PromptBlock::Image { media_type, data } => Some((media_type, data)),
                PromptBlock::Text(_) => None,
            });
            for (n, (media_type, data)) in images.enumerate() {
                let Some(bytes) = decode_base64(data) else {
                    continue;
                };
                let name = format!("image-{n}.{}", image_extension(media_type));
                // `write_file` creates the file inside this turn's fresh
                // directory; the bytes then overwrite the empty placeholder.
                let path = scratch.write_file(&name, "")?;
                std::fs::write(&path, &bytes)
                    .map_err(|e| CliError::Scratch(format!("{}: {e}", path.display())))?;
                args.push("--attachment".to_string());
                args.push(path.to_string_lossy().into_owned());
            }
        }

        // System prompt: by file when supported, otherwise inlined in front of
        // the prompt inside `<system_instructions>`.
        let mut prompt = req.prompt.clone();
        if let Some(system) = req
            .system
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if probe.has("--system-prompt-file") {
                let path = scratch.write_file("system-prompt.txt", system)?;
                args.push("--system-prompt-file".to_string());
                args.push(path.to_string_lossy().into_owned());
            } else {
                prompt =
                    format!("<system_instructions>\n{system}\n</system_instructions>\n\n{prompt}");
            }
        }

        // SECURITY: read-only unless the user opted in with `allow_write`,
        // and never `--allow-all-tools` / `--allow-all-paths` (also refused
        // in `extra.args`, see `spec.rs`).
        if req.write {
            if probe.has("--allow-tool") {
                for tool in WRITE_ALLOWED {
                    args.push("--allow-tool".to_string());
                    args.push(tool.to_string());
                }
            }
        } else if probe.has("--deny-tool") {
            for tool in READ_ONLY_DENIED {
                args.push("--deny-tool".to_string());
                args.push(tool.to_string());
            }
        }

        if let Some(key) = req
            .resume_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            if probe.has("--resume") {
                // `--resume` takes an *optional* value: the separate-argument
                // form could be read as "resume without id" followed by a
                // positional, so the key is glued on with `=`.
                args.push(format!("--resume={key}"));
            } else if probe.has("--continue") {
                args.push("--continue".to_string());
            }
        }

        args.extend(spec.args.iter().cloned());

        // Prompt on argv: `-p` / `--prompt` when advertised, else positional.
        if probe.has("--prompt") {
            args.push("--prompt".to_string());
            args.push(prompt);
        } else if probe.mentions("-p") {
            args.push("-p".to_string());
            args.push(prompt);
        } else {
            args.push(prompt);
        }

        Ok(("copilot".to_string(), args))
    }

    fn prepare(
        &self,
        _spec: &CliSpec,
        req: &CliRequest,
        _probe: &CliProbe,
        _profile: &crate::backend::ProfileDir,
    ) -> Result<PreparedTurn, CliError> {
        let mut env = req.extra_env.clone();
        for name in FORWARDED_ENV {
            if env.iter().any(|(k, _)| k == name) {
                continue;
            }
            if let Ok(value) = std::env::var(name)
                && !value.is_empty()
            {
                env.push((name.to_string(), value));
            }
        }
        Ok(PreparedTurn {
            env,
            ..PreparedTurn::default()
        })
    }

    /// Copilot reports its own model ids; map the known families to the
    /// catalog (`gpt-*` to OpenAI, `claude-*` to Anthropic).
    fn catalog_model(&self, cli_model: &str, init_model: Option<&str>) -> Option<String> {
        let candidates = [init_model, Some(cli_model)]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        for candidate in candidates {
            let lower = candidate.to_ascii_lowercase();
            let provider = if lower.starts_with("gpt-") || lower.starts_with("o1") {
                "openai"
            } else if lower.starts_with("claude-") {
                "anthropic"
            } else {
                continue;
            };
            let known = bebok_llm::ModelCatalog::global().provider_models(provider);
            if known.iter().any(|k| k.eq_ignore_ascii_case(candidate)) {
                return Some(format!("{provider}/{candidate}"));
            }
        }
        None
    }

    fn parse_line(
        &self,
        line: &str,
        st: &mut CliStreamState,
    ) -> Result<Option<CliEvent>, CliError> {
        let line = line.trim();
        if line.is_empty() {
            return Ok(None);
        }
        // Fallback textual mode: plain-text lines stream as text.
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return Ok(Some(CliEvent::Text(line.to_string())));
        };
        if !v.is_object() {
            return Ok(None);
        }
        let kind = v.get("type").and_then(Value::as_str).unwrap_or_default();
        // Copilot CLI 1.x: `{"type":"session.start","data":{"sessionId":".."}}`
        // (verified on 1.0.122 / 1.0.124); `session.model_change` may carry it
        // too. Only re-announced when it changes.
        if matches!(kind, "session.start" | "session.model_change")
            && let Some(key) = v
                .get("data")
                .and_then(|d| d.get("sessionId").or_else(|| d.get("session_id")))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            if st.session_key.as_deref() == Some(key) {
                return Ok(None);
            }
            st.session_key = Some(key.to_string());
            return Ok(Some(CliEvent::SessionKey(key.to_string())));
        }
        // Fallback: session key at the top level under older plausible shapes.
        if let Some(key) = v
            .get("session_id")
            .or_else(|| v.get("sessionId"))
            .or_else(|| v.get("session"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            st.session_key = Some(key.to_string());
            return Ok(Some(CliEvent::SessionKey(key.to_string())));
        }
        match kind {
            // Plain assistant text.
            "text" | "message" | "assistant" | "output" | "content" => {
                let text = v
                    .get("text")
                    .or_else(|| v.get("content"))
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if text.is_empty() {
                    return Ok(None);
                }
                Ok(Some(CliEvent::Text(text.to_string())))
            }
            // Tool activity: presentation only, never a ToolCall.
            "tool_use" | "tool" | "tool_call" | "tool_activity" => {
                let name = v
                    .get("name")
                    .or_else(|| v.get("tool"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let detail = v
                    .get("detail")
                    .or_else(|| v.get("input"))
                    .map(|d| match d {
                        Value::String(s) => s.clone(),
                        other => {
                            let s = other.to_string();
                            s.chars().take(200).collect()
                        }
                    })
                    .unwrap_or_default();
                Ok(Some(CliEvent::ToolActivity { name, detail }))
            }
            // Token usage.
            "usage" | "result" | "stats" | "token_usage" => {
                let usage = v.get("usage").unwrap_or(&v);
                let num = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
                let input = num("input_tokens").max(num("inputTokens"));
                let output = num("output_tokens").max(num("outputTokens"));
                if input == 0 && output == 0 && v.get("usage").is_none() && kind != "usage" {
                    return Ok(None);
                }
                Ok(Some(CliEvent::Usage(bebok_llm::Usage {
                    input_tokens: input,
                    output_tokens: output,
                    cost: v
                        .get("cost")
                        .or_else(|| usage.get("cost"))
                        .and_then(Value::as_f64),
                    cache_read_input_tokens: None,
                    cache_creation_input_tokens: None,
                    context_tokens: None,
                })))
            }
            // GitHub Copilot CLI 1.x nests every payload in `data` and uses
            // dotted event names, e.g.
            // `{"type":"assistant.message_delta","data":{"deltaContent":"OK"}}`.
            // Without these arms every event fell through to the tolerant
            // fallback, found no top-level `text`, and the turn ended empty.
            "assistant.message_delta" => {
                let data = v.get("data").unwrap_or(&Value::Null);
                if let Some(id) = data.get("messageId").and_then(Value::as_str) {
                    st.message_id = Some(id.to_string());
                }
                let text = data
                    .get("deltaContent")
                    .or_else(|| data.get("delta"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if text.is_empty() {
                    return Ok(None);
                }
                st.streamed.push(text.to_string());
                Ok(Some(CliEvent::Text(text.to_string())))
            }
            "assistant.message" => {
                let data = v.get("data").unwrap_or(&Value::Null);
                let id = data
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let text = data
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                // Deltas already delivered this text: do not show it twice.
                // `streamed` holds the fragments, so compare the joined whole.
                let streamed = !st.streamed.is_empty()
                    && !id.is_empty()
                    && st.message_id.as_deref() == Some(id)
                    && st.streamed.concat() == text;
                st.streamed.clear();
                st.message_id = None;
                if text.is_empty() || streamed {
                    return Ok(None);
                }
                Ok(Some(CliEvent::Text(text)))
            }
            "session.error" => {
                let data = v.get("data").unwrap_or(&Value::Null);
                let message = data
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Copilot run failed");
                st.failure = Some(message.to_string());
                Ok(None)
            }
            "error" => {
                let message = v
                    .get("message")
                    .or_else(|| v.get("error"))
                    .and_then(|e| {
                        e.as_str().map(str::to_string).or_else(|| {
                            if e.is_object() {
                                e.get("message").and_then(Value::as_str).map(str::to_string)
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or_else(|| "Copilot run failed".to_string());
                st.failure = Some(message);
                Ok(None)
            }
            _ => {
                // Tolerant fallback: an object with a text field is text.
                if let Some(text) = v
                    .get("text")
                    .or_else(|| v.get("content"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(Some(CliEvent::Text(text.to_string())));
                }
                Ok(None)
            }
        }
    }
}

/// Copilot's own "pick for me" model id (not listed by `help config`).
const AUTO_MODEL: &str = "auto";

/// Model ids from `copilot help config`: the quoted bullet list under the
/// `` `model`: `` entry, e.g.
///
/// ```text
///   `model`: AI model to use for Copilot CLI, ...
///     - "claude-sonnet-5.5"
///     - "gpt-5.3-codex"
/// ```
///
/// `auto` goes first. Empty when the section is missing (older CLI).
fn parse_config_models(help: &str) -> Vec<String> {
    let mut lines = help
        .lines()
        .map(str::trim)
        .skip_while(|l| !l.starts_with("`model`:"));
    if lines.next().is_none() {
        return Vec::new();
    }
    let mut models = vec![AUTO_MODEL.to_string()];
    for line in lines {
        let Some(id) = line
            .strip_prefix("- ")
            .map(|rest| rest.trim().trim_matches('"').trim())
        else {
            break;
        };
        if !id.is_empty() && !models.iter().any(|m| m == id) {
            models.push(id.to_string());
        }
    }
    if models.len() == 1 {
        Vec::new()
    } else {
        models
    }
}

/// File extension for an image media type (`image/png` -> `png`). Unknown
/// types fall back to `bin`; the CLI sniffs the content anyway.
fn image_extension(media_type: &str) -> &'static str {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        _ => "bin",
    }
}

/// Standard base64 (RFC 4648, `+/`, optional `=` padding, ASCII whitespace
/// ignored). `None` on any other byte or a dangling 6-bit group. Local
/// because the crate carries no base64 dependency.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let body = input.trim_end_matches(|c: char| c == '=' || c.is_ascii_whitespace());
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for &c in body.as_bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // 6 leftover bits = a lone trailing symbol: not valid base64.
    if bits >= 6 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    const FULL_HELP: &str = "\
Options:
  -p, --prompt <text>               prompt
  --model <id>                      model
  --resume <id>                     resume
  --continue                        continue
  --allow-tool <name>               allow
  --deny-tool <name>                deny
  --additional-mcp-config <file>    mcp
  --add-dir <dir>                   dir
  --no-color                        no color
  --output-format <fmt>             json
  --system-prompt-file <file>       system
";

    fn spec() -> CliSpec {
        CliSpec::from_extra(
            serde_json::json!({ "backend": "copilot" })
                .as_object()
                .unwrap(),
        )
        .unwrap()
    }

    fn request(write: bool) -> CliRequest {
        CliRequest {
            prompt: "hello".into(),
            blocks: Vec::new(),
            system: Some("be terse".into()),
            model: Some("gpt-5-mini".into()),
            cwd: PathBuf::from("/tmp"),
            resume_key: Some("sess-1".into()),
            write,
            max_turns: None,
            timeout: Duration::from_secs(60),
            extra_env: Vec::new(),
        }
    }

    fn args_with(write: bool, help: &str) -> (Vec<String>, TurnScratch) {
        let mut scratch = TurnScratch::default();
        let a = CopilotBackend
            .build_command(
                &spec(),
                &request(write),
                &CliProbe::new(help.into()),
                &mut scratch,
            )
            .unwrap()
            .1;
        (a, scratch)
    }

    fn args(write: bool, help: &str) -> Vec<String> {
        args_with(write, help).0
    }

    fn no_bypass(a: &[String]) -> bool {
        !a.iter()
            .any(|x| x.contains("allow-all") || x.contains("bypass") || x.contains("yolo"))
    }

    #[test]
    fn read_only_denies_shell_and_write() {
        let (a, _scratch) = args_with(false, FULL_HELP);
        assert!(a.windows(2).any(|w| w == ["--deny-tool", "shell"]));
        assert!(a.windows(2).any(|w| w == ["--deny-tool", "write"]));
        assert!(!a.iter().any(|x| x == "--allow-tool"));
        assert!(no_bypass(&a));
        // JSON mode, model, resume, system file, MCP config, prompt flag.
        assert!(a.windows(2).any(|w| w == ["--output-format", "json"]));
        assert!(a.windows(2).any(|w| w == ["--model", "gpt-5-mini"]));
        // `--resume` has an optional value: always the glued `=` form.
        assert!(a.contains(&"--resume=sess-1".to_string()));
        assert!(!a.contains(&"--resume".to_string()));
        assert!(a.contains(&"--system-prompt-file".to_string()));
        assert!(a.contains(&"--additional-mcp-config".to_string()));
        assert!(a.contains(&"--no-color".to_string()));
        assert!(a.windows(2).any(|w| w == ["--prompt", "hello"]));
        // Read-only MCP server carries --read-only; the JSON lives in a
        // scratch file passed as `@<path>`, not inline on argv.
        let mcp = mcp_config(&a);
        assert!(mcp.contains("bebok_turn"));
        assert!(mcp.contains("--read-only"));
    }

    /// Reads the `--additional-mcp-config @<path>` file back.
    fn mcp_config(a: &[String]) -> String {
        let i = a
            .iter()
            .position(|x| x == "--additional-mcp-config")
            .unwrap();
        let path = a[i + 1]
            .strip_prefix('@')
            .expect("MCP config passed as @<path>");
        let raw = std::fs::read_to_string(path).unwrap();
        serde_json::from_str::<Value>(&raw).expect("valid JSON");
        raw
    }

    #[test]
    fn images_are_attached_from_the_scratch() {
        let mut req = request(false);
        // "PNG\0" and "hi" base64-encoded.
        req.blocks = vec![
            PromptBlock::Text("look".into()),
            PromptBlock::Image {
                media_type: "image/png".into(),
                data: "UE5HAA==".into(),
            },
            PromptBlock::Image {
                media_type: "image/jpeg".into(),
                data: "aGk=".into(),
            },
            PromptBlock::Image {
                media_type: "image/png".into(),
                data: "!!not base64!!".into(),
            },
        ];
        let help = format!("{FULL_HELP}  --attachment <path>               attach\n");
        let mut scratch = TurnScratch::default();
        let a = CopilotBackend
            .build_command(&spec(), &req, &CliProbe::new(help), &mut scratch)
            .unwrap()
            .1;
        let paths: Vec<&String> = a
            .windows(2)
            .filter(|w| w[0] == "--attachment")
            .map(|w| &w[1])
            .collect();
        // The undecodable one is skipped.
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with(".png"));
        assert!(paths[1].ends_with(".jpg"));
        assert_eq!(std::fs::read(paths[0]).unwrap(), b"PNG\0");
        assert_eq!(std::fs::read(paths[1]).unwrap(), b"hi");
        // Attachments precede the prompt.
        let last_attach = a.iter().rposition(|x| x == "--attachment").unwrap();
        let prompt = a.iter().position(|x| x == "--prompt").unwrap();
        assert!(last_attach < prompt);

        // Without the flag in the probe: no attachments.
        let mut scratch = TurnScratch::default();
        let a = CopilotBackend
            .build_command(
                &spec(),
                &req,
                &CliProbe::new(FULL_HELP.into()),
                &mut scratch,
            )
            .unwrap()
            .1;
        assert!(!a.iter().any(|x| x == "--attachment"));
    }

    #[test]
    fn base64_decoder_handles_padding_and_rejects_garbage() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVs\nbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("").unwrap(), b"");
        assert!(decode_base64("a").is_none());
        assert!(decode_base64("a-b_").is_none());
        assert_eq!(image_extension("IMAGE/WEBP"), "webp");
        assert_eq!(image_extension("application/x"), "bin");
    }

    #[test]
    fn session_key_comes_from_nested_session_start() {
        let mut st = CliStreamState::default();
        // Real line shape from copilot 1.0.122 / 1.0.124.
        let line = r#"{"type":"session.start","data":{"sessionId":"3f2c9a1e-7b4d-4e0a-9c55-0123456789ab","copilotVersion":"1.0.124","startTime":"2026-12-01T10:00:00.000Z"},"id":"evt-1","timestamp":"2026-12-01T10:00:00.000Z"}"#;
        assert!(matches!(
            CopilotBackend.parse_line(line, &mut st).unwrap(),
            Some(CliEvent::SessionKey(k)) if k == "3f2c9a1e-7b4d-4e0a-9c55-0123456789ab"
        ));
        // Same key again (e.g. on model change): not re-announced.
        let again = r#"{"type":"session.model_change","data":{"sessionId":"3f2c9a1e-7b4d-4e0a-9c55-0123456789ab","newModel":"gpt-5-mini"}}"#;
        assert!(CopilotBackend.parse_line(again, &mut st).unwrap().is_none());
        // A different key on model change is announced.
        let changed = r#"{"type":"session.model_change","data":{"sessionId":"other"}}"#;
        assert!(matches!(
            CopilotBackend.parse_line(changed, &mut st).unwrap(),
            Some(CliEvent::SessionKey(k)) if k == "other"
        ));
    }

    #[test]
    fn write_mode_allows_instead_of_denying_and_never_bypasses() {
        let (a, _scratch) = args_with(true, FULL_HELP);
        assert!(a.windows(2).any(|w| w == ["--allow-tool", "write"]));
        assert!(a.windows(2).any(|w| w == ["--allow-tool", "shell"]));
        assert!(!a.iter().any(|x| x == "--deny-tool"));
        assert!(no_bypass(&a));
        let mcp = mcp_config(&a);
        assert!(!mcp.contains("--read-only"));
    }

    #[test]
    fn minimal_probe_gets_the_conservative_argv() {
        let a = args(false, "");
        assert!(!a.iter().any(|x| x == "--output-format"));
        assert!(!a.iter().any(|x| x == "--model"));
        assert!(!a.iter().any(|x| x == "--deny-tool"));
        assert!(!a.iter().any(|x| x == "--additional-mcp-config"));
        assert!(!a.iter().any(|x| x == "--system-prompt-file"));
        // System prompt inlined, prompt positional.
        assert!(
            a.last()
                .map(String::as_str)
                .unwrap()
                .contains("<system_instructions>")
        );
        assert!(no_bypass(&a));
    }

    #[test]
    fn continue_flag_is_used_when_resume_is_missing() {
        let a = args(false, "  --continue\n  --deny-tool <n>\n");
        assert!(a.contains(&"--continue".to_string()));
        assert!(!a.contains(&"--resume".to_string()));
    }

    #[test]
    fn parses_jsonl_and_falls_back_to_text() {
        let mut st = CliStreamState::default();
        assert!(matches!(
            CopilotBackend
                .parse_line(r#"{"session_id":"abc"}"#, &mut st)
                .unwrap(),
            Some(CliEvent::SessionKey(k)) if k == "abc"
        ));
        assert!(matches!(
            CopilotBackend
                .parse_line(r#"{"type":"text","text":"Hi"}"#, &mut st)
                .unwrap(),
            Some(CliEvent::Text(t)) if t == "Hi"
        ));
        assert!(matches!(
            CopilotBackend
                .parse_line(r#"{"type":"tool_use","name":"Bash","input":{"command":"ls"}}"#, &mut st)
                .unwrap(),
            Some(CliEvent::ToolActivity { name, .. }) if name == "Bash"
        ));
        assert!(matches!(
            CopilotBackend
                .parse_line(r#"{"type":"usage","input_tokens":3,"output_tokens":7}"#, &mut st)
                .unwrap(),
            Some(CliEvent::Usage(u)) if u.input_tokens == 3 && u.output_tokens == 7
        ));
        // Fallback textual streaming.
        assert!(matches!(
            CopilotBackend.parse_line("plain progress line", &mut st).unwrap(),
            Some(CliEvent::Text(t)) if t == "plain progress line"
        ));
        assert!(CopilotBackend.parse_line("   ", &mut st).unwrap().is_none());
        assert!(
            CopilotBackend
                .parse_line("[1,2,3]", &mut st)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn models_come_from_help_config_with_auto_first() {
        let help = "  `logLevel`: log level.
    - \"debug\"

  `model`: AI model to use for Copilot CLI, including custom and local models.
    - \"claude-sonnet-5.5\"
    - \"gpt-5.3-codex\"
    - \"mai-code-2-flash\"

  `contextTier`: context window tier.
    - When unset, a model starts on the default tier
";
        assert_eq!(
            parse_config_models(help),
            vec![
                "auto",
                "claude-sonnet-5.5",
                "gpt-5.3-codex",
                "mai-code-2-flash"
            ]
        );
        assert!(parse_config_models("no model section here").is_empty());
        assert!(
            parse_config_models(
                "  `model`: x

  `mouse`: y"
            )
            .is_empty()
        );
        assert_eq!(CopilotBackend.default_models()[0], "auto");
        assert_eq!(CopilotBackend.models_args(), Some(&["help", "config"][..]));
    }
}
