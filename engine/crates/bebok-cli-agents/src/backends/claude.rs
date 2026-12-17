use std::path::Path;

use serde_json::{Value, json};

use crate::backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliProbe, CliRequest, CliStreamState,
    PromptBlock, ToolReadiness, TurnScratch,
};
use crate::profile::{
    ProfileFile, ProfileInput, ProfileWriter, RenderedProfile, deep_merge, read_project_layer,
    system_text, to_json_file, validate_settings,
};
use crate::spec::{CliSpec, ProfileMode, SystemPromptMode};

const DETAIL_CAP: usize = 200;

const ARGV_TEXT_BUDGET: usize = if cfg!(windows) { 6_000 } else { 100_000 };

const MUTATING_TOOLS: [&str; 3] = ["Edit", "Write", "Bash"];

const NATIVE_READ_TOOLS: [&str; 4] = ["Read", "Grep", "Glob", "LS"];

const NATIVE_WRITE_TOOLS: [&str; 8] = [
    "Bash",
    "BashOutput",
    "KillShell",
    "KillBash",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
];

fn bebok_mcp_mounted(spec: &CliSpec, probe: &CliProbe) -> bool {
    spec.bebok_mcp_active_for(true) && probe.has("--mcp-config")
}

fn turn_system(
    req_system: Option<&str>,
    project_append: Option<&str>,
    mounted: bool,
) -> Option<String> {
    let base = system_text(req_system, project_append);
    if !mounted {
        return base;
    }
    Some(match base {
        Some(text) => format!("{text}\n\n{BEBOK_TOOLS_PREFERENCE}"),
        None => BEBOK_TOOLS_PREFERENCE.to_string(),
    })
}

pub(crate) const BEBOK_TOOLS_PREFERENCE: &str = "Project files, search and shell: use ONLY the `bebok` MCP tools \
    (`mcp__bebok__read_file`, `mcp__bebok__grep`, `mcp__bebok__glob`, `mcp__bebok__list_dir`, \
    `mcp__bebok__edit_file`, `mcp__bebok__write_file`, `mcp__bebok__bash`, \
    `mcp__bebok__code_index_search`, ...); the built-in Read, Grep, Glob, LS, Edit, Write and Bash \
    tools are unavailable. To find code, call `mcp__bebok__code_index_search` FIRST (1-3 distinctive \
    words) and read only the top hits; fall back to `mcp__bebok__grep` only when the index returns \
    nothing. Never search through `mcp__bebok__bash` (`grep`, `rg`, `find`, `cat`). If a \
    `mcp__bebok__` tool is listed as deferred, load its schema first (ToolSearch with \
    `select:<name>`) before calling it.";

const WRITE_TOOLS: [&str; 9] = [
    "Bash",
    "BashOutput",
    "KillShell",
    "KillBash",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "TodoWrite",
];

/// A CLI that speaks the Claude Code dialect (`stream-json`, the same flags,
/// hooks, settings and MCP config). WorkBuddy Code (`codebuddy`) is a fork of
/// Claude Code and shares every code path; only the identity, binary names,
/// default models and config-dir env var differ.
pub(crate) struct ClaudeFamily {
    pub id: &'static str,
    pub label: &'static str,
    /// Bare program name used in argv diagnostics and error messages.
    pub cli_name: &'static str,
    pub binary_names: &'static [&'static str],
    pub env_override: &'static str,
    /// Env var that relocates the CLI's own config directory (`isolated` mode).
    pub config_dir_env: &'static str,
    pub default_models: &'static [&'static str],
    pub tui_probe: bool,
    /// Whether Bebok's appended system prompt may travel on argv
    /// (`--append-system-prompt[-file]`). `false` means a backend that lacks
    /// the file variant must carry it in the stdin payload instead, because a
    /// real system prompt does not fit Windows' command-line limit.
    pub system_prompt_on_argv: bool,
}

pub(crate) const CLAUDE: ClaudeFamily = ClaudeFamily {
    id: "claude",
    label: "Claude Code",
    cli_name: "claude",
    binary_names: &["claude"],
    env_override: "BEBOK_CLAUDE_BIN",
    config_dir_env: "CLAUDE_CONFIG_DIR",
    default_models: &["opus", "sonnet", "haiku"],
    tui_probe: true,
    system_prompt_on_argv: true,
};

pub struct ClaudeBackend;

pub(crate) fn capabilities(_family: &ClaudeFamily) -> CliCapabilities {
    CliCapabilities {
        streaming: true,
        resume: true,
        system_prompt: true,
        tool_events: true,
        usage: true,
        images: true,
        mcp: true,
        permission_hooks: true,
    }
}

pub(crate) fn bebok_tools_readiness(family: &ClaudeFamily, probe: &CliProbe) -> ToolReadiness {
    let help_answered = !probe.features().help.is_empty();
    let missing = |flag: &str| {
        let why = if help_answered {
            "its --help does not list it"
        } else {
            "its --help did not answer"
        };
        ToolReadiness::Missing(format!(
            "{} does not advertise {flag} ({why}); Bebok tools need {} with {flag}, so update {}",
            family.cli_name, family.label, family.label
        ))
    };
    if !probe.has("--mcp-config") {
        return missing("--mcp-config");
    }
    if !probe.has("--settings") {
        return missing("--settings");
    }
    let strict = if probe.has("--strict-mcp-config") {
        "listed"
    } else {
        "missing (the user's own MCP servers would load next to Bebok's)"
    };
    ToolReadiness::Ready(format!(
        "--mcp-config and --settings listed; --strict-mcp-config {strict}"
    ))
}

pub(crate) fn build_command(
    family: &ClaudeFamily,
    spec: &CliSpec,
    req: &CliRequest,
    probe: &CliProbe,
    scratch: &mut TurnScratch,
) -> Result<(String, Vec<String>), CliError> {
    let stdin_input = supports_stream_input(probe);

    let mut args: Vec<String> = vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
    ];

    if stdin_input {
        args.push("--input-format".to_string());
        args.push("stream-json".to_string());
    }
    if probe.has("--include-partial-messages") {
        args.push("--include-partial-messages".to_string());
    }

    if let Some(model) = non_empty(req.model.as_deref()) {
        args.push("--model".to_string());
        args.push(model.to_string());
    }

    let mut argv_bytes = 0usize;
    let project_append = read_project_layer(&req.cwd, family.id, "system.append.md")?;
    let bebok_mcp = bebok_mcp_mounted(spec, probe);
    let system = turn_system(req.system.as_deref(), project_append.as_deref(), bebok_mcp);
    let profile_owns_system = system_file_flag(family, spec, probe)?.is_some();
    let system_via_stdin =
        !profile_owns_system && !family.system_prompt_on_argv && supports_stream_input(probe);
    if capabilities(family).system_prompt
        && !profile_owns_system
        && !system_via_stdin
        && let Some(system) = system.as_deref()
    {
        if supports_system_prompt_file(probe) {
            let path = scratch.write_file("system-prompt.txt", system)?;
            args.push("--append-system-prompt-file".to_string());
            args.push(path.to_string_lossy().into_owned());
        } else {
            argv_bytes += system.len();
            args.push("--append-system-prompt".to_string());
            args.push(system.to_string());
        }
    }

    if let Some(turns) = req.max_turns {
        args.push("--max-turns".to_string());
        args.push(turns.to_string());
    }

    if let Some(key) = non_empty(req.resume_key.as_deref())
        && probe.has("--resume")
    {
        args.push("--resume".to_string());
        args.push(key.to_string());
    }

    // SECURITY. A CLI edits files without going through Bebok's permission
    if req.write {
        args.push("--permission-mode".to_string());
        args.push("acceptEdits".to_string());
        args.push("--allowedTools".to_string());
        if bebok_mcp {
            args.push(BEBOK_MCP_ALLOW.to_string());
            args.push("TodoWrite".to_string());
        } else {
            args.extend(WRITE_TOOLS.iter().map(|t| (*t).to_string()));
        }
    } else {
        args.push("--permission-mode".to_string());
        args.push("plan".to_string());
        if bebok_mcp {
            args.push("--allowedTools".to_string());
            args.push(BEBOK_MCP_ALLOW.to_string());
        }
        args.push("--disallowedTools".to_string());
        args.extend(MUTATING_TOOLS.iter().map(|t| (*t).to_string()));
        if bebok_mcp {
            args.extend(NATIVE_READ_TOOLS.iter().map(|t| (*t).to_string()));
        }
    }
    if req.write && bebok_mcp {
        args.push("--disallowedTools".to_string());
        args.extend(NATIVE_READ_TOOLS.iter().map(|t| (*t).to_string()));
        args.extend(NATIVE_WRITE_TOOLS.iter().map(|t| (*t).to_string()));
    }

    args.extend(spec.args.iter().cloned());

    if !stdin_input {
        argv_bytes += req.prompt.len();
    }
    if argv_bytes > ARGV_TEXT_BUDGET {
        let reason = if stdin_input {
            format!(
                "the system prompt is too large, and the installed {} has no --append-system-prompt-file",
                family.cli_name
            )
        } else {
            format!(
                "the installed {} does not accept --input-format stream-json, so the transcript has to go on the command line",
                family.cli_name
            )
        };
        return Err(CliError::Config(format!(
            "{argv_bytes} bytes of prompt do not fit on the command line (limit {ARGV_TEXT_BUDGET}): {reason}"
        )));
    }

    if !stdin_input {
        args.push("--".to_string());
        args.push(req.prompt.clone());
    }

    Ok((family.cli_name.to_string(), args))
}

pub(crate) fn parse_line(
    family: &ClaudeFamily,
    line: &str,
    st: &mut CliStreamState,
) -> Result<Option<CliEvent>, CliError> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }

    let value: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            tracing::debug!(error = %err, cli = family.cli_name, "skipping non-JSON stdout line");
            return Ok(None);
        }
    };
    if value.as_object().is_none() {
        tracing::debug!(cli = family.cli_name, "skipping non-object stdout line");
        return Ok(None);
    }

    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();

    match kind {
        "system" => {
            let subtype = value
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if subtype != "init" {
                tracing::debug!(subtype, cli = family.cli_name, "ignoring system event");
                return Ok(None);
            }
            let Some(session_id) = non_empty(value.get("session_id").and_then(Value::as_str))
            else {
                tracing::debug!(cli = family.cli_name, "init event without session_id");
                return Ok(None);
            };
            st.session_key = Some(session_id.to_string());
            Ok(Some(CliEvent::SessionKey(session_id.to_string())))
        }

        "assistant" => Ok(assistant_event(&value, st)),

        "stream_event" => Ok(stream_event(&value, st)),

        "user" => {
            if let Some(arr) = value.pointer("/message/content").and_then(Value::as_array) {
                for block in arr {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    if let Some(tid) = block.get("tool_use_id").and_then(Value::as_str)
                        && let Some((name, input)) = st.pending_tools.remove(tid)
                    {
                        let output = tool_result_block_text(block);
                        let is_error = block
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        return Ok(Some(CliEvent::ExternalTool {
                            id: tid.to_string(),
                            name,
                            input,
                            output,
                            is_error,
                        }));
                    }
                }
            }
            let detail = tool_result_text(value.pointer("/message/content"));
            if detail.is_empty() {
                return Ok(None);
            }
            Ok(Some(CliEvent::ToolActivity {
                name: "tool_result".to_string(),
                detail,
            }))
        }

        "result" => {
            if let Some(session_id) = non_empty(value.get("session_id").and_then(Value::as_str)) {
                st.session_key = Some(session_id.to_string());
            }
            let usage = value.get("usage");
            let number = |key: &str| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);

            let denied = permission_denials(&value);
            if !denied.is_empty() {
                st.pending.push_back(CliEvent::Thinking(format!(
                    "⚠ CLI agent could not run: {}",
                    denied.join(", ")
                )));
            }
            st.failure = run_failure(family, &value);

            Ok(Some(CliEvent::Usage(bebok_llm::Usage {
                input_tokens: number("input_tokens").unwrap_or(0),
                output_tokens: number("output_tokens").unwrap_or(0),
                cost: value.get("total_cost_usd").and_then(Value::as_f64),
                cache_read_input_tokens: number("cache_read_input_tokens"),
                cache_creation_input_tokens: number("cache_creation_input_tokens"),
                context_tokens: st.context_tokens,
            })))
        }

        other => {
            tracing::debug!(
                kind = other,
                cli = family.cli_name,
                "ignoring unknown event type"
            );
            Ok(None)
        }
    }
}

impl CliBackend for ClaudeBackend {
    fn id(&self) -> &'static str {
        CLAUDE.id
    }

    fn label(&self) -> &'static str {
        CLAUDE.label
    }

    fn capabilities(&self) -> CliCapabilities {
        capabilities(&CLAUDE)
    }

    fn default_models(&self) -> Vec<String> {
        CLAUDE
            .default_models
            .iter()
            .map(|m| (*m).to_string())
            .collect()
    }

    fn binary_names(&self) -> &'static [&'static str] {
        CLAUDE.binary_names
    }

    #[cfg(not(target_os = "android"))]
    fn tui_model_probe(&self) -> Option<crate::tui_probe::TuiModelProbe> {
        CLAUDE.tui_probe.then(|| crate::tui_probe::TuiModelProbe {
            parse: Some(crate::tui_probe::screens::parse_model_picker),
            ..crate::tui_probe::TuiModelProbe::claude()
        })
    }

    fn env_override(&self) -> &'static str {
        CLAUDE.env_override
    }

    fn profile_writer(&self) -> Option<&dyn ProfileWriter> {
        Some(self)
    }

    fn resume_flag_available(&self, probe: &CliProbe) -> bool {
        probe.has("--resume")
    }

    fn bebok_tools_readiness(&self, probe: &CliProbe) -> ToolReadiness {
        bebok_tools_readiness(&CLAUDE, probe)
    }

    fn build_command(
        &self,
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError> {
        build_command(&CLAUDE, spec, req, probe, scratch)
    }

    fn stdin_payload(&self, req: &CliRequest, probe: &CliProbe) -> Option<Vec<u8>> {
        if !supports_stream_input(probe) {
            return None;
        }
        let content: Vec<Value> = if req.blocks.is_empty() {
            vec![json!({ "type": "text", "text": req.prompt })]
        } else {
            req.blocks.iter().map(prompt_block_json).collect()
        };
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": content },
        });
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        Some(line)
    }

    fn live_message(&self, text: &str, probe: &CliProbe) -> Option<Vec<u8>> {
        if !supports_stream_input(probe) {
            return None;
        }
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        });
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        Some(line)
    }

    fn is_turn_end(&self, ev: &CliEvent) -> bool {
        matches!(ev, CliEvent::Usage(_))
    }

    fn supports_persistent(&self, probe: &CliProbe) -> bool {
        supports_stream_input(probe)
    }

    fn interrupt_message(&self, probe: &CliProbe) -> Option<Vec<u8>> {
        if !supports_stream_input(probe) {
            return None;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let message = json!({
            "type": "control_request",
            "request_id": format!("bebok-interrupt-{id}"),
            "request": { "subtype": "interrupt" },
        });
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        Some(line)
    }

    fn catalog_model(&self, cli_model: &str, init_model: Option<&str>) -> Option<String> {
        let catalog = bebok_llm::ModelCatalog::global();
        let known: Vec<String> = catalog.provider_models("anthropic");

        for candidate in [non_empty(init_model), non_empty(Some(cli_model))]
            .into_iter()
            .flatten()
        {
            if known
                .iter()
                .any(|name| name.eq_ignore_ascii_case(candidate))
            {
                return Some(format!("anthropic/{candidate}"));
            }
        }

        let alias = non_empty(Some(cli_model))?.to_ascii_lowercase();
        if !matches!(alias.as_str(), "opus" | "sonnet" | "haiku") {
            return None;
        }
        let family = format!("claude-{alias}");
        known
            .iter()
            .filter(|name| name.starts_with(&family))
            .max()
            .map(|name| format!("anthropic/{name}"))
    }

    fn log_line(&self, line: &str) -> bool {
        !line.trim_start().starts_with(r#"{"type":"stream_event""#)
    }

    fn parse_line(
        &self,
        line: &str,
        st: &mut CliStreamState,
    ) -> Result<Option<CliEvent>, CliError> {
        parse_line(&CLAUDE, line, st)
    }
}

fn assistant_event(value: &Value, st: &mut CliStreamState) -> Option<CliEvent> {
    let message = value.get("message")?;
    if let Some(tokens) = message.get("usage").and_then(prompt_tokens) {
        st.context_tokens = Some(tokens);
    }

    let content = message.get("content").and_then(Value::as_array)?;
    let streamed: Vec<String> = match message.get("id").and_then(Value::as_str) {
        Some(id) if st.message_id.as_deref() == Some(id) => st
            .streamed
            .iter()
            .cloned()
            .chain(
                st.block
                    .as_deref()
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .map(str::to_string),
            )
            .collect(),
        _ => Vec::new(),
    };
    let blocks: Vec<&Value> = content
        .iter()
        .filter(|block| !already_streamed(block, &streamed))
        .collect();

    let text = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .find_map(|b| non_empty(b.get("text").and_then(Value::as_str)));

    let thinking = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("thinking"))
        .find_map(|b| non_empty(b.get("thinking").and_then(Value::as_str)));

    for block in content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
    {
        if let Some(id) = block.get("id").and_then(Value::as_str) {
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let input = block.get("input").cloned().unwrap_or(Value::Null);
            st.pending_tools.insert(id.to_string(), (name, input));
        }
    }
    let mut tools = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"));
    let first_tool = tools.next().map(|block| tool_activity(block));
    for block in tools {
        st.pending.push_back(tool_activity(block));
    }

    if let Some(text) = text {
        if let Some(tool) = first_tool {
            st.pending.push_front(tool);
        }
        return Some(CliEvent::Text(text.to_string()));
    }
    if let Some(thinking) = thinking {
        if let Some(tool) = first_tool {
            st.pending.push_front(tool);
        }
        return Some(CliEvent::Thinking(thinking.to_string()));
    }
    first_tool
}

fn tool_activity(block: &Value) -> CliEvent {
    let name = block
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_string();
    let detail = tool_detail(&name, block.get("input"));
    CliEvent::ToolActivity { name, detail }
}

fn tool_detail(name: &str, input: Option<&Value>) -> String {
    let Some(input) = input else {
        return String::new();
    };

    let preferred = match name {
        "Bash" | "BashOutput" => "command",
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => "file_path",
        "Grep" | "Glob" => "pattern",
        "WebFetch" => "url",
        "Task" | "spawn_subagent" => "description",
        _ => "",
    };

    if !preferred.is_empty()
        && let Some(text) = non_empty(input.get(preferred).and_then(Value::as_str))
    {
        return truncate(text);
    }

    truncate(&input.to_string())
}

fn tool_result_block_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(t)) => truncate(t),
        Some(Value::Array(inner)) => {
            let parts: Vec<&str> = inner
                .iter()
                .filter_map(|i| i.get("text").and_then(Value::as_str))
                .collect();
            truncate(&parts.join("\n"))
        }
        _ => String::new(),
    }
}

fn tool_result_text(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };

    match content {
        Value::String(text) => truncate(text),
        Value::Array(blocks) => {
            let mut parts: Vec<&str> = Vec::new();
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                match block.get("content") {
                    Some(Value::String(text)) => parts.push(text.as_str()),
                    Some(Value::Array(inner)) => {
                        for item in inner {
                            if let Some(text) = item.get("text").and_then(Value::as_str) {
                                parts.push(text);
                            }
                        }
                    }
                    _ => {}
                }
            }
            truncate(&parts.join("\n"))
        }
        _ => String::new(),
    }
}

fn stream_event(value: &Value, st: &mut CliStreamState) -> Option<CliEvent> {
    let event = value.get("event")?;
    match event.get("type").and_then(Value::as_str)? {
        "message_start" => {
            st.message_id = event
                .pointer("/message/id")
                .and_then(Value::as_str)
                .map(str::to_string);
            st.streamed.clear();
            st.block = None;
            None
        }
        "content_block_start" => {
            let kind = event.pointer("/content_block/type").and_then(Value::as_str);
            st.block = matches!(kind, Some("text" | "thinking")).then(String::new);
            None
        }
        "content_block_delta" => {
            let delta = event.get("delta")?;
            let (text, thinking) = match delta.get("type").and_then(Value::as_str)? {
                "text_delta" => (delta.get("text").and_then(Value::as_str)?, false),
                "thinking_delta" => (delta.get("thinking").and_then(Value::as_str)?, true),
                _ => return None,
            };
            if text.is_empty() {
                return None;
            }
            if let Some(block) = st.block.as_mut() {
                block.push_str(text);
            }
            Some(if thinking {
                CliEvent::Thinking(text.to_string())
            } else {
                CliEvent::Text(text.to_string())
            })
        }
        "content_block_stop" => {
            if let Some(block) = st.block.take() {
                let block = block.trim();
                if !block.is_empty() {
                    st.streamed.push(block.to_string());
                }
            }
            None
        }
        _ => None,
    }
}

fn already_streamed(block: &Value, streamed: &[String]) -> bool {
    let text = match block.get("type").and_then(Value::as_str) {
        Some("text") => block.get("text").and_then(Value::as_str),
        Some("thinking") => block.get("thinking").and_then(Value::as_str),
        _ => None,
    };
    text.is_some_and(|text| streamed.iter().any(|shown| shown == text.trim()))
}

fn prompt_tokens(usage: &Value) -> Option<u64> {
    let input = usage.get("input_tokens").and_then(Value::as_u64)?;
    let cached = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    Some(input + cached("cache_read_input_tokens") + cached("cache_creation_input_tokens"))
}

pub(crate) fn prompt_block_json(block: &PromptBlock) -> Value {
    match block {
        PromptBlock::Text(text) => json!({ "type": "text", "text": text }),
        PromptBlock::Image { media_type, data } => json!({
            "type": "image",
            "source": { "type": "base64", "media_type": media_type, "data": data },
        }),
    }
}

pub(crate) fn supports_stream_input(probe: &CliProbe) -> bool {
    probe.has("--input-format") && probe.mentions_ci("stream-json")
}

/// Whether the managed profile carries the system prompt as a file
/// (`--append-system-prompt-file` / `--system-prompt-file`).
pub(crate) fn profile_owns_system(
    family: &ClaudeFamily,
    spec: &CliSpec,
    probe: &CliProbe,
) -> Result<bool, CliError> {
    Ok(system_file_flag(family, spec, probe)?.is_some())
}

/// The exact system prompt text a turn should append: the request's prompt
/// plus the project layer and, when the Bebok MCP bridge is mounted, the tool
/// preference. Mirrors what `build_command` would put on argv.
pub(crate) fn appended_system(
    family: &ClaudeFamily,
    spec: &CliSpec,
    req: &CliRequest,
    probe: &CliProbe,
) -> Result<Option<String>, CliError> {
    let project_append = read_project_layer(&req.cwd, family.id, "system.append.md")?;
    let bebok_mcp = bebok_mcp_mounted(spec, probe);
    Ok(turn_system(
        req.system.as_deref(),
        project_append.as_deref(),
        bebok_mcp,
    ))
}

fn supports_system_prompt_file(probe: &CliProbe) -> bool {
    probe.mentions("--append-system-prompt-file") || probe.mentions("--append-system-prompt[-file]")
}

fn supports_replace_file(probe: &CliProbe) -> bool {
    probe.has("--system-prompt-file") || probe.mentions("--system-prompt[-file]")
}

fn system_file_flag(
    family: &ClaudeFamily,
    spec: &CliSpec,
    probe: &CliProbe,
) -> Result<Option<&'static str>, CliError> {
    if spec.profile == ProfileMode::User {
        return Ok(None);
    }
    match spec.system_prompt_mode {
        SystemPromptMode::Append => {
            Ok(supports_system_prompt_file(probe).then_some("--append-system-prompt-file"))
        }
        SystemPromptMode::Replace if supports_replace_file(probe) => {
            Ok(Some("--system-prompt-file"))
        }
        SystemPromptMode::Replace => Err(CliError::Config(format!(
            "extra.system_prompt_mode = \"replace\" needs a {} that accepts --system-prompt-file; \
             this one does not (use \"append\")",
            family.cli_name
        ))),
    }
}

fn hook_settings() -> Value {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "bebok-server".to_string());
    let command = |event: &str| format!("\"{exe}\" cli-hook {event}");
    let entry = |event: &str, timeout: u32| {
        json!([{
            "matcher": "*",
            "hooks": [{ "type": "command", "command": command(event), "timeout": timeout }],
        }])
    };
    json!({
        "PreToolUse": entry("pre", 600),
        "PostToolUse": entry("post", 60),
        "Stop": [{
            "hooks": [{ "type": "command", "command": command("stop"), "timeout": 60 }],
        }],
    })
}

const BEBOK_MCP_SERVER: &str = "bebok";

const BEBOK_MCP_ALLOW: &str = "mcp__bebok";

pub(crate) fn bebok_mcp_server(project: &Path, write: bool) -> Value {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "bebok-server".to_string());
    let mut args = vec![
        "mcp".to_string(),
        "--project".to_string(),
        project.display().to_string(),
    ];
    if !write {
        args.push("--read-only".to_string());
    }
    json!({ "type": "stdio", "command": exe, "args": args })
}

fn managed_base(write: bool, bebok_mcp: bool) -> Value {
    let (default_mode, allow, deny) = match (write, bebok_mcp) {
        (true, false) => ("acceptEdits", json!(WRITE_TOOLS), json!([])),
        (true, true) => (
            "acceptEdits",
            json!([BEBOK_MCP_ALLOW, "TodoWrite"]),
            json!(
                NATIVE_READ_TOOLS
                    .iter()
                    .chain(NATIVE_WRITE_TOOLS.iter())
                    .collect::<Vec<_>>()
            ),
        ),
        (false, false) => ("plan", json!([]), json!(MUTATING_TOOLS)),
        (false, true) => (
            "plan",
            json!([BEBOK_MCP_ALLOW]),
            json!(
                MUTATING_TOOLS
                    .iter()
                    .chain(NATIVE_READ_TOOLS.iter())
                    .collect::<Vec<_>>()
            ),
        ),
    };
    json!({
        "permissions": { "defaultMode": default_mode, "allow": allow, "deny": deny },
        "includeCoAuthoredBy": false,
        "env": {
            "DISABLE_AUTOUPDATER": "1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "DISABLE_TELEMETRY": "1",
        },
        "hooks": hook_settings(),
    })
}

fn parse_settings_layer(text: &str, path: &Path) -> Result<Value, CliError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|e| CliError::Config(format!("{}: not valid JSON ({e})", path.display())))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(CliError::Config(format!(
            "{}: must contain a JSON object",
            path.display()
        )))
    }
}

fn abs_path(dir: &Path, name: &str) -> String {
    dir.join(name).display().to_string()
}

impl ProfileWriter for ClaudeBackend {
    fn render(&self, input: &ProfileInput<'_>) -> Result<RenderedProfile, CliError> {
        render_profile(&CLAUDE, input)
    }
}

pub(crate) fn render_profile(
    family: &ClaudeFamily,
    input: &ProfileInput<'_>,
) -> Result<RenderedProfile, CliError> {
    let ProfileInput {
        spec,
        req,
        probe,
        dir,
    } = *input;
    let project = req.cwd.as_path();
    let mut out = RenderedProfile {
        version: probe.features().version.clone(),
        ..RenderedProfile::default()
    };

    let base = match spec.profile {
        ProfileMode::User => json!({}),
        ProfileMode::Bebok | ProfileMode::Isolated => {
            managed_base(req.write, bebok_mcp_mounted(spec, probe))
        }
    };
    let mut settings = base.clone();
    if let Some(overrides) = &spec.profile_overrides {
        deep_merge(&mut settings, overrides);
    }
    if let Some(text) = read_project_layer(project, family.id, "settings.json")? {
        let path = crate::profile::project_layer_path(project, family.id, "settings.json");
        deep_merge(&mut settings, &parse_settings_layer(&text, &path)?);
    }
    validate_settings(&base, &settings)?;

    let managed = spec.profile != ProfileMode::User;
    if !managed && settings == json!({}) {
        return Ok(out);
    }
    if !probe.has("--settings") {
        let why = if probe.features().help.is_empty() {
            "its --help did not answer, so the feature probe is empty"
        } else {
            "its --help does not list it"
        };
        return Err(CliError::Config(format!(
            "the CLI profile needs {}'s --settings, and {why}; \
             update {} or set extra.profile to \"user\"",
            family.cli_name, family.cli_name
        )));
    }

    out.files.push(ProfileFile {
        name: "settings.json".into(),
        contents: to_json_file(&settings)?,
    });
    out.args.push("--settings".into());
    out.args.push(abs_path(dir, "settings.json"));
    out.flags.push("--settings".into());

    if !managed {
        return Ok(out);
    }

    if spec.profile == ProfileMode::Bebok && probe.has("--setting-sources") {
        out.args.push("--setting-sources".into());
        out.args.push("user".into());
        out.flags.push("--setting-sources".into());
    }

    if probe.has("--mcp-config") {
        let servers = if spec.bebok_mcp_active_for(true) {
            json!({ BEBOK_MCP_SERVER: bebok_mcp_server(project, req.write) })
        } else {
            json!({})
        };
        out.files.push(ProfileFile {
            name: "mcp.json".into(),
            contents: to_json_file(&json!({ "mcpServers": servers }))?,
        });
        out.args.push("--mcp-config".into());
        out.args.push(abs_path(dir, "mcp.json"));
        out.flags.push("--mcp-config".into());
        if probe.has("--strict-mcp-config") {
            out.args.push("--strict-mcp-config".into());
            out.flags.push("--strict-mcp-config".into());
        }
    }

    if let Some(flag) = system_file_flag(family, spec, probe)?
        && let Some(text) = turn_system(
            req.system.as_deref(),
            read_project_layer(project, family.id, "system.append.md")?.as_deref(),
            bebok_mcp_mounted(spec, probe),
        )
    {
        out.files.push(ProfileFile {
            name: "system.md".into(),
            contents: format!("{text}\n"),
        });
        out.args.push(flag.into());
        out.args.push(abs_path(dir, "system.md"));
        out.flags.push(flag.into());
    }

    if spec.profile == ProfileMode::Isolated {
        out.env
            .push((family.config_dir_env.into(), dir.display().to_string()));
    }
    Ok(out)
}

fn permission_denials(value: &Value) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let denials = value.get("permission_denials").and_then(Value::as_array);
    for denial in denials.into_iter().flatten() {
        if let Some(name) = denial.get("tool_name").and_then(Value::as_str)
            && !names.iter().any(|known| known == name)
        {
            names.push(name.to_string());
        }
    }
    names
}

fn run_failure(family: &ClaudeFamily, value: &Value) -> Option<String> {
    let subtype = value
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let is_error = value
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !is_error && !subtype.starts_with("error") {
        return None;
    }
    if subtype == "error_max_turns" {
        return Some(format!(
            "{} stopped after reaching the turn limit (raise extra.max_turns in the CLI provider settings)",
            family.label
        ));
    }
    Some(
        match non_empty(value.get("result").and_then(Value::as_str)) {
            Some(text) => text.to_string(),
            None => {
                let errors = value
                    .get("errors")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                match errors {
                    Some(text) => text,
                    None if subtype.is_empty() => format!("{} reported an error", family.label),
                    None => format!("{} reported an error ({subtype})", family.label),
                }
            }
        },
    )
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn truncate(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= DETAIL_CAP {
        return text.to_string();
    }
    let mut out: String = text.chars().take(DETAIL_CAP).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{CliMode, ProfileDir};
    use std::path::PathBuf;
    use std::time::Duration;

    const ASSISTANT_BASH_LINE: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"cargo test --workspace","description":"run tests"},"caller":{"type":"direct"}}]},"session_id":"733f80f1","uuid":"d7e2c547"}"#;

    const USER_TOOL_RESULT_LINE: &str = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_2","type":"tool_result","content":"1\thello\n2\t"}]},"parent_tool_use_id":null,"session_id":"733f80f1","uuid":"0f40f32c"}"#;

    const USER_TOOL_RESULT_BLOCKS_LINE: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_3","content":[{"type":"text","text":"line one"},{"type":"text","text":"line two"}]}]},"session_id":"733f80f1"}"#;

    const RESULT_LINE: &str = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":2371,"num_turns":1,"result":"hi","session_id":"733f80f1-74ea-40ee-8ac9-f23edffb6c82","total_cost_usd":0.21992,"usage":{"input_tokens":2,"cache_creation_input_tokens":21981,"cache_read_input_tokens":7,"output_tokens":4,"server_tool_use":{"web_search_requests":0}},"modelUsage":{"claude-opus-5":{"inputTokens":2,"outputTokens":4}}}"#;

    const RATE_LIMIT_LINE: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour"},"uuid":"47370b31","session_id":"733f80f1"}"#;

    fn spec_with(args: &[&str]) -> CliSpec {
        CliSpec {
            backend: "claude".to_string(),
            command: None,
            args: args.iter().map(|a| (*a).to_string()).collect(),
            mode: CliMode::Agent,
            allow_write: false,
            timeout_secs: 900,
            max_turns: None,
            profile: Default::default(),
            profile_overrides: None,
            system_prompt_mode: Default::default(),
            bebok_tools: false,
        }
    }

    fn request() -> CliRequest {
        CliRequest {
            prompt: "explain the store module".to_string(),
            blocks: vec![PromptBlock::Text("explain the store module".to_string())],
            system: None,
            model: None,
            cwd: PathBuf::from("/tmp/p"),
            resume_key: None,
            write: false,
            max_turns: None,
            timeout: Duration::from_secs(120),
            extra_env: Vec::new(),
        }
    }

    fn args_of(spec: &CliSpec, req: &CliRequest) -> Vec<String> {
        args_with(spec, req, &CliProbe::default())
    }

    fn probe_with(flags: &[&str]) -> CliProbe {
        let mut help = String::from("Usage: claude [options]\n");
        for flag in flags {
            match *flag {
                "stream-input" => help.push_str(
                    "  --input-format <format>  Input format (only works with --print):\n\
                     \"text\" (default), or \"stream-json\" (choices: \"text\", \"stream-json\")\n",
                ),
                "partial" => {
                    help.push_str("  --include-partial-messages  Include partial message chunks\n")
                }
                "system-file" => help.push_str(
                    "  via: --system-prompt[-file], --append-system-prompt[-file], --add-dir\n",
                ),
                other => help.push_str(&format!("  {other}\n")),
            }
        }
        CliProbe::new(help)
    }

    fn args_with(spec: &CliSpec, req: &CliRequest, probe: &CliProbe) -> Vec<String> {
        let mut scratch = TurnScratch::default();
        let (program, args) = ClaudeBackend
            .build_command(spec, req, probe, &mut scratch)
            .expect("command builds");
        assert_eq!(program, "claude");
        args
    }

    fn position(args: &[String], needle: &str) -> usize {
        args.iter()
            .position(|a| a == needle)
            .unwrap_or_else(|| panic!("missing {needle} in {args:?}"))
    }

    #[test]
    fn read_only_command_denies_mutating_tools() {
        let args = args_of(&spec_with(&[]), &request());

        assert_eq!(
            &args[..4],
            ["-p", "--output-format", "stream-json", "--verbose"]
        );

        let mode = position(&args, "--permission-mode");
        assert_eq!(args[mode + 1], "plan");

        let denied = position(&args, "--disallowedTools");
        assert_eq!(&args[denied + 1..denied + 4], ["Edit", "Write", "Bash"]);

        assert!(args.iter().all(|a| a != "bypassPermissions"));
        assert!(args.iter().all(|a| a != "--dangerously-skip-permissions"));
    }

    #[test]
    fn write_mode_accepts_edits_and_never_bypasses_permissions() {
        let mut req = request();
        req.write = true;
        let args = args_of(&spec_with(&[]), &req);

        let mode = position(&args, "--permission-mode");
        assert_eq!(args[mode + 1], "acceptEdits");
        assert!(!args.iter().any(|a| a == "--disallowedTools"));
        assert!(args.iter().all(|a| a != "plan"));
        assert!(args.iter().all(|a| a != "bypassPermissions"));
        assert!(args.iter().all(|a| a != "--dangerously-skip-permissions"));
    }

    #[test]
    fn write_mode_pre_grants_shell_tools_so_bash_actually_runs() {
        let mut req = request();
        req.write = true;
        let args = args_of(&spec_with(&[]), &req);

        let allowed = position(&args, "--allowedTools");
        let granted = &args[allowed + 1..];
        assert!(
            granted.iter().any(|t| t == "Bash"),
            "Bash must be pre-granted in write mode: {args:?}"
        );
        assert!(granted.iter().any(|t| t == "Edit"));
        assert!(granted.iter().any(|t| t == "Write"));

        let sep = position(&args, "--");
        assert!(allowed < sep, "allowedTools must come before `--`");
        assert_eq!(args.last().unwrap(), "explain the store module");
    }

    #[test]
    fn model_system_turns_resume_and_extra_args_come_before_prompt() {
        let mut req = request();
        req.model = Some("sonnet".to_string());
        req.system = Some("be terse".to_string());
        req.max_turns = Some(7);
        req.resume_key = Some("abc-123".to_string());
        let spec = spec_with(&["--add-dir", "/tmp/other"]);
        let probe = probe_with(&["--resume"]);

        let args = args_with(&spec, &req, &probe);

        assert_eq!(args[position(&args, "--model") + 1], "sonnet");
        assert_eq!(
            args[position(&args, "--append-system-prompt") + 1],
            "be terse"
        );
        assert_eq!(args[position(&args, "--max-turns") + 1], "7");
        assert_eq!(args[position(&args, "--resume") + 1], "abc-123");

        let extra = position(&args, "--add-dir");
        assert_eq!(args[extra + 1], "/tmp/other");
        assert!(extra < args.len() - 2);

        assert_eq!(args.last().unwrap(), "explain the store module");
        assert_eq!(args[args.len() - 2], "--");
    }

    #[test]
    fn tool_use_never_becomes_a_bebok_tool_call() {
        let mut st = CliStreamState::default();
        let event = ClaudeBackend
            .parse_line(ASSISTANT_BASH_LINE, &mut st)
            .unwrap();
        assert!(matches!(event, Some(CliEvent::ToolActivity { .. })));
    }

    #[test]
    fn parallel_tool_calls_in_one_message_are_all_shown() {
        let mut st = CliStreamState::default();
        let line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"spawn_subagent","input":{"description":"one"}},{"type":"tool_use","id":"b","name":"spawn_subagent","input":{"description":"two"}}]}}"#;
        let first = ClaudeBackend.parse_line(line, &mut st).unwrap();
        assert!(
            matches!(first, Some(CliEvent::ToolActivity { detail, .. }) if detail.contains("one"))
        );
        let second = st.pending.pop_front();
        assert!(
            matches!(second, Some(CliEvent::ToolActivity { detail, .. }) if detail.contains("two"))
        );
    }

    #[test]
    fn user_tool_result_line_emits_tool_activity() {
        let mut st = CliStreamState::default();
        match ClaudeBackend
            .parse_line(USER_TOOL_RESULT_LINE, &mut st)
            .unwrap()
        {
            Some(CliEvent::ToolActivity { name, detail }) => {
                assert_eq!(name, "tool_result");
                assert_eq!(detail, "1\thello\n2");
            }
            other => panic!("expected ToolActivity, got {other:?}"),
        }

        match ClaudeBackend
            .parse_line(USER_TOOL_RESULT_BLOCKS_LINE, &mut st)
            .unwrap()
        {
            Some(CliEvent::ToolActivity { detail, .. }) => {
                assert_eq!(detail, "line one\nline two")
            }
            other => panic!("expected ToolActivity, got {other:?}"),
        }
    }

    #[test]
    fn result_line_emits_usage_with_cache_and_cost() {
        let mut st = CliStreamState::default();
        match ClaudeBackend.parse_line(RESULT_LINE, &mut st).unwrap() {
            Some(CliEvent::Usage(usage)) => {
                assert_eq!(usage.input_tokens, 2);
                assert_eq!(usage.output_tokens, 4);
                assert_eq!(usage.cost, Some(0.21992));
                assert_eq!(usage.cache_read_input_tokens, Some(7));
                assert_eq!(usage.cache_creation_input_tokens, Some(21981));
            }
            other => panic!("expected Usage, got {other:?}"),
        }
        assert_eq!(
            st.session_key.as_deref(),
            Some("733f80f1-74ea-40ee-8ac9-f23edffb6c82")
        );
    }

    #[test]
    fn unknown_event_types_and_garbage_are_ignored() {
        let mut st = CliStreamState::default();

        assert!(
            ClaudeBackend
                .parse_line(RATE_LIMIT_LINE, &mut st)
                .unwrap()
                .is_none()
        );
        assert!(
            ClaudeBackend
                .parse_line(
                    r#"{"type":"stream_event","event":{"type":"ping"}}"#,
                    &mut st
                )
                .unwrap()
                .is_none()
        );
        assert!(
            ClaudeBackend
                .parse_line("Warning: something happened", &mut st)
                .unwrap()
                .is_none()
        );
        assert!(
            ClaudeBackend
                .parse_line("[1,2,3]", &mut st)
                .unwrap()
                .is_none()
        );
        assert!(ClaudeBackend.parse_line("   ", &mut st).unwrap().is_none());
        assert!(
            ClaudeBackend
                .parse_line(r#"{"type":"assistant","#, &mut st)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn half_formed_events_do_not_panic() {
        let mut st = CliStreamState::default();

        assert!(
            ClaudeBackend
                .parse_line(r#"{"type":"system","subtype":"init"}"#, &mut st)
                .unwrap()
                .is_none()
        );
        assert!(
            ClaudeBackend
                .parse_line(r#"{"type":"assistant","message":{}}"#, &mut st)
                .unwrap()
                .is_none()
        );
        assert!(
            ClaudeBackend
                .parse_line(
                    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"  "}]}}"#,
                    &mut st
                )
                .unwrap()
                .is_none()
        );
        match ClaudeBackend
            .parse_line(r#"{"type":"result","subtype":"error_max_turns"}"#, &mut st)
            .unwrap()
        {
            Some(CliEvent::Usage(usage)) => {
                assert_eq!(usage.input_tokens, 0);
                assert_eq!(usage.cost, None);
            }
            other => panic!("expected Usage, got {other:?}"),
        }
    }

    #[test]
    fn unknown_tool_falls_back_to_compact_input() {
        let mut st = CliStreamState::default();
        let long = "x".repeat(400);
        let line = format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"SomeNewTool","input":{{"blob":"{long}"}}}}]}}}}"#
        );
        match ClaudeBackend.parse_line(&line, &mut st).unwrap() {
            Some(CliEvent::ToolActivity { name, detail }) => {
                assert_eq!(name, "SomeNewTool");
                assert!(detail.starts_with("{\"blob\":\"xxx"));
                assert!(detail.len() <= DETAIL_CAP + 3);
            }
            other => panic!("expected ToolActivity, got {other:?}"),
        }
    }

    #[test]
    fn stream_input_keeps_the_transcript_off_the_command_line() {
        let probe = probe_with(&["stream-input"]);
        let mut req = request();
        req.system = Some("be terse".to_string());
        let args = args_with(&spec_with(&[]), &req, &probe);

        assert_eq!(args[position(&args, "--input-format") + 1], "stream-json");
        assert!(
            !args.iter().any(|a| a.contains("explain the store module")),
            "prompt leaked into argv: {args:?}"
        );
        assert!(!args.iter().any(|a| a == "--"), "{args:?}");
        assert_eq!(
            args[position(&args, "--append-system-prompt") + 1],
            "be terse"
        );
    }

    #[test]
    fn stdin_payload_is_one_user_message_with_text_and_image_blocks() {
        let probe = probe_with(&["stream-input"]);
        let mut req = request();
        req.blocks = vec![
            PromptBlock::Text("look".to_string()),
            PromptBlock::Image {
                media_type: "image/png".to_string(),
                data: "AAAA".to_string(),
            },
        ];
        let bytes = ClaudeBackend
            .stdin_payload(&req, &probe)
            .expect("stream-json payload");
        assert_eq!(bytes.last(), Some(&b'\n'));

        let value: Value = serde_json::from_slice(&bytes).expect("valid JSON line");
        assert_eq!(value["type"], "user");
        assert_eq!(value["message"]["role"], "user");
        let content = &value["message"]["content"];
        assert_eq!(content[0], json!({ "type": "text", "text": "look" }));
        assert_eq!(
            content[1],
            json!({
                "type": "image",
                "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" }
            })
        );
    }

    #[test]
    fn without_stream_input_the_prompt_stays_on_argv_after_the_separator() {
        let probe = probe_with(&[]);
        let args = args_with(&spec_with(&[]), &request(), &probe);
        assert!(!args.iter().any(|a| a == "--input-format"));
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args.last().unwrap(), "explain the store module");
        assert!(ClaudeBackend.stdin_payload(&request(), &probe).is_none());
    }

    #[test]
    fn oversized_prompt_without_stdin_is_a_config_error_not_e2big() {
        let mut req = request();
        req.prompt = "x".repeat(ARGV_TEXT_BUDGET + 1);
        let mut scratch = TurnScratch::default();
        let err = ClaudeBackend
            .build_command(&spec_with(&[]), &req, &CliProbe::default(), &mut scratch)
            .unwrap_err();
        assert!(
            matches!(&err, CliError::Config(msg) if msg.contains("command line")),
            "{err:?}"
        );
    }

    #[test]
    fn system_prompt_goes_through_a_file_when_the_binary_supports_it() {
        let probe = probe_with(&["system-file"]);
        let mut req = request();
        req.system = Some("be terse".to_string());
        let mut spec = spec_with(&[]);
        spec.profile = ProfileMode::User;
        let mut scratch = TurnScratch::default();
        let (_, args) = ClaudeBackend
            .build_command(&spec, &req, &probe, &mut scratch)
            .expect("builds");

        assert!(!args.iter().any(|a| a == "--append-system-prompt"));
        let path = PathBuf::from(&args[position(&args, "--append-system-prompt-file") + 1]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "be terse");
        drop(scratch);
        assert!(!path.exists(), "the turn file must go with the turn");
    }

    #[test]
    fn streamed_deltas_are_shown_once_even_when_the_full_message_follows() {
        let mut st = CliStreamState::default();
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_9","usage":{"input_tokens":5}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"assistant","message":{"id":"msg_9","role":"assistant","content":[{"type":"text","text":"Hello"}],"usage":{"input_tokens":5,"cache_read_input_tokens":10,"output_tokens":2}}}"#,
        ];
        let mut texts = Vec::new();
        for line in lines {
            if let Some(CliEvent::Text(text)) = ClaudeBackend.parse_line(line, &mut st).unwrap() {
                texts.push(text);
            }
        }
        assert_eq!(texts, vec!["Hel".to_string(), "lo".to_string()]);
    }

    #[test]
    fn full_message_before_block_stop_is_not_shown_twice() {
        let mut st = CliStreamState::default();
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_7"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello there"}}}"#,
            r#"{"type":"assistant","message":{"id":"msg_7","content":[{"type":"text","text":"hello there"}]}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        ];
        let texts: Vec<String> = lines
            .iter()
            .filter_map(|l| ClaudeBackend.parse_line(l, &mut st).ok().flatten())
            .filter_map(|e| match e {
                CliEvent::Text(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["hello there".to_string()]);
    }

    #[test]
    fn tool_use_in_a_partially_streamed_message_is_still_shown() {
        let mut st = CliStreamState::default();
        let deltas = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_3"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Looking"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        ];
        for line in deltas {
            ClaudeBackend.parse_line(line, &mut st).unwrap();
        }
        let full = r#"{"type":"assistant","message":{"id":"msg_3","content":[{"type":"text","text":"Looking"},{"type":"tool_use","name":"Read","input":{"file_path":"a.rs"}}]}}"#;
        match ClaudeBackend.parse_line(full, &mut st).unwrap() {
            Some(CliEvent::ToolActivity { name, detail }) => {
                assert_eq!(name, "Read");
                assert_eq!(detail, "a.rs");
            }
            other => panic!("expected ToolActivity, got {other:?}"),
        }
    }

    #[test]
    fn error_results_emit_usage_first_and_then_the_failure() {
        let cases = [
            (
                r#"{"type":"result","subtype":"error_max_turns","is_error":true,"total_cost_usd":0.4,"usage":{"input_tokens":3,"output_tokens":9}}"#,
                "extra.max_turns",
            ),
            (
                r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API overloaded","usage":{"input_tokens":1,"output_tokens":1}}"#,
                "API overloaded",
            ),
            (
                r#"{"type":"result","subtype":"error_something_new","is_error":false}"#,
                "error_something_new",
            ),
            (
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Invalid API key"}"#,
                "Invalid API key",
            ),
            (
                r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["Not signed in. To authenticate without a browser, run:\n  grok login --device-code"]}"#,
                "Not signed in",
            ),
        ];
        for (line, expected) in cases {
            let mut st = CliStreamState::default();
            let primary = ClaudeBackend.parse_line(line, &mut st).unwrap();
            assert!(
                matches!(primary, Some(CliEvent::Usage(_))),
                "usage must come first: {line}"
            );
            let failure = st
                .failure
                .take()
                .unwrap_or_else(|| panic!("no failure reported for {line}"));
            assert!(failure.contains(expected), "{failure}");
        }
    }

    #[test]
    fn result_context_is_the_last_api_call_not_the_turn_total() {
        let mut st = CliStreamState::default();
        ClaudeBackend
            .parse_line(
                r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","name":"Read","input":{"file_path":"a"}}],"usage":{"input_tokens":4,"cache_read_input_tokens":20000}}}"#,
                &mut st,
            )
            .unwrap();
        ClaudeBackend
            .parse_line(
                r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":3,"cache_read_input_tokens":21000,"cache_creation_input_tokens":500}}}"#,
                &mut st,
            )
            .unwrap();
        match ClaudeBackend
            .parse_line(
                r#"{"type":"result","subtype":"success","usage":{"input_tokens":7,"cache_read_input_tokens":41000}}"#,
                &mut st,
            )
            .unwrap()
        {
            Some(CliEvent::Usage(usage)) => {
                assert_eq!(usage.context_tokens, Some(21_503));
                assert_eq!(usage.input_tokens, 7, "stats keep the turn total");
            }
            other => panic!("expected Usage, got {other:?}"),
        }
    }

    const PROFILE_FLAGS: [&str; 5] = [
        "--settings",
        "--setting-sources",
        "--mcp-config",
        "--strict-mcp-config",
        "system-file",
    ];

    fn render_with(
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
    ) -> Result<RenderedProfile, CliError> {
        let dir = PathBuf::from("/profiles/claude");
        ClaudeBackend.render(&ProfileInput {
            spec,
            req,
            probe,
            dir: &dir,
        })
    }

    fn file_of<'a>(out: &'a RenderedProfile, name: &str) -> &'a str {
        out.files
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.contents.as_str())
            .unwrap_or_else(|| panic!("{name} was not rendered"))
    }

    fn temp_project(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bebok-claude-profile-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_project_file(project: &Path, name: &str, contents: &str) {
        let path = crate::profile::project_layer_path(project, "claude", name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn bebok_tools_mount_the_engine_as_a_strict_mcp_server() {
        let probe = probe_with(&PROFILE_FLAGS);
        let spec = CliSpec {
            bebok_tools: true,
            ..spec_with(&[])
        };

        let read_only = render_with(&spec, &request(), &probe).expect("renders");
        let mcp: Value = serde_json::from_str(file_of(&read_only, "mcp.json")).unwrap();
        let server = &mcp["mcpServers"]["bebok"];
        assert_eq!(server["type"], "stdio");
        let exe = std::env::current_exe().unwrap().display().to_string();
        assert_eq!(server["command"], exe.as_str());
        let project = request().cwd.display().to_string();
        assert_eq!(
            server["args"],
            json!(["mcp", "--project", project, "--read-only"]),
            "a read-only turn gets a read-only server"
        );
        assert!(read_only.args.iter().any(|a| a == "--strict-mcp-config"));

        let write = CliRequest {
            write: true,
            ..request()
        };
        let writable = render_with(&spec, &write, &probe).expect("renders");
        let mcp: Value = serde_json::from_str(file_of(&writable, "mcp.json")).unwrap();
        assert_eq!(
            mcp["mcpServers"]["bebok"]["args"],
            json!(["mcp", "--project", project])
        );
    }

    #[test]
    fn bebok_tools_are_pre_granted_in_both_permission_postures() {
        let probe = probe_with(&["--mcp-config"]);
        let spec = CliSpec {
            bebok_tools: true,
            ..spec_with(&[])
        };

        let read_only = args_with(&spec, &request(), &probe);
        let allowed = position(&read_only, "--allowedTools");
        assert_eq!(read_only[allowed + 1], "mcp__bebok");
        assert!(position(&read_only, "--disallowedTools") > allowed + 1);

        let write = CliRequest {
            write: true,
            ..request()
        };
        let writable = args_with(&spec, &write, &probe);
        assert!(writable.iter().any(|a| a == "mcp__bebok"));

        let off = args_with(&spec_with(&[]), &request(), &probe);
        assert!(off.iter().all(|a| a != "mcp__bebok"));
        let user = CliSpec {
            profile: ProfileMode::User,
            ..spec.clone()
        };
        assert!(
            args_with(&user, &request(), &probe)
                .iter()
                .all(|a| a != "mcp__bebok")
        );
    }

    #[test]
    fn mounted_bebok_tools_withhold_the_native_read_tools() {
        let probe = probe_with(&["--mcp-config"]);
        let spec = CliSpec {
            bebok_tools: true,
            ..spec_with(&[])
        };

        let read_only = args_with(&spec, &request(), &probe);
        let denied = position(&read_only, "--disallowedTools");
        assert_eq!(
            &read_only[denied + 1..denied + 8],
            ["Edit", "Write", "Bash", "Read", "Grep", "Glob", "LS"]
        );

        let write = CliRequest {
            write: true,
            ..request()
        };
        let writable = args_with(&spec, &write, &probe);
        let allowed = position(&writable, "--allowedTools");
        let denied = position(&writable, "--disallowedTools");
        assert_eq!(&writable[allowed + 1..denied], ["mcp__bebok", "TodoWrite"]);
        assert_eq!(
            &writable[denied + 1..denied + 13],
            [
                "Read",
                "Grep",
                "Glob",
                "LS",
                "Bash",
                "BashOutput",
                "KillShell",
                "KillBash",
                "Edit",
                "MultiEdit",
                "Write",
                "NotebookEdit"
            ]
        );
        let rendered = render_with(&spec, &write, &probe_with(&PROFILE_FLAGS)).expect("renders");
        let settings: Value =
            serde_json::from_str(file_of(&rendered, "settings.json")).expect("json");
        assert_eq!(
            settings["permissions"]["allow"],
            json!(["mcp__bebok", "TodoWrite"])
        );
        assert!(
            settings["permissions"]["deny"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "Bash")
        );

        let off = args_with(&spec_with(&[]), &request(), &probe);
        assert!(off.iter().all(|a| a != "Read" && a != "Grep"));
        let user = CliSpec {
            profile: ProfileMode::User,
            ..spec.clone()
        };
        assert!(
            args_with(&user, &request(), &probe)
                .iter()
                .all(|a| a != "Grep")
        );
        let no_mcp = args_with(&spec, &request(), &probe_with(&[]));
        assert!(no_mcp.iter().all(|a| a != "Grep"));
    }

    #[test]
    fn mounted_bebok_tools_add_the_tool_preference_to_the_system_prompt() {
        assert_eq!(turn_system(None, None, false), None);
        assert_eq!(
            turn_system(Some("turn"), None, false).as_deref(),
            Some("turn")
        );
        assert_eq!(
            turn_system(None, None, true).as_deref(),
            Some(BEBOK_TOOLS_PREFERENCE)
        );
        let mounted = turn_system(Some("turn"), Some("project"), true).unwrap();
        assert!(mounted.starts_with("turn\n\nproject\n\nProject files"));
        assert!(mounted.contains("mcp__bebok__read_file"));
        assert!(mounted.contains("ToolSearch"));
    }

    #[test]
    fn managed_profile_system_file_carries_the_preference_only_when_mounted() {
        let probe = probe_with(&PROFILE_FLAGS);
        let req = CliRequest {
            system: Some("be terse".to_string()),
            ..request()
        };
        let on = CliSpec {
            bebok_tools: true,
            ..spec_with(&[])
        };
        let rendered = render_with(&on, &req, &probe).expect("renders");
        let system = file_of(&rendered, "system.md");
        assert!(system.starts_with("be terse"));
        assert!(system.contains(BEBOK_TOOLS_PREFERENCE));

        let off = render_with(&spec_with(&[]), &req, &probe).expect("renders");
        assert!(!file_of(&off, "system.md").contains("mcp__bebok__"));
    }

    #[test]
    fn golden_profile_delivers_the_turn_system_prompt_verbatim_through_system_md() {
        let probe = probe_with(&PROFILE_FLAGS);
        let system = "Skill: demo\nUse the demo workflow: read, then edit.";
        let req = CliRequest {
            system: Some(system.to_string()),
            ..request()
        };
        let rendered = render_with(&spec_with(&[]), &req, &probe).expect("renders");

        let system_md = file_of(&rendered, "system.md");
        assert!(
            system_md.starts_with(system),
            "system.md must start with the turn system text, got:\n{system_md}"
        );
        assert_eq!(system_md, format!("{system}\n"));
        assert!(
            rendered
                .files
                .iter()
                .all(|f| f.name == "system.md" || !f.contents.contains("Skill: demo")),
            "nothing but system.md may carry the skill text"
        );
        let flag = rendered
            .args
            .iter()
            .position(|a| a == "--append-system-prompt-file")
            .expect("system.md must be passed to the CLI");
        assert_eq!(
            rendered.args[flag + 1],
            PathBuf::from("/profiles/claude")
                .join("system.md")
                .display()
                .to_string()
        );

        let on = CliSpec {
            bebok_tools: true,
            ..spec_with(&[])
        };
        let mounted_out = render_with(&on, &req, &probe).expect("renders");
        let mounted = file_of(&mounted_out, "system.md");
        assert!(mounted.starts_with(&format!("{system}\n\n")));
        assert!(mounted.contains(BEBOK_TOOLS_PREFERENCE));
    }

    #[test]
    fn read_only_profile_golden_settings_and_argv() {
        let probe = probe_with(&PROFILE_FLAGS);
        let out = render_with(&spec_with(&[]), &request(), &probe).expect("renders");

        let expected = json!({
            "env": {
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "DISABLE_AUTOUPDATER": "1",
                "DISABLE_TELEMETRY": "1",
            },
            "hooks": hook_settings(),
            "includeCoAuthoredBy": false,
            "permissions": {
                "allow": [],
                "defaultMode": "plan",
                "deny": ["Edit", "Write", "Bash"],
            },
        });
        let settings: Value = serde_json::from_str(file_of(&out, "settings.json")).unwrap();
        assert_eq!(settings, expected);
        assert!(file_of(&out, "settings.json").ends_with('\n'));
        assert_eq!(file_of(&out, "mcp.json"), "{\n  \"mcpServers\": {}\n}\n");
        assert!(
            out.files.iter().all(|f| f.name != "system.md"),
            "no system text, no file"
        );

        let dir = "/profiles/claude";
        let settings_path = std::path::Path::new(dir)
            .join("settings.json")
            .display()
            .to_string();
        let mcp_path = std::path::Path::new(dir)
            .join("mcp.json")
            .display()
            .to_string();
        assert_eq!(
            out.args,
            vec![
                "--settings".to_string(),
                settings_path,
                "--setting-sources".into(),
                "user".into(),
                "--mcp-config".into(),
                mcp_path,
                "--strict-mcp-config".into(),
            ]
        );
        assert!(
            out.env.is_empty(),
            "only isolated mode sets CLAUDE_CONFIG_DIR"
        );
        assert_eq!(
            out.version, None,
            "probe built from help alone has no version"
        );
    }

    #[test]
    fn write_mode_maps_yolo_to_accept_edits_and_never_bypasses() {
        let probe = probe_with(&PROFILE_FLAGS);
        let mut req = request();
        req.write = true;
        let out = render_with(&spec_with(&[]), &req, &probe).expect("renders");
        let settings: Value = serde_json::from_str(file_of(&out, "settings.json")).unwrap();
        assert_eq!(settings["permissions"]["defaultMode"], "acceptEdits");
        assert!(
            settings["permissions"]["allow"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "Bash")
        );
        assert!(!file_of(&out, "settings.json").contains("bypassPermissions"));
    }

    #[test]
    fn optional_profile_flags_are_gated_by_the_probe() {
        let probe = probe_with(&["--settings"]);
        let out = render_with(&spec_with(&[]), &request(), &probe).expect("renders");
        let expected = std::path::Path::new("/profiles/claude")
            .join("settings.json")
            .display()
            .to_string();
        assert_eq!(out.args, vec!["--settings".to_string(), expected]);
        assert!(out.files.iter().all(|f| f.name != "mcp.json"));
        assert_eq!(out.flags, vec!["--settings".to_string()]);
    }

    #[test]
    fn user_mode_with_overrides_writes_only_the_settings_layer() {
        let mut spec = spec_with(&[]);
        spec.profile = ProfileMode::User;
        spec.profile_overrides = Some(json!({ "env": { "FOO": "1" } }));
        let out = render_with(&spec, &request(), &probe_with(&["--settings"])).expect("renders");
        assert_eq!(out.files.len(), 1);
        assert_eq!(out.files[0].name, "settings.json");
        assert_eq!(
            file_of(&out, "settings.json"),
            to_json_file(&json!({ "env": { "FOO": "1" } })).unwrap()
        );
    }

    #[test]
    fn profile_overrides_cannot_switch_on_bypass_permissions() {
        let mut spec = spec_with(&[]);
        spec.profile_overrides =
            Some(json!({ "permissions": { "defaultMode": "bypassPermissions" } }));
        let err = render_with(&spec, &request(), &probe_with(&PROFILE_FLAGS)).unwrap_err();
        assert!(matches!(err, CliError::Config(_)), "{err:?}");
    }

    #[test]
    fn layers_apply_in_order_and_the_project_file_wins() {
        let project = temp_project("layers");
        write_project_file(
            &project,
            "settings.json",
            "{\"env\":{\"DISABLE_TELEMETRY\":\"1\"}}",
        );
        let mut spec = spec_with(&[]);
        spec.profile_overrides = Some(json!({ "env": { "DISABLE_TELEMETRY": "0", "KEEP": "x" } }));
        let mut req = request();
        req.cwd = project.clone();

        let out = render_with(&spec, &req, &probe_with(&["--settings"])).expect("renders");
        let settings: Value = serde_json::from_str(file_of(&out, "settings.json")).unwrap();
        assert_eq!(
            settings["env"]["DISABLE_TELEMETRY"], "1",
            "project layer wins"
        );
        assert_eq!(settings["env"]["KEEP"], "x", "override survives the merge");
        assert_eq!(
            settings["env"]["DISABLE_AUTOUPDATER"], "1",
            "Bebok base survives"
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn managed_build_command_leaves_the_system_prompt_to_the_profile() {
        let mut req = request();
        req.system = Some("be terse".into());
        let probe = probe_with(&["system-file"]);

        let managed = args_with(&spec_with(&[]), &req, &probe);
        assert!(
            !managed
                .iter()
                .any(|a| a == "--append-system-prompt" || a == "--append-system-prompt-file")
        );

        let mut user = spec_with(&[]);
        user.profile = ProfileMode::User;
        let legacy = args_with(&user, &req, &probe);
        assert!(legacy.iter().any(|a| a == "--append-system-prompt-file"));
    }

    #[test]
    fn replace_mode_needs_the_replace_flag_and_uses_it_when_present() {
        let mut spec = spec_with(&[]);
        spec.system_prompt_mode = SystemPromptMode::Replace;
        let mut req = request();
        req.system = Some("only this".into());

        let err = render_with(&spec, &req, &probe_with(&["--settings"])).unwrap_err();
        assert!(
            matches!(&err, CliError::Config(m) if m.contains("--system-prompt-file")),
            "{err:?}"
        );

        let out = render_with(
            &spec,
            &req,
            &probe_with(&["--settings", "--system-prompt-file"]),
        )
        .expect("renders");
        assert!(out.args.contains(&"--system-prompt-file".to_string()));
        assert!(
            !out.args
                .contains(&"--append-system-prompt-file".to_string())
        );
    }

    #[test]
    fn managed_hooks_gate_every_tool_call() {
        let base = managed_base(false, false);
        let hooks = &base["hooks"];
        for event in ["PreToolUse", "PostToolUse"] {
            let entry = &hooks[event][0];
            assert_eq!(entry["matcher"], "*");
            assert_eq!(entry["hooks"][0]["type"], "command");
            assert!(
                entry["hooks"][0]["timeout"].is_number(),
                "{event} needs an explicit timeout"
            );
        }
        assert!(
            hooks["PreToolUse"][0]["hooks"][0]["timeout"]
                .as_u64()
                .unwrap()
                > 60
        );
        assert!(hooks["Stop"][0].get("matcher").is_none());

        let commands: Vec<String> = ["PreToolUse", "PostToolUse", "Stop"]
            .iter()
            .map(|e| {
                hooks[*e][0]["hooks"][0]["command"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert!(commands[0].contains("cli-hook pre"), "{}", commands[0]);
        assert!(commands[1].contains("cli-hook post"), "{}", commands[1]);
        assert!(commands[2].contains("cli-hook stop"), "{}", commands[2]);
        for command in &commands {
            assert!(command.starts_with('"'), "{command}");
            assert!(command.contains("\" cli-hook "), "{command}");
        }
    }

    #[test]
    fn prepare_writes_the_profile_once_and_reuses_it() {
        let tmp = temp_project("prepare");
        let profile = ProfileDir {
            dir: Some(tmp.join("profile")),
        };
        let probe = probe_with(&PROFILE_FLAGS);
        let spec = spec_with(&[]);
        let req = request();

        let first = ClaudeBackend
            .prepare(&spec, &req, &probe, &profile)
            .expect("prepares");
        let settings_path = tmp.join("profile").join("settings.json");
        assert!(
            first
                .args_extra
                .contains(&settings_path.display().to_string())
        );
        let mtime = std::fs::metadata(&settings_path)
            .unwrap()
            .modified()
            .unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        let second = ClaudeBackend
            .prepare(&spec, &req, &probe, &profile)
            .expect("prepares");
        assert_eq!(first.args_extra, second.args_extra);
        assert_eq!(
            std::fs::metadata(&settings_path)
                .unwrap()
                .modified()
                .unwrap(),
            mtime
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
