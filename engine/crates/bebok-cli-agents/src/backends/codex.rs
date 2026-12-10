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
//! (and refused in `extra.args`, see `spec.rs`). `--config
//! approval_policy="never"` is passed explicitly (when the help lists
//! `--config`), so a thread never depends on the user's `config.toml`:
//! anything that would need an approval is refused, never auto-approved.
//! Note: in 0.175.0 an MCP tool call is refused headless unless its server
//! sets `default_tools_approval_mode = "approve"` (with the flag: "requires
//! approval, but approval policy is never"; without it: "interactive approval
//! is unavailable in exec mode").
//!
//! Codex has no "append system prompt" flag, so Bebok's system prompt is put in
//! front of the prompt on stdin inside `<system_instructions>`.
//!
//! Images: each `PromptBlock::Image` is decoded into the turn scratch and
//! attached with `--image <path>` (gated on the help listing `--image`). The
//! flags go before `--sandbox`: on `exec` the option takes several values, so
//! the next flag must close the list before the trailing `-`. On a resumed
//! turn only the first image is attached (`exec resume` documents a single
//! `--image`); the others stay as the `[image omitted: …]` placeholders the
//! text prompt already carries.
//!
//! Limitations versus the Claude backend: no permission hooks, and file edits
//! are not recorded by Bebok's change tracking.
//!
//! TODO(mcp): `capabilities.mcp` stays false and Bebok's own MCP server is not
//! mounted. Codex reads MCP servers only from `$CODEX_HOME/config.toml`, so
//! mounting needs a Bebok-managed `CODEX_HOME` (a profile writer that also
//! carries over `auth.json`) and a per-tool approval setting
//! (`mcp_servers.<name>.default_tools_approval_mode = "approve"`, verified to
//! let the call through), because of the refusal above. That is a separate
//! work package.
//!
//! Verified live against codex-cli 0.175.0: the argv order (`exec` flags,
//! `--image` included, before `resume <id> -`), `thread.started`,
//! `agent_message`, `turn.completed` usage, and the `command_execution`
//! (`command`, `aggregated_output`, `exit_code`, `status`), `file_change`
//! (`changes[].path` absolute, `changes[].kind` `add`/`update`, no diff) and
//! `mcp_tool_call` (`server`, `tool`, `arguments`, `result.content[]`,
//! `error.message`, `status` `completed`/`failed`) items. The binary repeats
//! the config-warning `error` item (`item_0`/`item_1`, same message), hence
//! the dedup. Still unverified: `web_search`, `todo_list` and `reasoning`
//! field names. Unknown fields degrade to empty strings, unknown item types to
//! a generic tool row.

use serde_json::{Value, json};

use crate::backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliProbe, CliRequest, CliStreamState,
    PreparedTurn, ProfileDir, PromptBlock, TurnScratch,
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
            images: true,
            // See the TODO(mcp) in the module docs.
            mcp: false,
            permission_hooks: false,
        }
    }

    fn default_models(&self) -> Vec<String> {
        let cached = self.local_models();
        if !cached.is_empty() {
            return cached;
        }
        vec![
            "gpt-5-codex".to_string(),
            "gpt-5".to_string(),
            "gpt-5-mini".to_string(),
        ]
    }

    /// The model list Codex fetched for the signed-in account
    /// (`$CODEX_HOME/models_cache.json`, default `~/.codex`) — the same list
    /// its `/model` picker shows.
    fn local_models(&self) -> Vec<String> {
        let home = std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| dirs::home_dir().map(|h| h.join(".codex")));
        let Some(path) = home.map(|h| h.join("models_cache.json")) else {
            return Vec::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .map(|text| parse_models_cache(&text))
            .unwrap_or_default()
    }

    /// `codex debug models` refreshes the catalog for the signed-in account
    /// and prints it in the same shape as `models_cache.json`.
    fn models_args(&self) -> Option<&'static [&'static str]> {
        Some(&["debug", "models"])
    }

    fn parse_models(&self, stdout: &str) -> Vec<String> {
        parse_models_cache(stdout)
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
        scratch: &mut TurnScratch,
    ) -> Result<(String, Vec<String>), CliError> {
        let resume_key = req
            .resume_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty() && self.resume_flag_available(probe));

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

        // Approvals never come from the user's config: "never" refuses what
        // would need one. SECURITY: never an auto-approving policy.
        if probe.has("--config") {
            args.push("--config".to_string());
            args.push("approval_policy=\"never\"".to_string());
        }

        // Images: decoded into the turn scratch and attached by path, before
        // `--sandbox` (`--image` takes several values on `exec`; the next
        // flag ends the list). A resumed turn attaches only the first image:
        // `exec resume` documents a single `--image`, the rest keep their
        // `[image omitted: …]` placeholder in the prompt. Undecodable payloads
        // are skipped the same way.
        if probe.has("--image") {
            let limit = if resume_key.is_some() { 1 } else { usize::MAX };
            let images = req
                .blocks
                .iter()
                .filter_map(|b| match b {
                    PromptBlock::Image { media_type, data } => {
                        decode_base64(data).map(|bytes| (media_type, bytes))
                    }
                    PromptBlock::Text(_) => None,
                })
                .take(limit);
            for (n, (media_type, bytes)) in images.enumerate() {
                let name = format!("image-{n}.{}", image_extension(media_type));
                // `write_file` creates the file inside this turn's fresh
                // directory; the bytes then overwrite the empty placeholder.
                let path = scratch.write_file(&name, "")?;
                std::fs::write(&path, &bytes)
                    .map_err(|e| CliError::Scratch(format!("{}: {e}", path.display())))?;
                let path = path.to_string_lossy().into_owned();
                // Codex splits `--image` values on `,`; such a path (from an
                // unusual TMPDIR) would attach garbage, so leave it out.
                if path.contains(',') {
                    continue;
                }
                args.push("--image".to_string());
                args.push(path);
            }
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

        // Verified live (0.175.0): `exec` flags first, then `resume <id> -`.
        if let Some(key) = resume_key {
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
            "item.completed" => {
                let Some(item) = v.get("item") else {
                    return Ok(None);
                };
                // The binary repeats its config warnings as separate `error`
                // items (`item_0`/`item_1`, same message): show each once.
                // `streamed` is otherwise unused by this backend.
                if str_field(item, "type") == Some("error") {
                    let key = format!("error:{}", str_field(item, "message").unwrap_or_default());
                    if st.streamed.contains(&key) {
                        return Ok(None);
                    }
                    st.streamed.push(key);
                }
                Ok(parse_item(item))
            }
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

/// Slugs from Codex's `models_cache.json` that its picker lists
/// (`visibility: "list"`), ordered by `priority`.
fn parse_models_cache(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(models) = v.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut listed: Vec<(i64, String)> = models
        .iter()
        .filter(|m| str_field(m, "visibility").is_none_or(|vis| vis == "list"))
        .filter_map(|m| {
            let slug = str_field(m, "slug")?.trim();
            (!slug.is_empty()).then(|| {
                let priority = m
                    .get("priority")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX);
                (priority, slug.to_string())
            })
        })
        .collect();
    listed.sort_by_key(|(priority, _)| *priority);
    listed.into_iter().map(|(_, slug)| slug).collect()
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// `failed` is what 0.175.0 reports; `declined` is the item status Codex uses
/// for a refused command or patch.
fn status_failed(item: &Value) -> bool {
    matches!(str_field(item, "status"), Some("failed" | "declined"))
}

/// An MCP `result` (`{"content":[{"type":"text","text":…}],
/// "structured_content":…}`) as display text: the text parts, else the
/// structured content, else the raw JSON.
fn mcp_result_text(result: &Value) -> String {
    match result {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => {
            let texts: Vec<&str> = other
                .get("content")
                .and_then(Value::as_array)
                .map(|parts| parts.iter().filter_map(|p| str_field(p, "text")).collect())
                .unwrap_or_default();
            if !texts.is_empty() {
                return texts.join("\n");
            }
            match other.get("structured_content") {
                Some(structured) if !structured.is_null() => structured.to_string(),
                _ => other.to_string(),
            }
        }
    }
}

/// File extension for an image media type (Codex sniffs the content, the
/// extension only has to be plausible).
fn image_extension(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// Standard base64 (RFC 4648, `+/`, optional `=` padding, ASCII whitespace
/// ignored). `None` on any other byte or a dangling 6-bit group. Local because
/// the crate carries no base64 dependency (same decoder as `copilot.rs`).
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
            let failed = status_failed(item);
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
                is_error: status_failed(item),
            })
        }
        "mcp_tool_call" => {
            let server = str_field(item, "server").unwrap_or_default();
            let tool = str_field(item, "tool").unwrap_or_default();
            let error = item
                .get("error")
                .and_then(|e| str_field(e, "message"))
                .filter(|m| !m.is_empty());
            let output = match error {
                Some(message) => message.to_string(),
                None => item.get("result").map(mcp_result_text).unwrap_or_default(),
            };
            Some(CliEvent::ExternalTool {
                id,
                name: format!("mcp__{server}__{tool}"),
                input: item.get("arguments").cloned().unwrap_or(Value::Null),
                output,
                is_error: error.is_some() || status_failed(item),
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

    #[test]
    fn models_cache_lists_visible_slugs_by_priority() {
        let text = r#"{"models":[
            {"slug":"gpt-5.6-luna","visibility":"list","priority":4},
            {"slug":"gpt-reserve","visibility":"hide","priority":1},
            {"slug":"gpt-6-luna","visibility":"list","priority":2}
        ]}"#;
        assert_eq!(parse_models_cache(text), vec!["gpt-6-luna", "gpt-5.6-luna"]);
        assert!(parse_models_cache("not json").is_empty());
    }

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

    // Lines below are recorded from codex-cli 0.175.0 (`exec --json`).

    #[test]
    fn recorded_command_execution_maps_to_a_tool_row() {
        let mut st = CliStreamState::default();
        let ev = parse(
            r#"{"type":"item.completed","item":{"id":"item_3","type":"command_execution","command":"/bin/bash -lc \"printf 'OK' > hello.txt && cat hello.txt\"","aggregated_output":"OK","exit_code":0,"status":"completed"}}"#,
            &mut st,
        );
        match ev {
            Some(CliEvent::ExternalTool {
                input,
                output,
                is_error,
                ..
            }) => {
                assert!(input.to_string().contains("cat hello.txt"));
                assert!(output.contains("OK"));
                assert!(!is_error);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn recorded_file_change_lists_paths_and_kinds() {
        let mut st = CliStreamState::default();
        let ev = parse(
            r#"{"type":"item.completed","item":{"id":"item_3","type":"file_change","changes":[{"path":"/tmp/codexspike.CgW9/b.txt","kind":"add"},{"path":"/tmp/codexspike.CgW9/hello.txt","kind":"update"}],"status":"completed"}}"#,
            &mut st,
        );
        match ev {
            Some(CliEvent::ExternalTool {
                input,
                output,
                is_error,
                ..
            }) => {
                let text = format!("{input} {output}");
                assert!(text.contains("b.txt") && text.contains("hello.txt"));
                assert!(text.contains("add") && text.contains("update"));
                assert!(!is_error);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn recorded_mcp_tool_call_success_shows_text_content() {
        let mut st = CliStreamState::default();
        let ev = parse(
            r#"{"type":"item.completed","item":{"id":"item_2","type":"mcp_tool_call","server":"echo","tool":"echo","arguments":{"text":"ping"},"result":{"content":[{"type":"text","text":"ECHO: ping"}],"structured_content":null},"error":null,"status":"completed"}}"#,
            &mut st,
        );
        match ev {
            Some(CliEvent::ExternalTool {
                name,
                input,
                output,
                is_error,
                ..
            }) => {
                assert_eq!(name, "mcp__echo__echo");
                assert_eq!(input, json!({ "text": "ping" }));
                assert_eq!(output, "ECHO: ping");
                assert!(!is_error);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn recorded_mcp_tool_call_failure_shows_the_error_message() {
        let mut st = CliStreamState::default();
        let ev = parse(
            r#"{"type":"item.completed","item":{"id":"item_1","type":"mcp_tool_call","server":"echo","tool":"echo","arguments":{"text":"ping"},"result":null,"error":{"message":"MCP tool call requires approval, but approval policy is never"},"status":"failed"}}"#,
            &mut st,
        );
        match ev {
            Some(CliEvent::ExternalTool {
                output, is_error, ..
            }) => {
                assert_eq!(
                    output,
                    "MCP tool call requires approval, but approval policy is never"
                );
                assert!(is_error);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn recorded_duplicate_config_warnings_are_shown_once() {
        let warn = |id: &str| {
            format!(
                r#"{{"type":"item.completed","item":{{"id":"{id}","type":"error","message":"Codex is ignoring 3 unrecognized configuration settings.\n  user (/home/u/.codex/config.toml): `openai` is ignored."}}}}"#
            )
        };
        let mut st = CliStreamState::default();
        let first = CodexBackend.parse_line(&warn("item_0"), &mut st).unwrap();
        let second = CodexBackend.parse_line(&warn("item_1"), &mut st).unwrap();
        assert!(matches!(first, Some(CliEvent::Thinking(ref m)) if m.contains("ignoring 3")));
        assert!(second.is_none());
        // A different message still comes through.
        let other = CodexBackend
            .parse_line(
                r#"{"type":"item.completed","item":{"id":"item_2","type":"error","message":"something else"}}"#,
                &mut st,
            )
            .unwrap();
        assert!(other.is_some());
    }

    #[test]
    fn declined_status_is_an_error() {
        let mut st = CliStreamState::default();
        let ev = parse(
            r#"{"type":"item.completed","item":{"id":"i","type":"command_execution","command":"rm -rf x","aggregated_output":"","exit_code":null,"status":"declined"}}"#,
            &mut st,
        );
        assert!(matches!(
            ev,
            Some(CliEvent::ExternalTool { is_error: true, .. })
        ));
    }

    const HELP: &str = "Commands:\n  exec\n  resume\nOptions:\n  -c, --config <key=value>\n  -i, --image <FILE>...\n";

    fn image_request(resume: bool, n: usize) -> CliRequest {
        let mut req = request(false);
        if !resume {
            req.resume_key = None;
        }
        req.blocks = vec![PromptBlock::Text("look".into())];
        for _ in 0..n {
            req.blocks.push(PromptBlock::Image {
                media_type: "image/png".into(),
                // "\x89PNG"
                data: "iVBORw==".into(),
            });
        }
        req
    }

    #[test]
    fn approval_policy_never_is_pinned_when_config_is_listed() {
        let a = args(false, HELP);
        assert!(
            a.windows(2)
                .any(|w| w == ["--config", "approval_policy=\"never\""])
        );
        assert!(no_bypass(&a));
        // Without `--config` in the help nothing is emitted.
        assert!(!args(false, "").iter().any(|x| x == "--config"));
    }

    #[test]
    fn images_are_written_and_attached_on_a_new_turn() {
        let mut scratch = TurnScratch::default();
        let a = CodexBackend
            .build_command(
                &spec(),
                &image_request(false, 2),
                &CliProbe::new(HELP.into()),
                &mut scratch,
            )
            .unwrap()
            .1;
        let paths: Vec<&String> = a
            .windows(2)
            .filter(|w| w[0] == "--image")
            .map(|w| &w[1])
            .collect();
        assert_eq!(paths.len(), 2);
        for p in &paths {
            assert_eq!(std::fs::read(p).unwrap(), b"\x89PNG");
        }
        // `--image` precedes `--sandbox`, which closes the value list.
        let last_image = a.iter().rposition(|x| x == "--image").unwrap();
        let sandbox = a.iter().position(|x| x == "--sandbox").unwrap();
        assert!(last_image < sandbox);
        assert!(!a.iter().any(|x| x == "resume"));
        assert_eq!(a.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn resumed_turn_attaches_only_the_first_image_before_resume() {
        let mut scratch = TurnScratch::default();
        let a = CodexBackend
            .build_command(
                &spec(),
                &image_request(true, 3),
                &CliProbe::new(HELP.into()),
                &mut scratch,
            )
            .unwrap()
            .1;
        assert_eq!(a.iter().filter(|x| *x == "--image").count(), 1);
        let image = a.iter().position(|x| x == "--image").unwrap();
        let resume = a.iter().position(|x| x == "resume").unwrap();
        assert!(image < resume);
        assert_eq!(&a[resume..], ["resume", "thread-1", "-"]);
    }

    #[test]
    fn images_are_not_attached_without_the_flag_in_help() {
        let mut scratch = TurnScratch::default();
        let a = CodexBackend
            .build_command(
                &spec(),
                &image_request(false, 1),
                &CliProbe::new("Commands:\n  exec\n".into()),
                &mut scratch,
            )
            .unwrap()
            .1;
        assert!(!a.iter().any(|x| x == "--image"));
    }

    #[test]
    fn base64_decoder_round_trips() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVs\nbG8").unwrap(), b"hello");
        assert!(decode_base64("a").is_none());
        assert!(decode_base64("a*b=").is_none());
        assert_eq!(image_extension("image/jpeg"), "jpg");
        assert_eq!(image_extension("image/png"), "png");
    }
}
