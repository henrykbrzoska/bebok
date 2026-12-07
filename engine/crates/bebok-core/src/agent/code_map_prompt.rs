//! "Project code map" system-prompt section.
//!
//! Answers "what is where" for the model up front: instead of a
//! `list_dir` / `tree` / `glob` walk at the start of every conversation, the
//! engine injects a pre-computed, hierarchical directory -> one-sentence
//! description map (max `code_map.max_depth` levels deep) trimmed to
//! `code_map.max_tokens` tokens.
//!
//! Off by default (`code_map.enabled = false` returns `None` on the first
//! line — zero I/O, zero prompt tokens). When on, the section reads the
//! `<project>/.bebok/code-map.json` cache; a missing or stale (> 24 h) cache
//! is regenerated on the fly and written back (lazy refresh — option A of
//! the plan; an `after.file_write` rescan plugin is a possible follow-up).
//!
//! Kept in its own file so the prompt assemblers (`services/turn.rs`,
//! `agent/task_tool.rs`, `agent/fleet_tool.rs`) each add exactly one line
//! and concurrent work on those assemblers stays conflict-free — the same
//! shape as `verify_prompt.rs` / `build_test_prompt.rs`.

use std::path::Path;

use crate::config::ResolvedConfig;

use super::code_map_gen::{
    self, CodeMapCache, apply_overrides, render_to_prompt, truncate_to_budget,
};

/// The heading every renderer starts with (tests and readers grep for it);
/// defined once in [`code_map_gen`] where the renderer lives.
pub use super::code_map_gen::SECTION_HEADING;

/// The section for the resolved config and project root, or `None` when the
/// feature is off, the root is not a directory, or generation failed.
pub fn code_map_section(root: &Path, cfg: &ResolvedConfig) -> Option<String> {
    code_map_section_for_transport(root, cfg, bebok_llm::Transport::Http)
}

pub fn code_map_section_for_transport(
    root: &Path,
    cfg: &ResolvedConfig,
    transport: bebok_llm::Transport,
) -> Option<String> {
    if matches!(
        transport,
        bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            ..
        }
    ) {
        return None;
    }
    // 1. Toggle: disabled -> None, no work at all (no I/O, no cache write).
    if !cfg.code_map.enabled {
        return None;
    }

    let cache_file = code_map_gen::cache_path(root);

    // 2. Cached map, else 3. generate on the fly (lazy: first conversation).
    let cache = match code_map_gen::read_cache(&cache_file) {
        Some(c) if !code_map_gen::is_stale(&c) => c,
        _ => {
            let cache = code_map_gen::generate_code_map(root, &cfg.code_map)?;
            if let Err(e) = code_map_gen::write_cache(&cache_file, &cache) {
                // A read-only project still gets a (transient) section.
                tracing::debug!("code map cache not written: {e}");
            }
            cache
        }
    };

    // Config overrides win over the cached descriptions too, so a config
    // edit lands without waiting for the 24 h staleness window.
    Some(render_section(
        &cache,
        &cfg.code_map.overrides,
        cfg.code_map.max_tokens,
        root,
    ))
}

/// Render one cache with the *current* config applied (overrides win over
/// the cached descriptions too, so a config edit lands without waiting for
/// the 24 h staleness window) and `<project-root>` substituted.
fn render_section(
    cache: &CodeMapCache,
    overrides: &std::collections::HashMap<String, String>,
    max_tokens: usize,
    root: &Path,
) -> String {
    let mut entries = cache.entries.clone();
    apply_overrides(&mut entries, overrides);
    let entries = truncate_to_budget(&entries, max_tokens);
    let text = render_to_prompt(&entries);
    let root_display = root.to_string_lossy();
    text.replace("<project-root>", &root_display)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::code_map_gen::{CACHE_VERSION, CodeMapEntry};
    use crate::config::ResolvedConfig;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let base =
            std::env::temp_dir().join(format!("bebok-code-map-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn enabled_cfg() -> ResolvedConfig {
        let mut cfg = ResolvedConfig::default();
        cfg.code_map.enabled = true;
        cfg
    }

    fn write_file(path: &std::path::Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn enabled_without_cache_generates_on_the_fly() {
        let root = temp_root("lazy");
        write_file(&root.join("engine/lib.rs"), "//! Rust engine.");
        write_file(
            &root.join("client/package.json"),
            r#"{ "description": "Angular client" }"#,
        );

        let section = code_map_section(&root, &enabled_cfg()).unwrap();
        assert!(section.starts_with("Project code map:"), "{section}");
        assert!(section.contains("\n- engine/ → Rust engine."), "{section}");
        assert!(
            section.contains("\n- client/ → Angular client"),
            "{section}"
        );
        // The cache was written back for the next conversation.
        assert!(code_map_gen::cache_path(&root).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enabled_with_cache_reads_cache() {
        let root = temp_root("cache");
        let cache = CodeMapCache {
            version: CACHE_VERSION,
            generated_at: chrono::Utc::now().to_rfc3339(),
            root: root.to_string_lossy().into_owned(),
            entries: vec![CodeMapEntry {
                path: "cached/".into(),
                description: "From the cache.".into(),
            }],
        };
        code_map_gen::write_cache(&code_map_gen::cache_path(&root), &cache).unwrap();

        let section = code_map_section(&root, &enabled_cfg()).unwrap();
        assert!(section.contains("- cached/ → From the cache."), "{section}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
