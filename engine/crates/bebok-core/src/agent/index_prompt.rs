//! "Agent index" system-prompt section.
//!
//! When the built-in code index is enabled (`code_index.enabled`, default
//! on, and no `BEBOK_NO_INDEX=1`), every assembled prompt gets a section
//! telling the model to query the local code index before falling back to
//! `grep` / `glob`. This is the single enforcement point — user sessions
//! and every delegated sub-agent (task / fleet) flow through
//! [`super::request::RequestBuilder::apply_request_hook`], which calls
//! [`index_section_for_transport`].

use std::path::Path;

use crate::code_index::IndexSettings;
use crate::config::ResolvedConfig;

/// Heading grep-able in tests and other modules.
pub const SECTION_HEADING: &str = "Agent index";

/// Built-in section text; `<project-root>` is substituted per project.
pub const SECTION_TEMPLATE: &str = "\
# Agent index — read this before searching the codebase

Code index first — MANDATORY: whenever you need to find code (where is X
defined, who calls Y, which files match Z), FIRST query the local code
index instead of reaching for `grep` / `glob`:

- `code_index_status` — is the index for `<project-root>` ready? If it
  reports `indexing`, wait a moment and ask again; if `disabled`, fall
  back to `grep` / `glob`.
- `code_index_search` — full-text search over `<project-root>`. Prefer
  1–3 distinctive words (`query`) over long phrases; a file-name fragment
  also works. Keep `limit` small (default 5).

Only when the index is disabled or returns nothing useful, fall back to
`grep` / `glob` / `read_file` directly.";

/// Section for `root` (config read from the DB), HTTP transport.
pub fn index_section(root: &Path) -> Option<String> {
    index_section_for_transport(root, bebok_llm::Transport::Http)
}

/// Section for `root` and `transport`, config read from the DB.
pub fn index_section_for_transport(root: &Path, transport: bebok_llm::Transport) -> Option<String> {
    section_with(root, IndexSettings::for_root(root), transport)
}

/// Section for `root` under an already-resolved config.
pub fn index_section_with_config(
    root: &Path,
    cfg: &ResolvedConfig,
    transport: bebok_llm::Transport,
) -> Option<String> {
    section_with(root, IndexSettings::from_config(cfg), transport)
}

fn section_with(
    root: &Path,
    settings: IndexSettings,
    transport: bebok_llm::Transport,
) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    // A CLI agent without Bebok's tools cannot call `code_index_*`.
    if matches!(
        transport,
        bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            ..
        }
    ) {
        return None;
    }
    let section = SECTION_TEMPLATE.replace("<project-root>", &root.to_string_lossy());
    // Inside a CLI these tools are `mcp__bebok__*`; bare names match nothing.
    Some(super::prompt_env::qualify_tool_refs(
        &section,
        SECTION_TOOLS,
        transport,
    ))
}

/// Bebok tools the section names (all served by `bebok-server mcp`).
const SECTION_TOOLS: &[&str] = &[
    "code_index_status",
    "code_index_search",
    "grep",
    "glob",
    "read_file",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(enabled: bool) -> ResolvedConfig {
        let mut cfg = ResolvedConfig::default();
        cfg.code_index.enabled = enabled;
        cfg
    }

    #[test]
    fn enabled_index_injects_section_with_project_root() {
        let root = Path::new("/some/project");
        let section =
            index_section_with_config(root, &cfg(true), bebok_llm::Transport::Http).unwrap();
        assert!(section.contains(SECTION_HEADING));
        assert!(section.contains("code_index_search"));
        assert!(section.contains("/some/project"));
        assert!(!section.contains("<project-root>"));
        // No leftovers of the plugin era.
        assert!(!section.contains("/plugins/bebok-index"));
    }

    #[test]
    fn cli_section_names_the_bridged_tools() {
        let root = Path::new("/some/project");
        let cli = bebok_llm::Transport::AgenticCli {
            bebok_tools: true,
            native_tools: true,
        };
        let section = index_section_with_config(root, &cfg(true), cli).unwrap();
        assert!(section.contains("`mcp__bebok__code_index_search`"));
        assert!(section.contains("`mcp__bebok__code_index_status`"));
        assert!(!section.contains("- `code_index_search`"));
    }

    #[test]
    fn disabled_index_has_no_section() {
        let root = Path::new("/some/project");
        assert!(index_section_with_config(root, &cfg(false), bebok_llm::Transport::Http).is_none());
    }

    #[test]
    fn plugin_files_do_not_matter() {
        // A leftover plugin slot neither enables nor customises the section.
        let root = std::env::temp_dir().join(format!("bebok-ip-{}", uuid::Uuid::new_v4()));
        let slot = root.join(".bebok").join("plugins").join("bebok-index");
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("AGENT_INDEX.md"), "CUSTOM TEXT").unwrap();
        let section =
            index_section_with_config(&root, &cfg(true), bebok_llm::Transport::Http).unwrap();
        assert!(!section.contains("CUSTOM TEXT"));
        assert!(
            index_section_with_config(&root, &cfg(false), bebok_llm::Transport::Http).is_none()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
