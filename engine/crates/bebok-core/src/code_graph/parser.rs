use std::path::Path;

use super::{DepEdge, DepKind, ModuleId, ModuleNode};

/// Parse a Rust source file's text content into a module node + dependency edges.
pub fn parse_file_content(
    text: &str,
    rel_path: &str,
    crate_name: &str,
) -> (ModuleNode, Vec<DepEdge>) {
    let cleaned = strip_comments(text);
    let lines = text.lines().count();

    let mut exports: Vec<String> = Vec::new();
    let mut edges: Vec<DepEdge> = Vec::new();
    let mut skip_cfg_test_braces: usize = 0;
    let mut cfg_test_pending = false;

    let mut brace_depth: usize = 0;
    let mut inline_mod_depth: Option<(String, usize)> = None;

    let from_id = ModuleId {
        path: rel_path.to_string(),
        crate_name: crate_name.to_string(),
    };

    for line in cleaned.lines() {
        let trimmed = line.trim();
        let opens = trimmed.chars().filter(|&c| c == '{').count();
        let closes = trimmed.chars().filter(|&c| c == '}').count();

        if skip_cfg_test_braces > 0 || (cfg_test_pending && opens > 0) {
            cfg_test_pending = false;
            let opened = skip_cfg_test_braces + opens;
            skip_cfg_test_braces = opened.saturating_sub(closes);
            continue;
        }

        if trimmed == "#[cfg(test)]" {
            cfg_test_pending = true;
            continue;
        }

        if trimmed.starts_with("#[cfg(test)]") {
            cfg_test_pending = false;
            if opens > 0 {
                skip_cfg_test_braces = opens - closes.min(opens);
                if skip_cfg_test_braces == 0 && closes == 0 {
                    skip_cfg_test_braces = 1;
                }
            }
            continue;
        }

        if cfg_test_pending && !trimmed.starts_with("mod ") && !trimmed.starts_with("pub ") {
            cfg_test_pending = false;
        }
        if cfg_test_pending && (trimmed.starts_with("mod ") || trimmed.contains(" mod ")) {
            cfg_test_pending = false;
            if opens > 0 {
                skip_cfg_test_braces = opens - closes.min(opens);
                if skip_cfg_test_braces == 0 {
                    skip_cfg_test_braces = 1;
                }
            }
            continue;
        }

        if inline_mod_depth.is_some() {
            for ch in trimmed.chars() {
                match ch {
                    '{' => brace_depth += 1,
                    '}' => {
                        if brace_depth == 0 {
                            inline_mod_depth = None;
                        } else {
                            brace_depth -= 1;
                        }
                    }
                    _ => {}
                }
            }
            if inline_mod_depth.is_some() && brace_depth == 0 {
                inline_mod_depth = None;
                brace_depth = 0;
            }
            continue;
        }

        if let Some(name) = extract_pub_export(trimmed) {
            exports.push(name);
        }

        if let Some(mod_edge) = try_parse_mod(trimmed, &from_id) {
            edges.push(mod_edge);
            continue;
        }

        if let Some(mut use_edges) = try_parse_use(trimmed, &from_id, crate_name) {
            edges.append(&mut use_edges);
            continue;
        }
    }

    let node = ModuleNode {
        id: from_id,
        lines,
        exports,
    };

    (node, edges)
}

/// Parse a file from disk.
pub fn parse_file(
    root: &Path,
    rel_path: &str,
    crate_name: &str,
) -> Result<(ModuleNode, Vec<DepEdge>), String> {
    let full_path = root.join(rel_path);
    let content = std::fs::read_to_string(&full_path)
        .map_err(|e| format!("failed to read {}: {e}", full_path.display()))?;
    Ok(parse_file_content(&content, rel_path, crate_name))
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut in_char = false;
    let mut escape_next = false;

    while let Some(ch) = chars.next() {
        if escape_next {
            out.push(ch);
            escape_next = false;
            continue;
        }
        if ch == '\\' && (in_string || in_char) {
            out.push(ch);
            escape_next = true;
            continue;
        }
        if ch == '"' && !in_char {
            in_string = !in_string;
            out.push(ch);
            continue;
        }
        if ch == '\'' && !in_string {
            in_char = !in_char;
            out.push(ch);
            continue;
        }
        if in_string || in_char {
            out.push(ch);
            continue;
        }
        if ch == '/' {
            match chars.peek() {
                Some('/') => {
                    for c in chars.by_ref() {
                        if c == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                }
                Some('*') => {
                    chars.next();
                    let mut depth = 1u32;
                    let mut prev = '*';
                    for c in chars.by_ref() {
                        if prev == '*' && c == '/' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        } else if prev == '/' && c == '*' {
                            depth += 1;
                        }
                        prev = c;
                    }
                }
                _ => {
                    out.push(ch);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn try_parse_mod(line: &str, from_id: &ModuleId) -> Option<DepEdge> {
    let rest = strip_mod_prefix(line)?;
    let rest = rest.trim_end_matches(';').trim();
    let name = rest.split_whitespace().next()?;
    let name = name.trim_end_matches('{');
    if !is_valid_ident(name) {
        return None;
    }

    let is_inline = rest.contains('{');

    let to_path = compute_mod_path(&from_id.path, name, is_inline);

    let to_id = ModuleId {
        path: to_path,
        crate_name: from_id.crate_name.clone(),
    };

    Some(DepEdge {
        from: from_id.clone(),
        to: to_id,
        kind: if is_inline {
            DepKind::ModInline
        } else {
            DepKind::ModDecl
        },
    })
}

fn strip_mod_prefix(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = if let Some(r) = line.strip_prefix("pub") {
        let r = r.trim_start();
        if r.starts_with('(') {
            let end = r.find(')')?;
            r[end + 1..].trim_start()
        } else {
            r
        }
    } else {
        line
    };
    let line = line.strip_prefix("mod")?.trim_start();
    Some(line)
}

fn compute_mod_path(parent_path: &str, child_name: &str, is_inline: bool) -> String {
    if is_inline {
        let parent = parent_path.trim_end_matches(".rs");
        format!("{parent}::{child_name}")
    } else {
        if let Some(parent_dir) = parent_path.rsplit_once('/') {
            let dir = parent_dir.0;
            format!("{dir}/{child_name}.rs")
        } else {
            format!("{child_name}.rs")
        }
    }
}

fn try_parse_use(line: &str, from_id: &ModuleId, crate_name: &str) -> Option<Vec<DepEdge>> {
    let line = if let Some(r) = line.strip_prefix("pub ") {
        r
    } else {
        line
    };
    let line = line.strip_prefix("use ")?.trim();
    let line = line.trim_end_matches(';').trim();

    let paths = expand_braced_use(line);
    let mut edges = Vec::new();

    for path in &paths {
        let resolved = resolve_use_path(path);
        let kind = if is_external_use(path, crate_name) {
            DepKind::UseExternal
        } else {
            DepKind::Use
        };
        let to_id = ModuleId {
            path: resolved,
            crate_name: from_id.crate_name.clone(),
        };
        edges.push(DepEdge {
            from: from_id.clone(),
            to: to_id,
            kind,
        });
    }

    if edges.is_empty() { None } else { Some(edges) }
}

/// Expand braced `use` statements.
pub fn expand_braced_use(path: &str) -> Vec<String> {
    let mut depth = 0usize;
    let mut brace_pos = None;

    for (i, ch) in path.char_indices() {
        match ch {
            '{' => {
                if depth == 0 {
                    brace_pos = Some(i);
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0
                    && let Some(bp) = brace_pos
                {
                    let prefix = &path[..bp];
                    let inner = &path[bp + 1..i];
                    let suffix = &path[i + 1..];
                    let items = split_braced_items(inner);
                    let mut result = Vec::new();
                    for item in items {
                        let item = item.trim();
                        let item_stripped = strip_use_alias(item);
                        let expanded =
                            expand_braced_use(&format!("{prefix}{item_stripped}{suffix}"));
                        result.extend(expanded);
                    }
                    return result;
                }
            }
            _ => {}
        }
    }

    let stripped = strip_use_alias(path);
    vec![stripped.to_string()]
}

fn split_braced_items(inner: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;

    for (i, ch) in inner.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                items.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    items.push(&inner[start..]);
    items
}

fn strip_use_alias(item: &str) -> &str {
    if let Some(as_pos) = item.find(" as ") {
        item[..as_pos].trim()
    } else {
        item.trim()
    }
}

/// Resolve a `use` path to a file-path-like string.
pub fn resolve_use_path(path: &str) -> String {
    let resolved = strip_mod_prefix_use(path);
    resolved.replace("::", "/")
}

fn strip_mod_prefix_use(path: &str) -> &str {
    let first = path.split("::").next().unwrap_or("");
    match first {
        "crate" | "self" | "super" => {
            let skip = first.len();
            if path.as_bytes().get(skip) == Some(&b':')
                && path.as_bytes().get(skip + 1) == Some(&b':')
            {
                &path[skip + 2..]
            } else {
                path
            }
        }
        _ => path,
    }
}

fn is_external_use(path: &str, crate_name: &str) -> bool {
    let first = path.split("::").next().unwrap_or("");
    first != "crate" && first != "self" && first != "super" && first != crate_name
}

fn extract_pub_export(line: &str) -> Option<String> {
    let line = line.strip_prefix("pub")?;
    let line = line
        .strip_prefix('(')
        .map(|r| {
            if let Some(end) = r.find(')') {
                r[end + 1..].trim_start()
            } else {
                ""
            }
        })
        .unwrap_or_else(|| line.strip_prefix(' ').unwrap_or(line));
    let line = line.strip_prefix("pub ").unwrap_or(line);

    for keyword in &["fn", "struct", "enum", "trait"] {
        if let Some(rest) = line.strip_prefix(*keyword) {
            let name = rest
                .trim_start()
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()?;
            if is_valid_ident(name) {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn is_valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_')
            .unwrap_or(false)
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_become_edges() {
        for (text, rel, krate, want) in [
            (
                "mod foo;",
                "src/lib.rs",
                "my_crate",
                vec![(DepKind::ModDecl, "src/foo.rs")],
            ),
            (
                "pub mod bar;",
                "src/lib.rs",
                "c",
                vec![(DepKind::ModDecl, "src/bar.rs")],
            ),
            (
                "pub(crate) mod inner;",
                "src/foo.rs",
                "c",
                vec![(DepKind::ModDecl, "src/inner.rs")],
            ),
            (
                "mod utils {\n    pub fn helper() {}\n}",
                "src/lib.rs",
                "my_crate",
                vec![(DepKind::ModInline, "src/lib::utils")],
            ),
            (
                "use crate::foo;",
                "src/main.rs",
                "my_crate",
                vec![(DepKind::Use, "foo")],
            ),
            (
                "pub use crate::thing;",
                "src/lib.rs",
                "c",
                vec![(DepKind::Use, "thing")],
            ),
            (
                "use crate::foo::Bar as Baz;",
                "src/main.rs",
                "c",
                vec![(DepKind::Use, "foo/Bar")],
            ),
            (
                "use crate::config::loader;",
                "src/agent/mod.rs",
                "bebok_core",
                vec![(DepKind::Use, "config/loader")],
            ),
            (
                "use crate::{Foo, Bar};",
                "src/main.rs",
                "c",
                vec![(DepKind::Use, "Bar"), (DepKind::Use, "Foo")],
            ),
            (
                "use serde::{Serialize, Deserialize};",
                "src/main.rs",
                "my_crate",
                vec![
                    (DepKind::UseExternal, "serde/Deserialize"),
                    (DepKind::UseExternal, "serde/Serialize"),
                ],
            ),
            (
                "use std::collections::{HashMap, HashSet};",
                "src/main.rs",
                "my_crate",
                vec![
                    (DepKind::UseExternal, "std/collections/HashMap"),
                    (DepKind::UseExternal, "std/collections/HashSet"),
                ],
            ),
            (
                "use crate::a;\nuse crate::b;\nuse crate::c;",
                "src/main.rs",
                "c",
                vec![
                    (DepKind::Use, "a"),
                    (DepKind::Use, "b"),
                    (DepKind::Use, "c"),
                ],
            ),
            (
                "mod foo;\nuse crate::bar;",
                "src/lib.rs",
                "c",
                vec![(DepKind::Use, "bar"), (DepKind::ModDecl, "src/foo.rs")],
            ),
            (
                "// use crate::foo;\nuse crate::bar;",
                "src/main.rs",
                "c",
                vec![(DepKind::Use, "bar")],
            ),
            (
                "/* use crate::foo; */\nuse crate::bar;",
                "src/main.rs",
                "c",
                vec![(DepKind::Use, "bar")],
            ),
            (
                "/* /* inner */ use crate::foo; */\nuse crate::bar;",
                "src/main.rs",
                "c",
                vec![(DepKind::Use, "bar")],
            ),
            (
                "#[cfg(test)]\nmod tests {\n    use crate::foo;\n}",
                "src/main.rs",
                "c",
                vec![],
            ),
            ("#[cfg(test)] mod tests;", "src/main.rs", "c", vec![]),
            (
                r#"let s = "http://example.com";"#,
                "src/main.rs",
                "c",
                vec![],
            ),
        ] {
            let (_node, edges) = parse_file_content(text, rel, krate);
            let mut got: Vec<(DepKind, &str)> =
                edges.iter().map(|e| (e.kind, e.to.path.as_str())).collect();
            got.sort_by_key(|(_, path)| *path);
            let mut want = want;
            want.sort_by_key(|(_, path)| *path);
            assert_eq!(got, want, "{text:?}");
        }
    }

    #[test]
    fn exports_and_line_counts() {
        for (text, want_exports, want_lines) in [
            (
                "pub fn do_stuff() {}\npub fn also_this() {}",
                vec!["do_stuff", "also_this"],
                2,
            ),
            (
                "pub struct Foo;\npub enum Bar {}\npub trait Baz {}",
                vec!["Foo", "Bar", "Baz"],
                3,
            ),
            ("pub(crate) fn helper() {}", vec!["helper"], 1),
            ("fn private() {}\nstruct Internal;", vec![], 2),
            ("line1\nline2\nline3\n", vec![], 3),
            ("", vec![], 0),
        ] {
            let (node, _edges) = parse_file_content(text, "src/lib.rs", "c");
            assert_eq!(node.exports, want_exports, "{text:?}");
            assert_eq!(node.lines, want_lines, "{text:?}");
        }
    }

    #[test]
    fn path_helpers() {
        assert_eq!(expand_braced_use("a::{B, C}"), vec!["a::B", "a::C"]);
        assert_eq!(expand_braced_use("a::{B as X, C}"), vec!["a::B", "a::C"]);
        assert_eq!(expand_braced_use("a::b::c"), vec!["a::b::c"]);
        let mut nested = expand_braced_use("std::{collections::{HashMap, HashSet}, io}");
        nested.sort();
        assert_eq!(
            nested,
            vec![
                "std::collections::HashMap",
                "std::collections::HashSet",
                "std::io"
            ]
        );

        assert_eq!(strip_use_alias("Foo as Bar"), "Foo");
        assert_eq!(strip_use_alias("Foo"), "Foo");

        assert_eq!(resolve_use_path("crate::foo::bar"), "foo/bar");
        assert_eq!(resolve_use_path("serde::Serialize"), "serde/Serialize");

        assert_eq!(strip_mod_prefix("mod bar;"), Some("bar;"));
        assert_eq!(strip_mod_prefix("pub mod foo;"), Some("foo;"));
        assert_eq!(strip_mod_prefix("pub(crate) mod x;"), Some("x;"));
        assert_eq!(strip_mod_prefix("fn not_a_mod() {}"), None);
    }

    #[test]
    fn parse_file_reads_disk() {
        let dir = std::env::temp_dir().join(format!("bebok-parser-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lib.rs"), "use crate::foo;\npub fn bar() {}\n").unwrap();

        let result = parse_file(&dir, "lib.rs", "test_crate");
        assert!(result.is_ok());
        let (node, edges) = result.unwrap();
        assert_eq!(node.lines, 2);
        assert_eq!(node.exports, vec!["bar"]);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].to.path, "foo");

        std::fs::remove_dir_all(&dir).ok();
    }
}
