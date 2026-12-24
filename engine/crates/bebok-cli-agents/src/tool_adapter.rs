//! Canonical tool identity for calls made by an external CLI.
//!
//! Every CLI names its tools differently (`Edit`, `file_change`,
//! `search_replace`, `mcp__bebok__edit_file`). A [`CliToolAdapter`] folds those
//! into one [`ToolInvocation`] so permission rules, change tracking and the UI
//! can treat them the same as the engine's own tools, whatever the transport.
//!
//! This crate cannot see the tool registry (`bebok-tools` depends on it the
//! other way round), so read-only-ness is explicit metadata kept in
//! [`READ_ONLY_NATIVE_TOOLS`] and [`MUTATING_NATIVE_TOOLS`]; the integrating
//! side can still cross-check it against the registry's `is_read_only_for`.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// MCP name prefixes under which Bebok's own tools reach a CLI.
pub const BEBOK_MCP_PREFIXES: &[&str] = &["mcp__bebok__", "mcp__bebok_turn__", "bebok_turn__"];

/// Canonical (native Bebok) tools that change state. Anything else that is
/// canonicalised is read-only.
pub const MUTATING_NATIVE_TOOLS: &[&str] = &[
    "bash",
    "bash_kill",
    "write_file",
    "edit_file",
    "append_file",
    "sed",
    "rm",
    "mv",
    "cp",
    "mkdir",
    "touch",
    "chmod",
    "ln",
    "gzip",
    "ssh",
];

/// Known native Bebok read-only tools, used when no tool registry is available
/// to answer `is_read_only_for`.
pub const READ_ONLY_NATIVE_TOOLS: &[&str] = &[
    "read_file",
    "head",
    "tail",
    "wc",
    "list_dir",
    "tree",
    "pwd",
    "stat",
    "du",
    "glob",
    "grep",
    "find",
    "sort",
    "uniq",
    "diff",
    "which",
    "realpath",
    "basename",
    "dirname",
    "sha256sum",
    "base64",
    "fetch",
    "wait_for",
    "code_index_search",
    "code_index_status",
    "code_ast",
    "code_graph_depends",
    "code_graph_dependents",
    "code_graph_impact",
];

/// Argument keys that carry a file path in the various CLIs.
const PATH_KEYS: &[&str] = &["file_path", "notebook_path", "path", "target_file"];

/// One tool call, expressed in the engine's vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInvocation {
    /// Native Bebok tool name (`bash`, `edit_file`, …) or, for tools with no
    /// native equivalent, the raw CLI name.
    pub canonical_name: String,
    /// Normalised arguments (paths project-relative).
    pub args: Value,
    pub read_only: bool,
    /// Project-relative paths the call touches, in order, without duplicates.
    pub paths: Vec<String>,
    /// Name exactly as the CLI reported it.
    pub raw_name: String,
    /// Input exactly as the CLI reported it.
    pub raw_input: Value,
    /// Rule namespace used before adapters existed: `cli:<raw>` for CLI-native
    /// tools, the native name for Bebok MCP calls.
    pub legacy_name: String,
}

impl ToolInvocation {
    pub fn mutating(&self) -> bool {
        !self.read_only
    }

    /// The path a change tracker should snapshot: the first path of a
    /// mutating call.
    pub fn tracked_path(&self) -> Option<&str> {
        if self.read_only {
            None
        } else {
            self.paths.first().map(String::as_str)
        }
    }
}

/// Translates one CLI's tool calls into [`ToolInvocation`]s.
pub trait CliToolAdapter: Send + Sync {
    fn adapt(&self, raw_name: &str, raw_input: &Value, root: &Path) -> ToolInvocation;
}

/// Table-driven adapter: shared rules plus a per-backend alias table that wins
/// over the shared one.
pub struct TableAdapter {
    aliases: &'static [(&'static str, &'static str)],
}

/// Names common to Claude Code, WorkBuddy and (as a fallback) every backend.
const BASE_ALIASES: &[(&str, &str)] = &[
    ("Bash", "bash"),
    ("Read", "read_file"),
    ("NotebookRead", "read_file"),
    ("Write", "write_file"),
    ("Edit", "edit_file"),
    ("MultiEdit", "edit_file"),
    ("NotebookEdit", "edit_file"),
    ("Glob", "glob"),
    ("Grep", "grep"),
    ("LS", "list_dir"),
    ("WebFetch", "fetch"),
];

const GROK_ALIASES: &[(&str, &str)] = &[
    ("run_terminal_command", "bash"),
    ("search_replace", "edit_file"),
    ("write", "edit_file"),
];

const CODEX_ALIASES: &[(&str, &str)] =
    &[("command_execution", "bash"), ("file_change", "edit_file")];

static DEFAULT: TableAdapter = TableAdapter { aliases: &[] };
static GROK: TableAdapter = TableAdapter {
    aliases: GROK_ALIASES,
};
static CODEX: TableAdapter = TableAdapter {
    aliases: CODEX_ALIASES,
};

/// Adapter for Claude Code, WorkBuddy and any backend without its own.
pub fn default_adapter() -> &'static dyn CliToolAdapter {
    &DEFAULT
}

pub fn grok_adapter() -> &'static dyn CliToolAdapter {
    &GROK
}

pub fn codex_adapter() -> &'static dyn CliToolAdapter {
    &CODEX
}

impl TableAdapter {
    fn lookup(&self, raw: &str) -> Option<&'static str> {
        self.aliases
            .iter()
            .chain(BASE_ALIASES)
            .find(|(from, _)| *from == raw)
            .map(|(_, to)| *to)
    }
}

impl CliToolAdapter for TableAdapter {
    fn adapt(&self, raw_name: &str, raw_input: &Value, root: &Path) -> ToolInvocation {
        let paths = collect_paths(raw_input, root);
        let base = ToolInvocation {
            canonical_name: String::new(),
            args: Value::Null,
            read_only: true,
            paths,
            raw_name: raw_name.to_string(),
            raw_input: raw_input.clone(),
            legacy_name: String::new(),
        };

        if let Some(native) = strip_bebok_prefix(raw_name) {
            return ToolInvocation {
                canonical_name: native.to_string(),
                args: normalize_args(raw_input, root, &base.paths),
                read_only: is_read_only_native(native),
                legacy_name: native.to_string(),
                ..base
            };
        }

        if is_native_tool(raw_name) {
            return ToolInvocation {
                canonical_name: raw_name.to_string(),
                args: normalize_args(raw_input, root, &base.paths),
                read_only: is_read_only_native(raw_name),
                legacy_name: raw_name.to_string(),
                ..base
            };
        }

        let legacy_name = format!("cli:{raw_name}");
        let Some(canonical) = self.lookup(raw_name) else {
            // Unknown CLI tool: keep its identity and object arguments. It is
            // treated as mutating (ask) because the permission engine has no
            // read-only metadata for it.
            return ToolInvocation {
                canonical_name: raw_name.to_string(),
                args: raw_input.clone(),
                read_only: false,
                legacy_name,
                ..base
            };
        };

        ToolInvocation {
            canonical_name: canonical.to_string(),
            args: normalize_args(raw_input, root, &base.paths),
            read_only: is_read_only_native(canonical),
            legacy_name,
            ..base
        }
    }
}

fn is_native_tool(name: &str) -> bool {
    MUTATING_NATIVE_TOOLS.contains(&name) || READ_ONLY_NATIVE_TOOLS.contains(&name)
}

fn is_read_only_native(name: &str) -> bool {
    READ_ONLY_NATIVE_TOOLS.contains(&name)
}

fn strip_bebok_prefix(name: &str) -> Option<&str> {
    BEBOK_MCP_PREFIXES
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .filter(|rest| !rest.is_empty())
}

/// Normalises a tool-call object: path aliases become `path` (project-relative),
/// `changes[].path` becomes project-relative, and every other field is kept.
fn normalize_args(input: &Value, root: &Path, paths: &[String]) -> Value {
    let Some(obj) = input.as_object() else {
        return input.clone();
    };
    let mut out = serde_json::Map::new();
    let mut path_value: Option<String> = None;
    for key in PATH_KEYS {
        if let Some(raw) = obj.get(*key).and_then(Value::as_str) {
            path_value = Some(project_relative(raw, root));
            break;
        }
    }
    for (key, value) in obj {
        if PATH_KEYS.contains(&key.as_str()) {
            continue;
        }
        if key == "changes" {
            out.insert(key.clone(), normalize_changes(value, root));
        } else {
            out.insert(key.clone(), value.clone());
        }
    }
    if let Some(path) = path_value.filter(|p| !p.is_empty()) {
        out.insert("path".to_string(), Value::String(path));
    } else if let Some(first) = paths.first().filter(|p| !p.is_empty()) {
        out.insert("path".to_string(), Value::String(first.clone()));
    }
    Value::Object(out)
}

fn collect_paths(input: &Value, root: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let rel = project_relative(raw, root);
        if !rel.is_empty() && !out.contains(&rel) {
            out.push(rel);
        }
    };
    if let Some(raw) = PATH_KEYS
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
    {
        push(raw);
    }
    if let Some(changes) = input.get("changes").and_then(Value::as_array) {
        for change in changes {
            if let Some(raw) = change.get("path").and_then(Value::as_str) {
                push(raw);
            }
        }
    }
    out
}

fn normalize_changes(value: &Value, root: &Path) -> Value {
    let Some(list) = value.as_array() else {
        return value.clone();
    };
    Value::Array(
        list.iter()
            .map(|change| {
                let Some(obj) = change.as_object() else {
                    return change.clone();
                };
                let mut obj = obj.clone();
                if let Some(raw) = obj.get("path").and_then(Value::as_str) {
                    obj.insert(
                        "path".to_string(),
                        Value::String(project_relative(raw, root)),
                    );
                }
                Value::Object(obj)
            })
            .collect(),
    )
}

/// `raw` relative to `root` with `/` separators when it lies inside it; any
/// other path is returned lexically normalised.
pub fn project_relative(raw: &str, root: &Path) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        let lex_root = normalize_lexically(root);
        let canon_root = std::fs::canonicalize(root)
            .map(|p| normalize_lexically(&p))
            .unwrap_or_else(|_| lex_root.clone());
        let lex_path = normalize_lexically(path);
        let canon_path = normalize_lexically(&canonicalize_lenient(path));
        for candidate in [&lex_path, &canon_path] {
            for base in [&lex_root, &canon_root] {
                if let Ok(stripped) = candidate.strip_prefix(base) {
                    return stripped.to_string_lossy().replace('\\', "/");
                }
            }
        }
        return lex_path.to_string_lossy().into_owned();
    }
    normalize_lexically(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Resolves `.` and `..` without touching the filesystem. Leading `..` of a
/// relative path are preserved; `..` above a root/prefix is ignored.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Canonicalises the deepest existing ancestor and re-appends the rest, so
/// files that do not exist yet (a `Write` target) still resolve.
fn canonicalize_lenient(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = path;
    loop {
        if let Ok(canon) = std::fs::canonicalize(cur) {
            return tail.iter().rev().fold(canon, |acc, p| acc.join(p));
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_owned());
                cur = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::backend_for;
    use serde_json::json;

    fn root() -> std::path::PathBuf {
        std::env::temp_dir()
    }

    fn inside(rel: &str) -> String {
        root().join(rel).to_string_lossy().into_owned()
    }

    fn adapt_at(root: &Path, backend: &str, name: &str, input: Value) -> ToolInvocation {
        backend_for(backend)
            .unwrap()
            .tool_adapter()
            .adapt(name, &input, root)
    }

    fn adapt(backend: &str, name: &str, input: Value) -> ToolInvocation {
        adapt_at(&root(), backend, name, input)
    }

    #[test]
    fn claude_and_workbuddy_share_the_canonical_names() {
        let cases = [
            ("Bash", "bash", false),
            ("Read", "read_file", true),
            ("NotebookRead", "read_file", true),
            ("Write", "write_file", false),
            ("Edit", "edit_file", false),
            ("MultiEdit", "edit_file", false),
            ("NotebookEdit", "edit_file", false),
            ("Glob", "glob", true),
            ("Grep", "grep", true),
            ("LS", "list_dir", true),
            ("WebFetch", "fetch", true),
        ];
        for backend in ["claude", "workbuddy", "copilot"] {
            for (raw, canonical, read_only) in cases {
                let inv = adapt(backend, raw, json!({}));
                assert_eq!(inv.canonical_name, canonical, "{backend} {raw}");
                assert_eq!(inv.read_only, read_only, "{backend} {raw}");
                assert_eq!(inv.raw_name, raw);
                assert_eq!(inv.legacy_name, format!("cli:{raw}"));
            }
        }
    }

    #[test]
    fn bash_keeps_command_and_other_fields() {
        let inv = adapt(
            "claude",
            "Bash",
            json!({"command": "cargo test", "description": "run"}),
        );
        assert_eq!(
            inv.args,
            json!({"command": "cargo test", "description": "run"})
        );
        assert!(inv.paths.is_empty());
        assert_eq!(inv.tracked_path(), None);
        assert!(inv.mutating());
        assert_eq!(
            inv.raw_input,
            json!({"command": "cargo test", "description": "run"})
        );
    }

    #[test]
    fn edit_paths_become_project_relative() {
        let abs = inside("src/lib.rs");
        let inv = adapt(
            "claude",
            "Edit",
            json!({"file_path": abs, "old_string": "a", "new_string": "b"}),
        );
        assert_eq!(
            inv.args,
            json!({"path": "src/lib.rs", "old_string": "a", "new_string": "b"})
        );
        assert_eq!(inv.paths, ["src/lib.rs"]);
        assert_eq!(inv.tracked_path(), Some("src/lib.rs"));
        assert_eq!(inv.raw_input["file_path"], json!(abs));
    }

    #[test]
    fn relative_and_foreign_paths_pass_through() {
        let root = root();
        assert_eq!(project_relative("a/b.rs", &root), "a/b.rs");
        assert_eq!(project_relative("", &root), "");
        assert_eq!(project_relative("./a/./b.rs", &root), "a/b.rs");
        assert_eq!(project_relative("src/../lib.rs", &root), "lib.rs");
        assert_eq!(project_relative("../../x.rs", &root), "../../x.rs");
        let foreign = if cfg!(windows) {
            "Z:\\nowhere\\x.rs"
        } else {
            "/nowhere/x.rs"
        };
        assert_eq!(project_relative(foreign, &root), foreign);
    }

    #[test]
    fn project_relative_normalizes_traversal_with_temp_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let inside_abs = root.join("src").join("..").join("lib.rs");
        assert_eq!(
            project_relative(&inside_abs.to_string_lossy(), root),
            "lib.rs"
        );

        let missing = root.join("new").join("missing.rs");
        assert_eq!(
            project_relative(&missing.to_string_lossy(), root),
            "new/missing.rs"
        );

        let escaping = root.join("src").join("..").join("..").join("outside.rs");
        let rel = project_relative(&escaping.to_string_lossy(), root);
        assert_ne!(rel, "src/../../outside.rs");
        assert!(!rel.starts_with("src/"));
        assert!(!rel.contains(".."), "{rel}");
        assert_eq!(
            rel,
            normalize_lexically(&escaping)
                .to_string_lossy()
                .into_owned()
        );

        assert_eq!(
            project_relative("src/../../outside.rs", root),
            "../outside.rs"
        );
        assert_eq!(project_relative("src/../lib.rs", root), "lib.rs");

        let raw = format!(
            "{}/src/../../outside.rs",
            root.to_string_lossy().replace('\\', "/")
        );
        assert_ne!(project_relative(&raw, root), "src/../../outside.rs");
    }

    #[test]
    fn read_tools_are_not_tracked() {
        let inv = adapt("claude", "Read", json!({"file_path": inside("a.rs")}));
        assert_eq!(inv.paths, ["a.rs"]);
        assert_eq!(inv.tracked_path(), None);
    }

    #[test]
    fn notebook_path_is_used_for_notebook_tools() {
        let inv = adapt(
            "claude",
            "NotebookEdit",
            json!({"notebook_path": "n.ipynb"}),
        );
        assert_eq!(inv.args, json!({"path": "n.ipynb"}));
        assert_eq!(inv.tracked_path(), Some("n.ipynb"));
    }

    #[test]
    fn glob_and_grep_keep_their_pattern() {
        let inv = adapt(
            "claude",
            "Grep",
            json!({"pattern": "fn main", "path": "src"}),
        );
        assert_eq!(inv.args, json!({"path": "src", "pattern": "fn main"}));
        let inv = adapt("claude", "Glob", json!({"pattern": "**/*.rs"}));
        assert_eq!(inv.args, json!({"pattern": "**/*.rs"}));
        assert!(inv.args.get("path").is_none());
        assert!(inv.paths.is_empty());
    }

    #[test]
    fn grep_pattern_only_does_not_invent_a_path() {
        let inv = adapt(
            "claude",
            "Grep",
            json!({"pattern": "fn main", "case_sensitive": true}),
        );
        assert_eq!(inv.canonical_name, "grep");
        assert_eq!(
            inv.args,
            json!({"pattern": "fn main", "case_sensitive": true})
        );
        assert!(inv.args.get("path").is_none());
        assert!(inv.read_only);
        assert!(inv.paths.is_empty());
    }

    #[test]
    fn web_fetch_keeps_the_url_and_other_fields() {
        let inv = adapt(
            "claude",
            "WebFetch",
            json!({"url": "https://x.dev", "prompt": "p"}),
        );
        assert_eq!(inv.canonical_name, "fetch");
        assert_eq!(inv.args, json!({"url": "https://x.dev", "prompt": "p"}));
    }

    #[test]
    fn write_keeps_content() {
        let inv = adapt(
            "claude",
            "Write",
            json!({"file_path": "src/a.rs", "content": "hello"}),
        );
        assert_eq!(inv.canonical_name, "write_file");
        assert_eq!(inv.args, json!({"path": "src/a.rs", "content": "hello"}));
        assert!(inv.mutating());
    }

    #[test]
    fn edit_keeps_old_and_new_strings() {
        let inv = adapt(
            "claude",
            "Edit",
            json!({
                "file_path": "src/a.rs",
                "old_string": "a",
                "new_string": "b",
                "replace_all": true
            }),
        );
        assert_eq!(
            inv.args,
            json!({
                "path": "src/a.rs",
                "old_string": "a",
                "new_string": "b",
                "replace_all": true
            })
        );
    }

    #[test]
    fn bebok_mcp_prefixes_are_stripped_to_native_names() {
        for prefix in BEBOK_MCP_PREFIXES {
            let name = format!("{prefix}edit_file");
            let input = json!({"path": inside("src/a.rs"), "old": "x", "new": "y"});
            let inv = adapt("claude", &name, input.clone());
            assert_eq!(inv.canonical_name, "edit_file");
            assert_eq!(inv.legacy_name, "edit_file");
            assert_eq!(inv.raw_name, name);
            assert_eq!(
                inv.args,
                json!({"path": "src/a.rs", "old": "x", "new": "y"})
            );
            assert_eq!(inv.raw_input, input, "raw_input stays untouched");
            assert_eq!(inv.paths, ["src/a.rs"]);
            assert!(!inv.read_only);

            let inv = adapt(
                "claude",
                &format!("{prefix}read_file"),
                json!({"path": "a"}),
            );
            assert_eq!(inv.canonical_name, "read_file");
            assert!(inv.read_only);
            let inv = adapt("claude", &format!("{prefix}bash"), json!({"command": "ls"}));
            assert!(inv.mutating());
        }
    }

    #[test]
    fn mcp_turn_prefix_is_stripped() {
        let inv = adapt(
            "claude",
            "mcp__bebok_turn__edit_file",
            json!({"path": "src/a.rs", "old_string": "a", "new_string": "b"}),
        );
        assert_eq!(inv.canonical_name, "edit_file");
        assert_eq!(inv.legacy_name, "edit_file");
        assert_eq!(inv.args["path"], "src/a.rs");
        assert!(!inv.read_only);
    }

    #[test]
    fn mcp_edit_normalizes_absolute_path_for_permission_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let abs = tmp.path().join("src").join("lib.rs");
        let abs_str = abs.to_string_lossy().to_string();
        let inv = adapt_at(
            tmp.path(),
            "claude",
            "mcp__bebok__edit_file",
            json!({
                "path": abs_str,
                "old_string": "a",
                "new_string": "b"
            }),
        );
        assert_eq!(inv.canonical_name, "edit_file");
        assert_eq!(inv.args["path"], "src/lib.rs");
        assert_eq!(inv.args["old_string"], "a");
        assert_eq!(inv.args["new_string"], "b");
        assert_eq!(inv.paths, ["src/lib.rs"]);
        assert_eq!(inv.raw_input["path"], json!(abs_str));
    }

    #[test]
    fn mcp_prefixed_native_normalizes_changes_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let abs = tmp.path().join("src").join("a.rs");
        let abs_str = abs.to_string_lossy().to_string();
        let inv = adapt_at(
            tmp.path(),
            "claude",
            "mcp__bebok_turn__edit_file",
            json!({"changes": [{"path": abs_str, "kind": "update"}]}),
        );
        assert_eq!(inv.canonical_name, "edit_file");
        assert_eq!(inv.args["path"], "src/a.rs");
        assert_eq!(inv.args["changes"][0]["path"], "src/a.rs");
        assert_eq!(inv.args["changes"][0]["kind"], "update");
        assert_eq!(inv.raw_input["changes"][0]["path"], json!(abs_str));
    }

    #[test]
    fn traversal_paths_are_normalized_for_alias_args() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let inside_abs = root.join("src").join("..").join("lib.rs");
        let inv = adapt_at(
            root,
            "claude",
            "Edit",
            json!({
                "file_path": inside_abs.to_string_lossy().to_string(),
                "old_string": "a",
                "new_string": "b"
            }),
        );
        assert_eq!(inv.args["path"], "lib.rs");
        assert_eq!(inv.paths, ["lib.rs"]);

        let escaping = root.join("src").join("..").join("..").join("outside.rs");
        let inv = adapt_at(
            root,
            "claude",
            "Edit",
            json!({
                "file_path": escaping.to_string_lossy().to_string(),
                "old_string": "a",
                "new_string": "b"
            }),
        );
        let path = inv.args["path"].as_str().unwrap();
        assert_ne!(path, "src/../../outside.rs");
        assert!(!path.contains(".."), "{path}");
        assert_eq!(inv.paths.len(), 1);
    }

    #[test]
    fn raw_native_names_keep_object_args_and_identity() {
        let bash = adapt(
            "claude",
            "bash",
            json!({"command": "ls", "description": "list"}),
        );
        assert_eq!(bash.canonical_name, "bash");
        assert_eq!(bash.legacy_name, "bash");
        assert_eq!(bash.args, json!({"command": "ls", "description": "list"}));
        assert_eq!(
            bash.raw_input,
            json!({"command": "ls", "description": "list"})
        );
        assert!(bash.mutating());

        let ssh = adapt(
            "claude",
            "ssh",
            json!({"action": "run", "host": "h", "command": "ls"}),
        );
        assert_eq!(ssh.canonical_name, "ssh");
        assert_eq!(ssh.legacy_name, "ssh");
        assert_eq!(
            ssh.args,
            json!({"action": "run", "host": "h", "command": "ls"})
        );
        assert!(ssh.mutating());

        let read = adapt(
            "claude",
            "read_file",
            json!({"path": "src/a.rs", "limit": 10}),
        );
        assert_eq!(read.canonical_name, "read_file");
        assert_eq!(read.legacy_name, "read_file");
        assert_eq!(read.args, json!({"path": "src/a.rs", "limit": 10}));
        assert!(read.read_only);
        assert_eq!(read.paths, ["src/a.rs"]);
    }

    #[test]
    fn unknown_tools_keep_their_identity() {
        let inv = adapt("claude", "WebSearch", json!({"query": "rust"}));
        assert_eq!(inv.canonical_name, "WebSearch");
        assert_eq!(inv.legacy_name, "cli:WebSearch");
        assert!(!inv.read_only, "unknown tools ask by default");
        assert_eq!(inv.args, json!({"query": "rust"}));
        let inv = adapt("claude", "Weird", json!({"url": "https://a"}));
        assert_eq!(inv.args, json!({"url": "https://a"}));
    }

    #[test]
    fn unknown_task_tool_is_mutating() {
        let input = json!({"description": "do work", "prompt": "find files"});
        let inv = adapt("claude", "Task", input.clone());
        assert_eq!(inv.canonical_name, "Task");
        assert_eq!(inv.legacy_name, "cli:Task");
        assert!(!inv.read_only);
        assert!(inv.mutating());
        assert_eq!(inv.args, input);
    }

    #[test]
    fn grok_aliases() {
        let inv = adapt("grok", "run_terminal_command", json!({"command": "ls"}));
        assert_eq!(inv.canonical_name, "bash");
        assert_eq!(inv.args, json!({"command": "ls"}));
        assert!(inv.mutating());
        assert_eq!(inv.legacy_name, "cli:run_terminal_command");

        for raw in ["search_replace", "write"] {
            let inv = adapt("grok", raw, json!({"file_path": inside("x/y.rs")}));
            assert_eq!(inv.canonical_name, "edit_file", "{raw}");
            assert_eq!(inv.args, json!({"path": "x/y.rs"}), "{raw}");
            assert_eq!(inv.paths, ["x/y.rs"]);
            assert_eq!(inv.tracked_path(), Some("x/y.rs"));
            assert!(inv.mutating());
        }
        let inv = adapt("grok", "search_replace", json!({"target_file": "t.rs"}));
        assert_eq!(inv.paths, ["t.rs"]);
    }

    #[test]
    fn grok_write_maps_to_edit_file_and_keeps_content() {
        let inv = adapt(
            "grok",
            "write",
            json!({"file_path": inside("x/y.rs"), "content": "hello"}),
        );
        assert_eq!(inv.canonical_name, "edit_file");
        assert_eq!(inv.args, json!({"path": "x/y.rs", "content": "hello"}));
        assert!(inv.mutating());
        assert_eq!(inv.tracked_path(), Some("x/y.rs"));
    }

    #[test]
    fn grok_still_understands_the_shared_names() {
        assert_eq!(
            adapt("grok", "Bash", json!({"command": "ls"})).canonical_name,
            "bash"
        );
        assert_eq!(
            adapt("grok", "mcp__bebok__grep", json!({"pattern": "x"})).canonical_name,
            "grep"
        );
    }

    #[test]
    fn claude_does_not_adopt_grok_names() {
        let inv = adapt("claude", "run_terminal_command", json!({"command": "ls"}));
        assert_eq!(inv.canonical_name, "run_terminal_command");
        assert_eq!(inv.legacy_name, "cli:run_terminal_command");
    }

    #[test]
    fn codex_command_execution_and_bash() {
        for raw in ["command_execution", "Bash"] {
            let inv = adapt("codex", raw, json!({"command": "ls -la"}));
            assert_eq!(inv.canonical_name, "bash", "{raw}");
            assert_eq!(inv.args, json!({"command": "ls -la"}));
            assert!(inv.mutating());
            assert_eq!(inv.raw_name, raw);
        }
    }

    #[test]
    fn codex_file_change_takes_paths_from_changes() {
        let a = inside("src/a.rs");
        let b = inside("src/b.rs");
        let input = json!({"changes": [
            {"path": a, "kind": "update"},
            {"path": b, "kind": "add"},
            {"path": a, "kind": "update"},
        ]});
        for raw in ["Edit", "file_change"] {
            let inv = adapt("codex", raw, input.clone());
            assert_eq!(inv.canonical_name, "edit_file", "{raw}");
            assert_eq!(
                inv.paths,
                ["src/a.rs", "src/b.rs"],
                "deduplicated, relative"
            );
            assert_eq!(inv.tracked_path(), Some("src/a.rs"));
            assert_eq!(inv.args["path"], "src/a.rs");
            assert_eq!(inv.args["changes"][0]["path"], "src/a.rs");
            assert_eq!(inv.args["changes"][0]["kind"], "update");
            assert_eq!(inv.args["changes"][1]["path"], "src/b.rs");
            assert_eq!(inv.raw_input, input);
            assert!(inv.mutating());
        }
    }

    #[test]
    fn codex_file_change_without_changes_has_no_paths() {
        let inv = adapt("codex", "Edit", json!({"changes": []}));
        assert!(inv.paths.is_empty());
        assert_eq!(inv.tracked_path(), None);
        assert!(inv.args.get("path").is_none());
        assert_eq!(inv.args, json!({"changes": []}));
    }

    #[test]
    fn codex_does_not_adopt_grok_names() {
        let inv = adapt("codex", "search_replace", json!({}));
        assert_eq!(inv.canonical_name, "search_replace");
    }

    #[test]
    fn every_backend_has_an_adapter() {
        for backend in crate::backends::all_backends() {
            let inv = backend
                .tool_adapter()
                .adapt("Bash", &json!({"command": "x"}), &root());
            assert_eq!(inv.canonical_name, "bash", "{}", backend.id());
        }
    }

    #[test]
    fn default_adapter_matches_claude() {
        let direct = default_adapter().adapt("Write", &json!({"file_path": "a"}), &root());
        assert_eq!(direct, adapt("claude", "Write", json!({"file_path": "a"})));
        assert_eq!(direct.canonical_name, "write_file");
    }

    #[test]
    fn empty_prefixed_name_is_not_a_native_tool() {
        let inv = adapt("claude", "mcp__bebok__", json!({}));
        assert_eq!(inv.canonical_name, "mcp__bebok__");
        assert_eq!(inv.legacy_name, "cli:mcp__bebok__");
    }
}
