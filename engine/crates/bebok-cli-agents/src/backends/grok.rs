use crate::backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliProbe, CliRequest, CliStreamState,
    PromptBlock, ToolReadiness, TurnScratch,
};
use crate::backends::claude::{ClaudeBackend, bebok_mcp_server};
use crate::spec::CliSpec;
use serde_json::{Value, json};

const ARGV_TEXT_BUDGET: usize = if cfg!(windows) { 6_000 } else { 100_000 };

const MUTATING_TOOLS: &str = "run_terminal_command,search_replace,write";

const MCP_META_TOOLS: &str = "search_tool,use_tool";

const WRITE_ALLOW: [&str; 3] = ["run_terminal_command", "search_replace", "write"];

const BEBOK_TURN_SERVER: &str = "bebok_turn";

const BEBOK_TURN_ALLOW: &str = "mcp__bebok_turn__*";

const NATIVE_READ_TOOLS: &str = "read_file,grep,list_dir";

const PLUGIN_DIR_SINCE: (u64, u64, u64) = (1, 0, 104);

const BEBOK_TOOLS_PREFERENCE: &str = "Project files, search and shell: use the `bebok_turn` MCP tools \
    (`bebok_turn__read_file`, `bebok_turn__grep`, `bebok_turn__glob`, `bebok_turn__list_dir`, \
    `bebok_turn__bash`, `bebok_turn__code_index_search`, ...) instead of any built-in read, search \
    or list tool. Find them with `search_tool` and call them with `use_tool`. Tools of any other \
    MCP server (including one named `bebok`) are not approved in this run and will be cancelled.";

fn parse_semver(line: &str) -> Option<(u64, u64, u64)> {
    line.split_whitespace().find_map(|token| {
        let mut parts = token.trim_start_matches('v').split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        Some((major, minor, patch))
    })
}

fn bebok_mcp_mounted(spec: &CliSpec, probe: &CliProbe) -> bool {
    spec.bebok_mcp_active_for(false)
        && probe
            .features()
            .version
            .as_deref()
            .and_then(parse_semver)
            .is_some_and(|v| v >= PLUGIN_DIR_SINCE)
}

fn write_bebok_plugin(
    scratch: &mut TurnScratch,
    req: &CliRequest,
) -> Result<std::path::PathBuf, CliError> {
    let mcp = json!({
        "mcpServers": { BEBOK_TURN_SERVER: bebok_mcp_server(&req.cwd, req.write) }
    });
    let manifest = json!({
        "name": "bebok-turn",
        "description": "Bebok engine tools for this turn",
    });
    let mcp_path = scratch.write_file("plugin/.mcp.json", &mcp.to_string())?;
    scratch.write_file("plugin/.claude-plugin/plugin.json", &manifest.to_string())?;
    mcp_path
        .parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| CliError::Scratch("plugin dir has no parent".to_string()))
}

fn parse_models_list(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .skip_while(|line| !line.trim().starts_with("Available models:"))
        .skip(1)
        .filter_map(|line| {
            let line = line.trim();
            let id = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))?;
            let id = id.trim();
            let id = id.strip_suffix("(default)").unwrap_or(id).trim();
            (!id.is_empty()).then(|| id.to_string())
        })
        .collect()
}

fn parse_models_cache(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(models) = v.get("models").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = models
        .keys()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn acp_prompt_json(blocks: &[PromptBlock]) -> Option<String> {
    if !blocks
        .iter()
        .any(|b| matches!(b, PromptBlock::Image { .. }))
    {
        return None;
    }
    let content: Vec<Value> = blocks
        .iter()
        .filter_map(|block| match block {
            PromptBlock::Text(text) if text.is_empty() => None,
            PromptBlock::Text(text) => Some(json!({ "type": "text", "text": text })),
            PromptBlock::Image { media_type, data } => Some(json!({
                "type": "image",
                "mimeType": media_type,
                "data": data,
            })),
        })
        .collect();
    Some(Value::Array(content).to_string())
}

pub struct GrokBackend;

impl CliBackend for GrokBackend {
    fn id(&self) -> &'static str {
        "grok"
    }

    fn tool_adapter(&self) -> &'static dyn crate::tool_adapter::CliToolAdapter {
        crate::tool_adapter::grok_adapter()
    }

    fn label(&self) -> &'static str {
        "Grok Build"
    }

    fn capabilities(&self) -> CliCapabilities {
        CliCapabilities {
            streaming: true,
            resume: true,
            system_prompt: true,
            tool_events: true,
            usage: true,
            images: true,
            mcp: true,
            permission_hooks: false,
        }
    }

    fn mcp_name_prefix(&self) -> &'static str {
        "bebok_turn__"
    }

    fn default_models(&self) -> Vec<String> {
        vec![
            "grok-4.7".to_string(),
            "grok-4.7-build-fast".to_string(),
            "grok-4.6".to_string(),
            "grok-4.5".to_string(),
        ]
    }

    fn local_models(&self) -> Vec<String> {
        let home = std::env::var_os("GROK_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| dirs::home_dir().map(|h| h.join(".grok")));
        let Some(path) = home.map(|h| h.join("models_cache.json")) else {
            return Vec::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .map(|text| parse_models_cache(&text))
            .unwrap_or_default()
    }

    fn models_args(&self) -> Option<&'static [&'static str]> {
        Some(&["models"])
    }

    fn parse_models(&self, stdout: &str) -> Vec<String> {
        parse_models_list(stdout)
    }

    fn binary_names(&self) -> &'static [&'static str] {
        &["grok"]
    }

    fn env_override(&self) -> &'static str {
        "BEBOK_GROK_BIN"
    }

    fn resume_flag_available(&self, probe: &CliProbe) -> bool {
        probe.has("--resume")
    }

    fn bebok_tools_readiness(&self, probe: &CliProbe) -> ToolReadiness {
        let version = probe.features().version.as_deref();
        let Some(found) = version.and_then(parse_semver) else {
            return ToolReadiness::Missing(
                "grok --version did not report a version, so --plugin-dir cannot be \
                 confirmed; Bebok tools need grok 1.0.104 or newer"
                    .to_string(),
            );
        };
        let (major, minor, patch) = found;
        if found < PLUGIN_DIR_SINCE {
            return ToolReadiness::Missing(format!(
                "grok {major}.{minor}.{patch} is older than 1.0.104, the first release \
                 that accepts --plugin-dir; upgrade grok to 1.0.104 or newer"
            ));
        }
        ToolReadiness::Ready(format!("grok {major}.{minor}.{patch} accepts --plugin-dir"))
    }

    fn build_command(
        &self,
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError> {
        let prompt_path = match acp_prompt_json(&req.blocks) {
            Some(body) => scratch.write_file("prompt.json", &body)?,
            None => scratch.write_file("prompt.txt", &req.prompt)?,
        };
        let mut args: Vec<String> = vec![
            "--prompt-file".to_string(),
            prompt_path.to_string_lossy().into_owned(),
            "--output-format".to_string(),
            "streaming-messages-json".to_string(),
        ];

        if probe.has("--include-partial-messages") {
            args.push("--include-partial-messages".to_string());
        }

        if probe.has("--no-subagents") {
            args.push("--no-subagents".to_string());
        }

        if let Some(model) = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            args.push("--model".to_string());
            args.push(model.to_string());
        }

        let bebok_mcp = bebok_mcp_mounted(spec, probe);
        if bebok_mcp {
            let plugin = write_bebok_plugin(scratch, req)?;
            args.push("--plugin-dir".to_string());
            args.push(plugin.to_string_lossy().into_owned());
        }

        let base_system = req
            .system
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let system = match (base_system, bebok_mcp) {
            (Some(text), true) => Some(format!("{text}\n\n{BEBOK_TOOLS_PREFERENCE}")),
            (None, true) => Some(BEBOK_TOOLS_PREFERENCE.to_string()),
            (text, false) => text.map(str::to_string),
        };
        if let Some(system) = system {
            if system.len() <= ARGV_TEXT_BUDGET {
                args.push("--rules".to_string());
                args.push(system);
            } else {
                let path = scratch.write_file("system.md", &system)?;
                args.push("--system-prompt-file".to_string());
                args.push(path.to_string_lossy().into_owned());
            }
        }

        if let Some(turns) = req.max_turns {
            args.push("--max-turns".to_string());
            args.push(turns.to_string());
        }

        if let Some(key) = req
            .resume_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            && self.resume_flag_available(probe)
        {
            args.push("--resume".to_string());
            args.push(key.to_string());
        }

        // SECURITY. Same policy as the Claude backend: read-only unless the
        let mut denied: Vec<&str> = Vec::new();
        if req.write {
            args.push("--permission-mode".to_string());
            args.push("acceptEdits".to_string());
            for rule in WRITE_ALLOW {
                args.push("--allow".to_string());
                args.push(rule.to_string());
            }
        } else {
            args.push("--permission-mode".to_string());
            args.push("plan".to_string());
        }
        if !req.write || bebok_mcp {
            denied.push(MUTATING_TOOLS);
        }
        if bebok_mcp {
            args.push("--allow".to_string());
            args.push(BEBOK_TURN_ALLOW.to_string());
            denied.push(NATIVE_READ_TOOLS);
        } else {
            denied.push(MCP_META_TOOLS);
        }
        args.push("--disallowed-tools".to_string());
        args.push(denied.join(","));

        args.extend(spec.args.iter().cloned());
        Ok(("grok".to_string(), args))
    }

    fn catalog_model(&self, cli_model: &str, init_model: Option<&str>) -> Option<String> {
        let known = bebok_llm::ModelCatalog::global().provider_models("xai");
        [init_model, Some(cli_model)]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .find(|c| known.iter().any(|k| k.eq_ignore_ascii_case(c)))
            .map(|c| format!("xai/{c}"))
    }

    fn parse_line(
        &self,
        line: &str,
        st: &mut CliStreamState,
    ) -> Result<Option<CliEvent>, CliError> {
        ClaudeBackend.parse_line(line, st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn spec() -> CliSpec {
        CliSpec::from_extra(
            serde_json::json!({ "backend": "grok" })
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
            model: Some("grok-4.7".into()),
            cwd: PathBuf::from("/tmp"),
            resume_key: Some("sess-1".into()),
            write,
            max_turns: Some(5),
            timeout: Duration::from_secs(60),
            extra_env: Vec::new(),
        }
    }

    fn args(write: bool, help: &str) -> Vec<String> {
        let mut scratch = TurnScratch::default();
        GrokBackend
            .build_command(
                &spec(),
                &request(write),
                &CliProbe::new(help.into()),
                &mut scratch,
            )
            .unwrap()
            .1
    }

    #[test]
    fn long_system_prompt_goes_through_a_file() {
        let mut req = request(false);
        req.system = Some("x".repeat(ARGV_TEXT_BUDGET + 1));
        let mut scratch = TurnScratch::default();
        let a = GrokBackend
            .build_command(&spec(), &req, &CliProbe::new(String::new()), &mut scratch)
            .unwrap()
            .1;
        assert!(!a.contains(&"--rules".to_string()));
        let i = a.iter().position(|x| x == "--system-prompt-file").unwrap();
        let body = std::fs::read_to_string(&a[i + 1]).unwrap();
        assert_eq!(body.len(), ARGV_TEXT_BUDGET + 1);
    }

    fn prompt_file(req: &CliRequest) -> (PathBuf, TurnScratch) {
        let mut scratch = TurnScratch::default();
        let a = GrokBackend
            .build_command(&spec(), req, &CliProbe::new(String::new()), &mut scratch)
            .unwrap()
            .1;
        let i = a.iter().position(|x| x == "--prompt-file").unwrap();
        (PathBuf::from(&a[i + 1]), scratch)
    }

    #[test]
    fn text_only_prompt_stays_plain_text_even_when_it_looks_like_json() {
        let mut req = request(false);
        req.prompt = r#"[{"type":"text","text":"hi"}]"#.into();
        req.blocks = vec![PromptBlock::Text(req.prompt.clone())];
        let (path, _scratch) = prompt_file(&req);
        assert_eq!(path.file_name().unwrap(), "prompt.txt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), req.prompt);
    }

    #[test]
    fn image_prompt_is_written_as_acp_content_blocks() {
        let mut req = request(false);
        req.blocks = vec![
            PromptBlock::Text("describe".into()),
            PromptBlock::Image {
                media_type: "image/png".into(),
                data: "iVBORw0K".into(),
            },
            PromptBlock::Text(String::new()),
        ];
        let (path, _scratch) = prompt_file(&req);
        assert_eq!(path.file_name().unwrap(), "prompt.json");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            v,
            json!([
                { "type": "text", "text": "describe" },
                { "type": "image", "mimeType": "image/png", "data": "iVBORw0K" },
            ])
        );
        assert!(GrokBackend.capabilities().images);
    }

    #[test]
    fn models_list_is_parsed_after_the_header() {
        let out = "Logged in as x\n- not-a-model\nAvailable models:\n  - grok-4.7 (default)\n  * grok-code-fast\n\n  -   \nsome footer\n";
        assert_eq!(
            GrokBackend.parse_models(out),
            vec!["grok-4.7".to_string(), "grok-code-fast".to_string()]
        );
        assert!(GrokBackend.parse_models("no header\n- grok-4\n").is_empty());
        assert_eq!(GrokBackend.models_args(), Some(&["models"][..]));
    }

    #[test]
    fn models_cache_keys_are_sorted() {
        let text = r#"{"models":{"grok-b":{},"grok-a":{"x":1}},"fetched_at":1}"#;
        assert_eq!(
            parse_models_cache(text),
            vec!["grok-a".to_string(), "grok-b".to_string()]
        );
        assert!(parse_models_cache("not json").is_empty());
        assert!(parse_models_cache(r#"{"models":[]}"#).is_empty());
    }

    #[test]
    fn mcp_capability_is_on_without_permission_hooks() {
        let caps = GrokBackend.capabilities();
        assert!(caps.mcp);
        assert!(!caps.permission_hooks);
    }

    #[test]
    fn read_only_is_plan_mode_without_mutating_tools() {
        let a = args(
            false,
            "  -r, --resume [<ID>]\n      --include-partial-messages\n      --no-subagents\n",
        );
        assert!(a.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(
            a.iter()
                .any(|x| x.starts_with(MUTATING_TOOLS) && x.contains("use_tool"))
        );
        assert!(
            !a.iter()
                .any(|x| x.contains("bypass") || x == "--always-approve")
        );
        assert!(a.windows(2).any(|w| w == ["--resume", "sess-1"]));
        assert!(a.windows(2).any(|w| w == ["--rules", "be terse"]));
        assert!(a.contains(&"--include-partial-messages".to_string()));
        assert!(a.contains(&"--no-subagents".to_string()));
    }

    #[test]
    fn write_mode_accepts_edits_and_never_bypasses() {
        let a = args(true, "      --no-subagents\n");
        assert!(
            a.windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );
        assert!(
            a.windows(2)
                .any(|w| w == ["--allow", "run_terminal_command"])
        );
        assert!(
            !a.iter()
                .any(|x| x.contains("bypass") || x == "--always-approve")
        );
        assert!(!a.contains(&"--resume".to_string()));
        assert!(!a.contains(&"--include-partial-messages".to_string()));
        assert!(a.contains(&"--no-subagents".to_string()));
    }

    fn versioned(version: &str) -> CliProbe {
        CliProbe::from_features(crate::probe::CliFeatures::from_outputs(
            Some(version),
            "      --no-subagents\n",
        ))
    }

    fn args_with(spec: &CliSpec, write: bool, probe: &CliProbe) -> (Vec<String>, TurnScratch) {
        let mut scratch = TurnScratch::default();
        let a = GrokBackend
            .build_command(spec, &request(write), probe, &mut scratch)
            .unwrap()
            .1;
        (a, scratch)
    }

    fn value_of<'a>(a: &'a [String], flag: &str) -> Vec<&'a str> {
        a.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn version_parsing_gates_the_plugin_dir() {
        assert_eq!(
            parse_semver("grok 1.0.104 (c886b8920efa) [stable]"),
            Some((1, 0, 104))
        );
        assert_eq!(parse_semver("grok"), None);
        let spec = spec();
        assert!(bebok_mcp_mounted(&spec, &versioned("grok 1.0.104 (x)")));
        assert!(bebok_mcp_mounted(&spec, &versioned("grok 1.1.0")));
        assert!(!bebok_mcp_mounted(&spec, &versioned("grok 1.0.89 (x)")));
        assert!(!bebok_mcp_mounted(&spec, &CliProbe::new(String::new())));
    }

    #[test]
    fn mounted_bebok_tools_add_a_plugin_dir_and_the_preference() {
        let probe = versioned("grok 1.0.104 (c886b8920efa) [stable]");
        let (a, _scratch) = args_with(&spec(), false, &probe);

        let dirs = value_of(&a, "--plugin-dir");
        assert_eq!(dirs.len(), 1);
        let dir = std::path::Path::new(dirs[0]);
        let mcp: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(".mcp.json")).unwrap()).unwrap();
        let server = &mcp["mcpServers"][BEBOK_TURN_SERVER];
        let server_args: Vec<&str> = server["args"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(server_args, ["mcp", "--project", "/tmp", "--read-only"]);
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(".claude-plugin/plugin.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["name"], "bebok-turn");

        let rules = value_of(&a, "--rules");
        assert_eq!(rules.len(), 1);
        assert!(rules[0].starts_with("be terse\n\nProject files"));
        assert!(rules[0].contains("bebok_turn__read_file"));

        assert!(value_of(&a, "--allow").contains(&BEBOK_TURN_ALLOW));
        let denied = value_of(&a, "--disallowed-tools");
        assert_eq!(denied, [format!("{MUTATING_TOOLS},{NATIVE_READ_TOOLS}")]);
        assert!(!denied[0].contains("use_tool"));
        assert!(a.windows(2).any(|w| w == ["--permission-mode", "plan"]));

        let (w, _scratch) = args_with(&spec(), true, &probe);
        let dir = value_of(&w, "--plugin-dir")[0].to_string();
        let mcp = std::fs::read_to_string(std::path::Path::new(&dir).join(".mcp.json")).unwrap();
        assert!(!mcp.contains("--read-only"));
        assert!(value_of(&w, "--allow").contains(&"run_terminal_command"));
        assert!(value_of(&w, "--allow").contains(&BEBOK_TURN_ALLOW));
        assert_eq!(
            value_of(&w, "--disallowed-tools"),
            [format!("{MUTATING_TOOLS},{NATIVE_READ_TOOLS}")]
        );
    }

    #[test]
    fn unmounted_turns_get_no_plugin_or_preference() {
        let probe = versioned("grok 1.0.104 (c886b8920efa) [stable]");
        let user = CliSpec {
            profile: crate::spec::ProfileMode::User,
            ..spec()
        };
        let off = CliSpec {
            bebok_tools: false,
            ..spec()
        };
        for (spec, probe) in [
            (&user, &probe),
            (&off, &probe),
            (&spec(), &versioned("grok 1.0.89")),
        ] {
            let (a, _scratch) = args_with(spec, false, probe);
            assert!(!a.contains(&"--plugin-dir".to_string()));
            assert_eq!(value_of(&a, "--rules"), ["be terse"]);
            assert!(!a.iter().any(|x| x.contains("bebok_turn")));
            assert_eq!(
                value_of(&a, "--disallowed-tools"),
                [format!("{MUTATING_TOOLS},{MCP_META_TOOLS}")]
            );
        }
    }

    #[test]
    fn grok_stream_is_parsed_like_claude() {
        let mut st = CliStreamState::default();
        let init = r#"{"type":"system","subtype":"init","session_id":"abc","model":"grok-4.7"}"#;
        assert!(matches!(
            GrokBackend.parse_line(init, &mut st).unwrap(),
            Some(CliEvent::SessionKey(k)) if k == "abc"
        ));
        let msg = r#"{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"Hi"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#;
        assert!(matches!(
            GrokBackend.parse_line(msg, &mut st).unwrap(),
            Some(CliEvent::Text(t)) if t == "Hi"
        ));
    }
}
