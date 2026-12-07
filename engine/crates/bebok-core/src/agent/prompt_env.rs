//! Host-environment notes injected into an agent's system prompt.
//!
//! The agent presets are platform-agnostic but the `bash` tool is not: it runs
//! `cmd /C` on Windows and a POSIX `sh -c` on macOS/Linux. Telling the model
//! *which* host it is on is what makes it emit the right syntax.
//!
//! This lives in one place on purpose. Prompt assembly happens on three paths
//! (`services/turn.rs` for user sessions, `agent/task_tool.rs` and
//! `agent/fleet_tool.rs` for delegated sub-agents) and they used to drift:
//! sub-agents were never told the host OS, so on Windows they wrote POSIX
//! pipelines that `cmd /C` could not run and the delegated `task` failed
//! while the same work succeeded on Linux.

/// Map a Bebok tool name to the name the model should call for `transport`.
pub fn tool_ref(name: &str, transport: bebok_llm::Transport) -> String {
    match transport {
        bebok_llm::Transport::AgenticCli {
            bebok_tools: true, ..
        } => {
            format!("mcp__bebok__{name}")
        }
        _ => name.to_string(),
    }
}

/// Tools that need an LLM session and are never served by `bebok-server mcp`,
/// so a CLI agent cannot call them under any name.
const NOT_BRIDGED: &[&str] = &[
    "task",
    "fleet",
    "task_status",
    "task_wait",
    "task_cancel",
    "task_report",
];

/// Rewrite backticked Bebok tool names in prompt text (`` `read_file` ``,
/// `` `code_index_search(query)` ``) to the name the model has to call for
/// `transport`.
///
/// Prompt text names tools bare. Over HTTP that is the real name; inside an
/// agentic CLI the same tools exist only as `mcp__bebok__<name>`, and Claude
/// Code even defers MCP tools behind its tool search, so a bare `read_file`
/// matches nothing the model can see and it falls back to its native
/// Read / Grep / Bash. Only names in `known` are touched; anything else
/// (file names, flags, the CLI's own tools) stays verbatim.
pub fn qualify_tool_refs<S: AsRef<str>>(
    text: &str,
    known: &[S],
    transport: bebok_llm::Transport,
) -> String {
    let bebok_tools = matches!(
        transport,
        bebok_llm::Transport::AgenticCli {
            bebok_tools: true,
            ..
        }
    );
    if !bebok_tools {
        return text.to_string();
    }
    let is_known = |name: &str| {
        !NOT_BRIDGED.contains(&name)
            && !name.starts_with("mcp__")
            && known.iter().any(|k| k.as_ref() == name)
    };

    let mut out = String::with_capacity(text.len() + 256);
    let mut rest = text;
    while let Some(pos) = rest.find('`') {
        out.push_str(&rest[..=pos]);
        rest = &rest[pos + 1..];
        let ident_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let ident = &rest[..ident_len];
        let closes = matches!(rest.as_bytes().get(ident_len), Some(b'`' | b'('));
        if ident_len > 0 && closes && is_known(ident) {
            out.push_str(&tool_ref(ident, transport));
            rest = &rest[ident_len..];
        }
    }
    out.push_str(rest);
    out
}

/// Human-readable host OS label (`Windows`, `macOS`, `Linux`, …).
pub fn host_os_label() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

/// System-prompt note naming the host OS and the shell dialect the `bash` tool
/// will therefore use. Append this to every assembled prompt — including
/// delegated sub-agents.
pub fn host_os_note() -> String {
    host_os_note_for_transport(bebok_llm::Transport::Http)
}

pub fn host_os_note_for_transport(transport: bebok_llm::Transport) -> String {
    let bash = tool_ref("bash", transport);
    format!(
        "Host OS: {}. The `{bash}` tool runs that OS's native shell: `cmd /C` on \
         Windows, POSIX `sh -c` on macOS/Linux. On Windows use `cmd` syntax \
         (or, preferably, the native file/search tools) — never POSIX-only \
         pipelines like `head`, `tail`, `grep`, `wc` or `|` chains.",
        host_os_label()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_the_host_os() {
        let note = host_os_note();
        assert!(note.starts_with("Host OS: "), "{note}");
        assert!(note.contains(host_os_label()), "{note}");
    }

    const CLI: bebok_llm::Transport = bebok_llm::Transport::AgenticCli {
        bebok_tools: true,
        native_tools: true,
    };

    #[test]
    fn cli_with_bebok_tools_gets_prefixed_tool_names() {
        let known = ["read_file", "code_index_search", "grep", "task"];
        let text = "Use `read_file` (`offset`), `code_index_search(query)`, \
                    `grep`, `task` and `README.md`.";
        let out = qualify_tool_refs(text, &known, CLI);
        assert_eq!(
            out,
            "Use `mcp__bebok__read_file` (`offset`), `mcp__bebok__code_index_search(query)`, \
             `mcp__bebok__grep`, `task` and `README.md`."
        );
    }

    #[test]
    fn http_and_cli_without_bebok_tools_keep_text_verbatim() {
        let known = ["read_file"];
        let text = "Use `read_file`.";
        assert_eq!(
            qualify_tool_refs(text, &known, bebok_llm::Transport::Http),
            text
        );
        let off = bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            native_tools: true,
        };
        assert_eq!(qualify_tool_refs(text, &known, off), text);
    }

    #[test]
    fn unknown_names_and_partial_matches_are_untouched() {
        let known = ["grep"];
        let text = "`grep_all` `grepx` `Grep` `grep -n` `` ` trailing `grep";
        assert_eq!(qualify_tool_refs(text, &known, CLI), text);
    }

    #[test]
    fn label_matches_the_build_target() {
        #[cfg(windows)]
        assert_eq!(host_os_label(), "Windows");
        #[cfg(target_os = "macos")]
        assert_eq!(host_os_label(), "macOS");
        #[cfg(target_os = "linux")]
        assert_eq!(host_os_label(), "Linux");
    }
}
