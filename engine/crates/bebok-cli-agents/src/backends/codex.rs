//! OpenAI Codex CLI (`codex`) backend.
//!
//! Driven headless as `codex exec --json … -`: the prompt is read from stdin
//! (`-`), so there is no argv size limit, and the output is Codex's own JSONL
//! dialect (`thread.started`, `item.*`, `turn.completed`, `turn.failed`,
//! `error`) — different from Claude's `stream-json`, hence its own parser.
//!
//! Permissions are Codex's sandbox: `--sandbox read-only` by default,
//! `--sandbox workspace-write` only when the provider opted in with
//! `allow_write`. `danger-full-access` and the bypass flags are never emitted
//! (and refused in `extra.args`, see `spec.rs`). `codex exec` never asks for
//! approval, so there is nothing to answer headless.
//!
//! Codex has no "append system prompt" flag, so Bebok's system prompt is put in
//! front of the prompt on stdin inside `<system_instructions>`.
//!
//! Limitations versus the Claude backend: no managed profile / permission
//! hooks (Codex has its own `~/.codex/config.toml`), no image input yet, and
//! file edits are not recorded by Bebok's change tracking.
//!
//! Not verified against a live binary: the argv order of `exec … resume <id>`
//! and the exact field names of `item.*` payloads. Unknown fields degrade to
//! empty strings, unknown item types to a generic tool row.

use serde_json::{Value, json};

use crate::backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliProbe, CliRequest, CliStreamState,
    PreparedTurn, ProfileDir, TurnScratch,
};
use crate::spec::CliSpec;

/// Credentials Codex reads from the environment. The runner scrubs every
/// `*API_KEY*` variable from the inherited environment, so these are forwarded
/// to the Codex child only (never to other CLIs). `codex login`
/// (`~/.codex/auth.json`) works without them.
const FORWARDED_ENV: [&str; 2] = ["CODEX_API_KEY", "OPENAI_API_KEY"];

pub struct CodexBackend;

impl CliBackend for CodexBackend {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn label(&self) -> &'static str {
        "Codex CLI"
    }

    fn capabilities(&self) -> CliCapabilities {
        CliCapabilities {
            streaming: true,
            resume: true,
            system_prompt: true,
            tool_events: true,
            usage: true,
            images: false,
            mcp: false,
        }
    }

    fn default_models(&self) -> Vec<String> {
        vec![
            "gpt-5-codex".to_string(),
            "gpt-5".to_string(),
            "gpt-5-mini".to_string(),
        ]
    }

    fn binary_names(&self) -> &'static [&'static str] {
        &["codex"]
    }

    fn env_override(&self) -> &'static str {
        "BEBOK_CODEX_BIN"
    }

    /// `codex --help` lists `resume` as a subcommand; `exec resume` shares it.
    fn resume_flag_available(&self, probe: &CliProbe) -> bool {
        probe.mentions("resume")
    }

    fn build_command(
        &self,
        spec: &CliSpec,
        req: &CliRequest,
        probe: &CliProbe,
        _scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError> {
        let mut args: Vec<String> = vec![
            "exec".to_string(),
            "--json".to_string(),
            // Bebok projects are not always git repos; Codex refuses to run
            // outside one without this.
            "--skip-git-repo-check".to_string(),
        ];

        if let Some(model) = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            args.push("--model".to_string());
            args.push(model.to_string());
        }

        // SECURITY: read-only unless the user opted in with `allow_write`;
        // never `danger-full-access` or a bypass flag.
        args.push("--sandbox".to_string());
        args.push(
            if req.write {
                "workspace-write"
            } else {
                "read-only"
            }
            .to_string(),
        );

        args.extend(spec.args.iter().cloned());

        if let Some(key) = req
            .resume_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            && self.resume_flag_available(probe)
        {
            args.push("resume".to_string());
            args.push(key.to_string());
        }

        // Prompt from stdin.
        args.push("-".to_string());
        Ok(("codex".to_string(), args))
    }

    fn prepare(
        &self,
        _spec: &CliSpec,
        req: &CliRequest,
        _probe: &CliProbe,
        _profile: &ProfileDir,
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

    fn stdin_payload(&self, req: &CliRequest, _probe: &CliProbe) -> Option<Vec<u8>> {
        let mut text = String::new();
        if let Some(system) = req
            .system
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            text.push_str("<system_instructions>\n");
            text.push_str(system);
            text.push_str("\n</system_instructions>\n\n");
        }
        text.push_str(&req.prompt);
        Some(text.into_bytes())
    }

    /// Codex reports OpenAI model ids; map to the OpenAI catalog.
    fn catalog_model(&self, cli_model: &str, init_model: Option<&str>) -> Option<String> {
        let known = bebok_llm::ModelCatalog::global().provider_models("openai");
        [init_model, Some(cli_model)]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .find(|c| known.iter().any(|k| k.eq_ignore_ascii_case(c)))
            .map(|c| format!("openai/{c}"))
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
        // Codex may print plain-text notices; only JSON objects are events.
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return Ok(None);
        };
        let kind = v.get("type").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "thread.started" => {
                let Some(id) = str_field(&v, "thread_id").filter(|s| !s.is_empty()) else {
                    return Ok(None);
                };
                st.session_key = Some(id.to_string());
                Ok(Some(CliEvent::SessionKey(id.to_string())))
            }
            "item.completed" => Ok(v.get("item").and_then(parse_item)),
            "turn.completed" => {
                let usage = v.get("usage").cloned().unwrap_or(Value::Null);
                let num = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
                let input = num("input_tokens");
                let cached = num("cached_input_tokens").min(input);
                Ok(Some(CliEvent::Usage(bebok_llm::Usage {
                    // OpenAI counts cached tokens inside `input_tokens`;
                    // Bebok keeps the cache bucket separate.
                    input_tokens: input - cached,
                    output_tokens: num("output_tokens"),
                    cost: None,
                    cache_read_input_tokens: (cached > 0).then_some(cached),
                    cache_creation_input_tokens: None,
                    // Turn totals span every model call; not a window size.
                    context_tokens: None,
                })))
            }
            "turn.failed" => {
                let message = v
                    .get("error")
                    .and_then(|e| str_field(e, "message"))
                    .unwrap_or("Codex turn failed");
                st.failure = Some(message.to_string());
                Ok(None)
            }
            "error" => {
                let message = str_field(&v, "message").unwrap_or("Codex reported an error");
                st.failure = Some(message.to_string());
                Ok(None)
            }
            // `thread.*`/`turn.started`, `item.started`/`item.updated`: the
            // completed item carries everything; showing both would duplicate.
            _ => Ok(None),
        }
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// One finished `item` → a presentation event.
fn parse_item(item: &Value) -> Option<CliEvent> {
    let id = str_field(item, "id").unwrap_or_default().to_string();
    let kind = str_field(item, "type").unwrap_or_default();
    match kind {
        "agent_message" => {
            let text = str_field(item, "text").unwrap_or_default();
            (!text.is_empty()).then(|| CliEvent::Text(text.to_string()))
        }
        "reasoning" => {
            let text = str_field(item, "text").unwrap_or_default();
            (!text.trim().is_empty()).then(|| CliEvent::Thinking(text.to_string()))
        }
        "command_execution" => {
            let command = str_field(item, "command").unwrap_or_default();
            let exit = item.get("exit_code").and_then(Value::as_i64);
            let failed = str_field(item, "status") == Some("failed");
            Some(CliEvent::ExternalTool {
                id,
                name: "Bash".to_string(),
                input: json!({ "command": command }),
                output: str_field(item, "aggregated_output")
                    .unwrap_or_default()
                    .to_string(),
                is_error: failed || exit.is_some_and(|c| c != 0),
            })
        }
        "file_change" => {
            let changes = item.get("changes").cloned().unwrap_or(Value::Null);
            let summary = changes
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|c| {
                            format!(
                                "{} {}",
                                str_field(c, "kind").unwrap_or("update"),
                                str_field(c, "path").unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            Some(CliEvent::ExternalTool {
                id,
                name: "Edit".to_string(),
                input: json!({ "changes": changes }),
                output: summary,
                is_error: str_field(item, "status") == Some("failed"),
            })
        }
        "mcp_tool_call" => {
            let server = str_field(item, "server").unwrap_or_default();
            let tool = str_field(item, "tool").unwrap_or_default();
            Some(CliEvent::ExternalTool {
                id,
                name: format!("mcp__{server}__{tool}"),
                input: item.get("arguments").cloned().unwrap_or(Value::Null),
                output: item
                    .get("result")
                    .map(|r| match r {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default(),
                is_error: str_field(item, "status") == Some("failed"),
            })
        }
        "web_search" => Some(CliEvent::ToolActivity {
            name: "WebSearch".to_string(),
            detail: str_field(item, "query").unwrap_or_default().to_string(),
        }),
        "todo_list" => {
            let detail = item
                .get("items")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .map(|t| {
                            let done = t.get("completed").and_then(Value::as_bool) == Some(true);
                            format!(
                                "[{}] {}",
                                if done { "x" } else { " " },
                                str_field(t, "text").unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            Some(CliEvent::ToolActivity {
                name: "TodoList".to_string(),
                detail,
            })
        }
        "error" => {
            let message = str_field(item, "message").unwrap_or_default();
            (!message.is_empty()).then(|| CliEvent::Thinking(format!("error: {message}")))
        }
        "" => None,
        other => Some(CliEvent::ToolActivity {
            name: other.to_string(),
            detail: String::new(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn spec() -> CliSpec {
        CliSpec::from_extra(
            serde_json::json!({ "backend": "codex" })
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
            model: Some("gpt-5-codex".into()),
            cwd: PathBuf::from("/tmp"),
            resume_key: Some("thread-1".into()),
            write,
            max_turns: None,
            timeout: Duration::from_secs(60),
            extra_env: Vec::new(),
        }
    }

    fn args(write: bool, help: &str) -> Vec<String> {
        let mut scratch = TurnScratch::default();
        CodexBackend
            .build_command(
                &spec(),
                &request(write),
                &CliProbe::new(help.into()),
                &mut scratch,
            )
            .unwrap()
            .1
    }

    fn no_bypass(a: &[String]) -> bool {
        !a.iter()
            .any(|x| x.contains("bypass") || x.contains("danger-full-access") || x == "--yolo")
    }

    #[test]
    fn read_only_uses_the_read_only_sandbox() {
        let a = args(false, "Commands:\n  exec\n  resume\n");
        assert_eq!(&a[..3], ["exec", "--json", "--skip-git-repo-check"]);
        assert!(a.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert!(a.windows(2).any(|w| w == ["--model", "gpt-5-codex"]));
        assert!(no_bypass(&a));
        assert_eq!(a.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn write_mode_uses_workspace_write_and_never_bypasses() {
        let a = args(true, "");
        assert!(a.windows(2).any(|w| w == ["--sandbox", "workspace-write"]));
        assert!(no_bypass(&a));
    }

    #[test]
    fn resume_only_when_the_binary_advertises_it() {
        let with = args(false, "Commands:\n  resume  Resume a previous session\n");
        assert!(with.windows(3).any(|w| w == ["resume", "thread-1", "-"]));
        let without = args(false, "");
        assert!(!without.contains(&"resume".to_string()));
        assert!(!without.contains(&"thread-1".to_string()));
    }

    #[test]
    fn prompt_and_system_prompt_travel_on_stdin() {
        let a = args(false, "");
        assert!(!a.iter().any(|x| x.contains("hello") || x.contains("terse")));
        let stdin = CodexBackend
            .stdin_payload(&request(false), &CliProbe::default())
            .unwrap();
        let text = String::from_utf8(stdin).unwrap();
        assert!(text.starts_with("<system_instructions>\nbe terse\n</system_instructions>"));
        assert!(text.ends_with("hello"));
    }

    fn parse(line: &str, st: &mut CliStreamState) -> Option<CliEvent> {
        CodexBackend.parse_line(line, st).unwrap()
    }

    #[test]
    fn parses_thread_messages_and_reasoning() {
        let mut st = CliStreamState::default();
        assert!(matches!(
            parse(r#"{"type":"thread.started","thread_id":"t-9"}"#, &mut st),
            Some(CliEvent::SessionKey(k)) if k == "t-9"
        ));
        assert_eq!(st.session_key.as_deref(), Some("t-9"));
        assert!(parse(r#"{"type":"turn.started"}"#, &mut st).is_none());
        assert!(matches!(
            parse(r#"{"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"thinking"}}"#, &mut st),
            Some(CliEvent::Thinking(t)) if t == "thinking"
        ));
        assert!(matches!(
            parse(r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Done."}}"#, &mut st),
            Some(CliEvent::Text(t)) if t == "Done."
        ));
        assert!(parse("not json at all", &mut st).is_none());
    }

    #[test]
    fn started_items_are_not_shown_twice() {
        let mut st = CliStreamState::default();
        let started = r#"{"type":"item.started","item":{"id":"i2","type":"command_execution","command":"ls","status":"in_progress"}}"#;
        assert!(parse(started, &mut st).is_none());
    }

    #[test]
    fn parses_tool_items() {
        let mut st = CliStreamState::default();
        let cmd = r#"{"type":"item.completed","item":{"id":"i2","type":"command_execution","command":"bash -lc ls","aggregated_output":"a\nb\n","exit_code":0,"status":"completed"}}"#;
        match parse(cmd, &mut st) {
            Some(CliEvent::ExternalTool {
                id,
                name,
                input,
                output,
                is_error,
            }) => {
                assert_eq!(id, "i2");
                assert_eq!(name, "Bash");
                assert_eq!(input["command"], "bash -lc ls");
                assert_eq!(output, "a\nb\n");
                assert!(!is_error);
            }
            other => panic!("{other:?}"),
        }
        let failed = r#"{"type":"item.completed","item":{"id":"i3","type":"command_execution","command":"false","aggregated_output":"","exit_code":1,"status":"failed"}}"#;
        assert!(matches!(
            parse(failed, &mut st),
            Some(CliEvent::ExternalTool { is_error: true, .. })
        ));
        let edit = r#"{"type":"item.completed","item":{"id":"i4","type":"file_change","changes":[{"path":"src/a.rs","kind":"update"}],"status":"completed"}}"#;
        assert!(matches!(
            parse(edit, &mut st),
            Some(CliEvent::ExternalTool { name, output, .. }) if name == "Edit" && output == "update src/a.rs"
        ));
        let mcp = r#"{"type":"item.completed","item":{"id":"i5","type":"mcp_tool_call","server":"docs","tool":"search","status":"completed"}}"#;
        assert!(matches!(
            parse(mcp, &mut st),
            Some(CliEvent::ExternalTool { name, .. }) if name == "mcp__docs__search"
        ));
        let web = r#"{"type":"item.completed","item":{"id":"i6","type":"web_search","query":"rust 2024"}}"#;
        assert!(matches!(
            parse(web, &mut st),
            Some(CliEvent::ToolActivity { name, detail }) if name == "WebSearch" && detail == "rust 2024"
        ));
        let todo = r#"{"type":"item.completed","item":{"id":"i7","type":"todo_list","items":[{"text":"a","completed":true},{"text":"b","completed":false}]}}"#;
        assert!(matches!(
            parse(todo, &mut st),
            Some(CliEvent::ToolActivity { detail, .. }) if detail == "[x] a\n[ ] b"
        ));
    }

    #[test]
    fn usage_splits_the_cache_bucket() {
        let mut st = CliStreamState::default();
        let line = r#"{"type":"turn.completed","usage":{"input_tokens":1000,"cached_input_tokens":800,"output_tokens":50}}"#;
        match parse(line, &mut st) {
            Some(CliEvent::Usage(u)) => {
                assert_eq!(u.input_tokens, 200);
                assert_eq!(u.cache_read_input_tokens, Some(800));
                assert_eq!(u.output_tokens, 50);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn failures_are_reported_through_state() {
        let mut st = CliStreamState::default();
        assert!(
            parse(
                r#"{"type":"turn.failed","error":{"message":"quota exceeded"}}"#,
                &mut st
            )
            .is_none()
        );
        assert_eq!(st.failure.as_deref(), Some("quota exceeded"));

        let mut st = CliStreamState::default();
        parse(
            r#"{"type":"error","message":"stream disconnected"}"#,
            &mut st,
        );
        assert_eq!(st.failure.as_deref(), Some("stream disconnected"));
    }
}
