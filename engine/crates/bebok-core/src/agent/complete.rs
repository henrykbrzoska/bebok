//! Editor completion without AI (`POST /fs/complete`, Explorer editor).
//!
//! Ranked identifiers for the caret position, from the **unsaved buffer**
//! (tree-sitter) and the project symbol index ([`super::symbol_index`]):
//!
//! 1. `local`   — variables and parameters declared before the caret in the
//!    enclosing function (or at file level);
//! 2. `file`    — definitions of the file being edited;
//! 3. `project` — indexed definitions of the other project files of the
//!    same language family (no TS symbols in a `.rs` file);
//! 4. `keyword` — static per-language keyword list.
//!
//! Items are matched fuzzily against the identifier before the caret (Lapce
//! style: `gtUsr` finds `getUser`, see [`fuzzy_score`]), ranked by score, then
//! source, then length, deduplicated by label (the best source wins) and
//! capped by `limit`. After `.`, `->` or `::` ([`member_trigger`]) locals and
//! keywords are dropped and an empty prefix lists the candidates at once.
//!
//! Purely syntactic: the scope is the nearest enclosing function (block
//! scoping is ignored) and there is no type inference, so member completion
//! offers member-shaped symbols ([`member_ok`]) of the file (first) and the
//! project, not of the receiver's type.
//! `offset` is a UTF-8 byte offset into `text`.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tree_sitter::{Node, Query, QueryCursor, StreamingIterator, Tree};

use super::goto_definition::{Lang, SymbolHit};
use super::symbol_index::{self, SymbolIndex};

pub const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

/// Request body of `POST /fs/complete?directory=`.
#[derive(Debug, Deserialize)]
pub struct CompleteRequest {
    /// Project-relative path of the buffer (picks the language).
    pub path: String,
    /// Unsaved buffer content.
    pub text: String,
    /// UTF-8 byte offset of the caret in `text`.
    pub offset: usize,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompleteItem {
    pub label: String,
    /// `variable`, `parameter`, `function`, `class`, `interface`, `enum`,
    /// `type`, `constant`, `property`, `module`, `symbol`, `keyword`.
    pub kind: String,
    /// Tree-sitter node kind for symbols.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Definition line (signature) for symbols, shown in the detail panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// `local` | `file` | `project` | `keyword`.
    pub source: &'static str,
}

impl CompleteItem {
    fn plain(label: String, kind: &str, source: &'static str) -> Self {
        Self {
            label,
            kind: kind.to_string(),
            detail: None,
            path: None,
            line: None,
            snippet: None,
            source,
        }
    }
}

/// Rank of a source when two items score the same (best first).
fn source_rank(source: &str) -> u8 {
    match source {
        "local" => 0,
        "file" => 1,
        "project" => 2,
        _ => 3,
    }
}

/// Member access operator that ends right before `start` (`.`, `->`, `::`).
pub fn member_trigger(text: &str, start: usize) -> Option<&'static str> {
    let head = text.get(..start)?;
    if head.ends_with("->") {
        Some("->")
    } else if head.ends_with("::") {
        Some("::")
    } else if head.ends_with('.') && !head.ends_with("..") {
        // `1.` is a number literal, not a member access.
        let before = head[..head.len() - 1].chars().next_back();
        before
            .filter(|c| c.is_alphanumeric() || matches!(c, '_' | ')' | ']' | '$'))
            .filter(|_| {
                let word: String = head[..head.len() - 1]
                    .chars()
                    .rev()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                word.is_empty() || !word.chars().all(|c| c.is_ascii_digit())
            })
            .map(|_| ".")
    } else {
        None
    }
}

fn is_boundary(prev: char, cur: char) -> bool {
    !prev.is_alphanumeric()
        || (prev.is_lowercase() && cur.is_uppercase())
        || (prev.is_alphabetic() && cur.is_numeric())
}

/// Fuzzy score of `query` (already lowercase, no `$`) against `label`, in the
/// spirit of Lapce / fzf: every query char must appear in order; matches at
/// the start, on word boundaries (`snake_case`, `camelCase`) and in runs
/// score more, gaps cost. `None` when `query` is not a subsequence.
pub fn fuzzy_score(query: &[char], label: &str) -> Option<i32> {
    let chars: Vec<char> = label.trim_start_matches('$').chars().collect();
    let (n, m) = (query.len(), chars.len());
    if n == 0 {
        return Some(0);
    }
    if n > m {
        return None;
    }
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let bonus = |j: usize| -> i32 {
        if j == 0 {
            10
        } else if is_boundary(chars[j - 1], chars[j]) {
            8
        } else {
            0
        }
    };
    let mut prev: Vec<Option<i32>> = vec![None; m];
    for (j, slot) in prev.iter_mut().enumerate() {
        if lower[j] == query[0] {
            *slot = Some(16 + bonus(j) - (j as i32).min(5));
        }
    }
    // O(n·m): a gap of `g` chars costs `2 + min(g, 8)`, so every match at
    // least `FAR` positions back costs the same and is folded into a running
    // maximum (`far`); only the last few positions are looked at one by one.
    const FAR: usize = 9;
    let mut cur: Vec<Option<i32>> = vec![None; m];
    for &q in &query[1..] {
        let mut far: Option<i32> = None;
        for j in 1..m {
            if j >= FAR {
                far = far.max(prev[j - FAR]);
            }
            cur[j] = None;
            if lower[j] != q {
                continue;
            }
            let gap_step = 16 + bonus(j) - 2;
            let mut best = far.map(|b| b + gap_step - 8);
            let near = j.saturating_sub(FAR - 1);
            for (k, slot) in prev.iter().enumerate().take(j).skip(near) {
                let Some(base) = *slot else { continue };
                let step = if k + 1 == j {
                    16 + bonus(j).max(6)
                } else {
                    gap_step - ((j - k - 1) as i32).min(8)
                };
                best = best.max(Some(base + step));
            }
            cur[j] = best;
        }
        cur[0] = None;
        std::mem::swap(&mut prev, &mut cur);
    }
    let best = prev.into_iter().flatten().max()?;
    Some(if n == m { best + 20 } else { best })
}

#[derive(Debug, Serialize)]
pub struct CompleteResponse {
    /// Identifier typed before the caret (PHP keeps the `$`).
    pub prefix: String,
    pub items: Vec<CompleteItem>,
}

/// Identifier (PHP: with leading `$`) that ends at `offset`.
pub fn prefix_at(text: &str, offset: usize, php: bool) -> String {
    if offset > text.len() || !text.is_char_boundary(offset) {
        return String::new();
    }
    let head = &text[..offset];
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || (php && *c == '$'))
        .last()
        .map(|(i, _)| i)
        .unwrap_or(offset);
    head[start..].to_string()
}

/// Can a symbol (tree-sitter definition kind `ts`, definition line
/// `snippet`) follow the member operator `member` in `lang`? Syntactic only:
/// the receiver's type is unknown, so this filters by symbol shape.
fn member_ok(lang: Lang, member: Option<&str>, ts: &str, snippet: &str) -> bool {
    let Some(op) = member else {
        return true;
    };
    let kind = symbol_kind(ts);
    let is_static = snippet
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "static");
    match (lang, op) {
        // `x.` → fields and methods (a receiver: `self` on the definition line,
        // or a signature that continues on the next lines).
        (Lang::Rust, ".") => {
            kind == "property"
                || (kind == "function" && (snippet.contains("self") || !snippet.contains(')')))
        }
        // `Type::` / `module::` → associated items, variants, nested items.
        (Lang::Rust, _) => kind != "property",
        (Lang::Php, "->") => matches!(kind, "function" | "property") && !is_static,
        // `Foo::` → static members, constants, enum cases; any method for
        // `parent::` / `self::` calls.
        (Lang::Php, _) => match kind {
            "function" | "constant" | "enum" => true,
            "property" => is_static,
            _ => false,
        },
        // `pkg.` / `module.` also reach types.
        (Lang::Go | Lang::Python, _) => kind != "module",
        _ => matches!(kind, "function" | "property" | "constant" | "symbol"),
    }
}

/// Ranked completion for one caret position.
///
/// Never walks the project: a due index refresh is only scheduled
/// ([`SymbolIndex::refresh_in_background`]); until the first walk finishes
/// the answer has locals, file symbols and keywords only.
pub fn complete(root: &Path, index: &Arc<SymbolIndex>, req: &CompleteRequest) -> CompleteResponse {
    let started = Instant::now();
    let limit = req.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let rel = req.path.replace('\\', "/");
    let text = req.text.as_str();
    let mut offset = req.offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let lang = Lang::from_path(&rel);
    let php = lang == Some(Lang::Php);
    let prefix = prefix_at(text, offset, php);
    let key = prefix.trim_start_matches('$').to_lowercase();
    let query: Vec<char> = key.chars().collect();
    let member = member_trigger(text, offset - prefix.len());

    index.refresh_in_background(root);

    // Buffer: one (cached) parse for both locals and file symbols.
    let mut cands: Vec<CompleteItem> = Vec::new();
    if let Some(lang) = lang
        && let Some((tree, symbols)) = index.buffer(lang, &rel, text)
    {
        if member.is_none() {
            for (name, kind) in visible_locals(lang, &tree, text, offset) {
                let label = if php { format!("${name}") } else { name };
                cands.push(CompleteItem::plain(label, kind, "local"));
            }
        }
        for h in symbols.iter() {
            if member_ok(lang, member, &h.kind, &h.snippet) {
                cands.push(symbol_item(h, "file"));
            }
        }
    }
    let t_buffer = started.elapsed();
    if let (Some(lang), None) = (lang, member) {
        for kw in keywords(lang) {
            cands.push(CompleteItem::plain((*kw).to_string(), "keyword", "keyword"));
        }
    }
    let mut scored: Vec<(i32, CompleteItem)> = cands
        .into_iter()
        .filter_map(|c| fuzzy_score(&query, &c.label).map(|s| (s, c)))
        .collect();

    // Project: only the bucket of the file's language family.
    let mut scanned = 0usize;
    if let Some(lang) = lang
        && let Some(bucket) = index.bucket(lang.family())
    {
        let mut hits: Vec<(i32, &SymbolHit)> = Vec::new();
        for file in bucket.iter() {
            if file.first().is_some_and(|n| n.hit.path == rel) {
                continue;
            }
            for n in file.iter() {
                scanned += 1;
                if !symbol_index::is_subsequence(&query, &n.lower)
                    || !member_ok(lang, member, &n.hit.kind, &n.hit.snippet)
                {
                    continue;
                }
                if let Some(s) = fuzzy_score(&query, &n.hit.name) {
                    hits.push((s, &n.hit));
                }
            }
        }
        // Top-K without sorting everything; room for labels deduplicated
        // against the buffer's own items.
        let keep = limit * 2;
        let by_rank = |(sa, a): &(i32, &SymbolHit), (sb, b): &(i32, &SymbolHit)| {
            sb.cmp(sa)
                .then(a.name.len().cmp(&b.name.len()))
                .then_with(|| a.name.cmp(&b.name))
        };
        if hits.len() > keep {
            hits.select_nth_unstable_by(keep, by_rank);
            hits.truncate(keep);
        }
        scored.extend(
            hits.into_iter()
                .map(|(s, h)| (s, symbol_item(h, "project"))),
        );
    }

    // After a member operator the open file's own members come first.
    let member_mode = member.is_some();
    scored.sort_by(|(sa, a), (sb, b)| {
        let src = source_rank(a.source).cmp(&source_rank(b.source));
        (if member_mode { src } else { Ordering::Equal })
            .then(sb.cmp(sa))
            .then(src)
            .then(a.label.len().cmp(&b.label.len()))
            .then_with(|| a.label.cmp(&b.label))
    });
    let mut seen: HashSet<String> = HashSet::new();
    let items: Vec<CompleteItem> = scored
        .into_iter()
        .map(|(_, c)| c)
        .filter(|c| seen.insert(c.label.clone()))
        .take(limit)
        .collect();
    tracing::debug!(
        target: "bebok::complete",
        path = %rel,
        prefix = %prefix,
        member = member.unwrap_or(""),
        buffer_us = t_buffer.as_micros() as u64,
        total_us = started.elapsed().as_micros() as u64,
        scanned,
        items = items.len(),
        index_ready = index.is_built(),
        "complete"
    );
    CompleteResponse { prefix, items }
}

fn symbol_item(h: &SymbolHit, source: &'static str) -> CompleteItem {
    let snippet = h.snippet.trim();
    CompleteItem {
        label: h.name.clone(),
        kind: symbol_kind(&h.kind).to_string(),
        detail: Some(h.kind.clone()),
        path: Some(h.path.clone()),
        line: Some(h.line),
        snippet: (!snippet.is_empty()).then(|| snippet.to_string()),
        source,
    }
}

/// Map a tree-sitter definition node kind to a coarse item kind.
fn symbol_kind(ts: &str) -> &'static str {
    if ts.contains("function") || ts.contains("method") || ts == "func_literal" {
        "function"
    } else if ts.contains("class") || ts.contains("struct") {
        "class"
    } else if ts.contains("interface") || ts.contains("trait") {
        "interface"
    } else if ts.contains("enum") {
        "enum"
    } else if ts.contains("type") {
        "type"
    } else if ts.contains("const") || ts.contains("static") {
        "constant"
    } else if ts.contains("field") || ts.contains("property") {
        "property"
    } else if ts.contains("mod") || ts.contains("namespace") {
        "module"
    } else {
        "symbol"
    }
}

/// Nodes that open a new local scope (the function a declaration belongs to).
fn scope_kinds(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Rust => &["function_item", "closure_expression"],
        Lang::Ts | Lang::Tsx | Lang::Js => &[
            "function_declaration",
            "generator_function_declaration",
            "function_expression",
            "arrow_function",
            "method_definition",
        ],
        Lang::Php => &[
            "function_definition",
            "method_declaration",
            "anonymous_function",
            "arrow_function",
        ],
        Lang::Go => &["function_declaration", "method_declaration", "func_literal"],
        Lang::Python => &["function_definition", "lambda"],
    }
}

/// Local declaration patterns; `@name` is the identifier. Each pattern is
/// dropped when the grammar does not know it (a grammar bump degrades).
fn local_patterns(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Rust => &[
            "(let_declaration pattern: (identifier) @name)",
            "(parameter pattern: (identifier) @name)",
            "(closure_parameters (identifier) @name)",
        ],
        Lang::Ts | Lang::Tsx | Lang::Js => &[
            "(variable_declarator name: (identifier) @name)",
            "(required_parameter pattern: (identifier) @name)",
            "(optional_parameter pattern: (identifier) @name)",
            "(formal_parameters (identifier) @name)",
        ],
        Lang::Php => &[
            "(simple_parameter (variable_name (name) @name))",
            "(assignment_expression left: (variable_name (name) @name))",
        ],
        Lang::Go => &[
            "(short_var_declaration left: (expression_list (identifier) @name))",
            "(var_spec name: (identifier) @name)",
            "(parameter_declaration name: (identifier) @name)",
        ],
        Lang::Python => &[
            "(assignment left: (identifier) @name)",
            "(parameters (identifier) @name)",
            "(default_parameter name: (identifier) @name)",
            "(typed_parameter (identifier) @name)",
            "(typed_default_parameter name: (identifier) @name)",
        ],
    }
}

/// Lazily compiled, process-wide locals query per language (compiling it
/// costs more than running it, so not per keystroke).
fn local_query_for(lang: Lang) -> Option<&'static Query> {
    static CELLS: [OnceLock<Option<Query>>; 7] = [const { OnceLock::new() }; 7];
    let i = match lang {
        Lang::Rust => 0,
        Lang::Ts => 1,
        Lang::Tsx => 2,
        Lang::Js => 3,
        Lang::Php => 4,
        Lang::Go => 5,
        Lang::Python => 6,
    };
    CELLS[i].get_or_init(|| local_query(lang)).as_ref()
}

fn local_query(lang: Lang) -> Option<Query> {
    let language = lang.language();
    let source = local_patterns(lang)
        .iter()
        .filter(|p| Query::new(&language, p).is_ok())
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if source.is_empty() {
        return None;
    }
    Query::new(&language, &source).ok()
}

/// Innermost enclosing scope node of `node` (`None` = file level) and whether
/// the declaration sits in a parameter list.
fn scope_of<'t>(node: Node<'t>, scopes: &[&str]) -> (Option<Node<'t>>, bool) {
    let mut is_param = false;
    let mut cur = node.parent();
    while let Some(n) = cur {
        if scopes.contains(&n.kind()) {
            return (Some(n), is_param);
        }
        if n.kind().contains("param") {
            is_param = true;
        }
        cur = n.parent();
    }
    (None, is_param)
}

/// Locals and parameters visible at `offset`: declared before it, inside the
/// enclosing scope (or at file level). Returns `(name, "variable"|"parameter")`.
fn visible_locals(
    lang: Lang,
    tree: &Tree,
    text: &str,
    offset: usize,
) -> Vec<(String, &'static str)> {
    let Some(query) = local_query_for(lang) else {
        return Vec::new();
    };
    let Some(name_idx) = query.capture_index_for_name("name") else {
        return Vec::new();
    };
    let src = text.as_bytes();
    let scopes = scope_kinds(lang);
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src);
    let mut out: Vec<(String, &'static str)> = Vec::new();
    while let Some(m) = matches.next() {
        for c in m.captures.iter().filter(|c| c.index == name_idx) {
            let node = c.node;
            // Not yet declared at the caret; this also skips the word being typed.
            if node.end_byte() >= offset {
                continue;
            }
            let (scope, is_param) = scope_of(node, scopes);
            if scope.is_some_and(|s| offset < s.start_byte() || offset > s.end_byte()) {
                continue;
            }
            let Ok(name) = node.utf8_text(src) else {
                continue;
            };
            out.push((
                name.to_string(),
                if is_param { "parameter" } else { "variable" },
            ));
        }
    }
    out
}

fn keywords(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Rust => &[
            "as", "async", "await", "break", "const", "continue", "crate", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while",
        ],
        Lang::Ts | Lang::Tsx | Lang::Js => &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "from",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "let",
            "new",
            "null",
            "return",
            "static",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "yield",
        ],
        Lang::Php => &[
            "abstract",
            "array",
            "as",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "do",
            "echo",
            "else",
            "elseif",
            "extends",
            "false",
            "final",
            "finally",
            "fn",
            "for",
            "foreach",
            "function",
            "if",
            "implements",
            "instanceof",
            "interface",
            "namespace",
            "new",
            "null",
            "private",
            "protected",
            "public",
            "return",
            "static",
            "switch",
            "throw",
            "trait",
            "true",
            "try",
            "use",
            "var",
            "while",
            "yield",
        ],
        Lang::Go => &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "fallthrough",
            "for",
            "func",
            "go",
            "goto",
            "if",
            "import",
            "interface",
            "map",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "type",
            "var",
        ],
        Lang::Python => &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
            "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return",
            "True", "try", "while", "with", "yield",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Local names visible right after the first occurrence of `marker`.
    fn locals(lang: Lang, text: &str, marker: &str) -> Vec<String> {
        let at = text.find(marker).expect("marker in source") + marker.len();
        let tree = super::super::goto_definition::parse(lang, text).unwrap();
        let mut names: Vec<String> = visible_locals(lang, &tree, text, at)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        names.sort();
        names
    }

    /// Parameters plus the bindings declared *before* the caret in the same
    /// function, for every supported language in one table - the per-language
    /// syntax is the only thing that differs, so one case each is enough.
    #[test]
    fn params_and_earlier_bindings_are_visible_in_every_language() {
        for (lang, src, want) in [
            (
                Lang::Rust,
                "fn main(arg: i32) {\n    let total = 1;\n    let later = 2;\n    XX\n}\nfn other() { let hidden = 3; }\n",
                vec!["arg", "later", "total"],
            ),
            (
                Lang::Ts,
                "function run(input: string) {\n  const local = 1;\n  let other = 2;\n  XX\n}\nconst outside = 4;\n",
                vec!["input", "local", "other"],
            ),
            (
                Lang::Python,
                "def f(a, b=2):\n    total = 1\n    XX\n\ndef g():\n    hidden = 0\n",
                vec!["a", "b", "total"],
            ),
            (
                Lang::Go,
                "package main\n\nfunc f(p int) {\n\tv := 1\n\tXX\n}\n",
                vec!["p", "v"],
            ),
            (
                Lang::Php,
                "<?php\nfunction f($req, $n) {\n  $tmp = 1;\n  XX\n}\n",
                vec!["n", "req", "tmp"],
            ),
        ] {
            assert_eq!(locals(lang, src, "XX"), want, "{lang:?}");
        }
    }

    /// The scope rule the completion list depends on: a binding declared
    /// after the caret is not in scope yet.
    #[test]
    fn declarations_after_the_caret_are_not_visible() {
        let src = "fn main() {\n    XX\n    let after = 1;\n}\n";
        assert!(locals(Lang::Rust, src, "XX").is_empty());
    }

    fn score(q: &str, label: &str) -> Option<i32> {
        fuzzy_score(&q.chars().collect::<Vec<_>>(), label)
    }

    #[test]
    fn fuzzy_prefers_prefix_boundaries_and_runs() {
        assert!(score("gu", "getUser").is_some());
        assert!(score("ug", "getUser").is_none());
        assert!(score("user", "user").unwrap() > score("user", "userName").unwrap());
        assert!(score("usr", "user_service_ref").unwrap() < score("usr", "usr").unwrap());
        assert!(score("gu", "getUser").unwrap() > score("gu", "gnu").unwrap());
        assert!(score("fi", "find").unwrap() > score("fi", "unfit").unwrap());
        assert_eq!(score("", "anything"), Some(0));
        assert!(score("us", "$user").is_some());
    }

    #[test]
    fn member_trigger_recognises_access_operators() {
        assert_eq!(member_trigger("self.", 5), Some("."));
        assert_eq!(member_trigger("$this->", 7), Some("->"));
        assert_eq!(member_trigger("Foo::", 5), Some("::"));
        assert_eq!(member_trigger("x = 1.", 6), None);
        assert_eq!(member_trigger("0..", 3), None);
        assert_eq!(member_trigger("foo ", 4), None);
    }

    #[test]
    fn complete_ranks_fuzzy_and_offers_members_after_dot() {
        let root = std::env::temp_dir().join(format!("bebok-complete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let idx = Arc::new(SymbolIndex::new());
        let text =
            "fn get_user_name() {}\nfn gun() {}\nfn main() {\n    let gadget = 1;\n    gun\n}\n";
        let at = text.find("    gun\n").unwrap() + "    gun".len();
        let req = CompleteRequest {
            path: "a.rs".into(),
            text: text.into(),
            offset: at,
            limit: None,
        };
        let labels: Vec<String> = complete(&root, &idx, &req)
            .items
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(labels.first().map(String::as_str), Some("gun"));
        assert!(labels.contains(&"get_user_name".to_string()));
        assert!(!labels.contains(&"gadget".to_string()));

        let text = "struct S { field: i32 }\nimpl S {\n    fn get(&self) {}\n    fn new() -> S { S { field: 0 } }\n}\nfn helper() {}\nfn main() {\n    let s = 1;\n    s.\n}\n";
        let at = text.find("s.\n").unwrap() + 2;
        let req = CompleteRequest {
            path: "b.rs".into(),
            text: text.into(),
            offset: at,
            limit: None,
        };
        let items = complete(&root, &idx, &req).items;
        assert!(
            items
                .iter()
                .all(|i| i.source != "keyword" && i.source != "local")
        );
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"field") && labels.contains(&"get"));
        // Free functions and associated functions without `self` are not members.
        assert!(!labels.contains(&"helper") && !labels.contains(&"new"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Blocking project scan until the index is built.
    fn built(root: &Path) -> Arc<SymbolIndex> {
        let idx = Arc::new(SymbolIndex::new());
        idx.refresh(root);
        idx
    }

    fn req_at(path: &str, text: &str, marker: &str) -> CompleteRequest {
        CompleteRequest {
            path: path.into(),
            offset: text.find(marker).unwrap() + marker.len(),
            text: text.into(),
            limit: None,
        }
    }

    #[test]
    fn project_symbols_come_only_from_the_same_language_family() {
        let root = std::env::temp_dir().join(format!("bebok-complete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("lib.rs"), "pub fn shared_rust() {}\n").unwrap();
        std::fs::write(root.join("app.ts"), "export function sharedTs() {}\n").unwrap();
        std::fs::write(root.join("old.js"), "function sharedJs() {}\n").unwrap();
        std::fs::write(root.join("x.php"), "<?php\nfunction shared_php() {}\n").unwrap();
        let idx = built(&root);
        let labels = |path: &str, text: &str| -> Vec<String> {
            complete(&root, &idx, &req_at(path, text, "shar"))
                .items
                .into_iter()
                .filter(|i| i.source == "project")
                .map(|i| i.label)
                .collect()
        };
        assert_eq!(labels("main.rs", "fn main() { shar }"), vec!["shared_rust"]);
        let mut web = labels("main.ts", "shar");
        web.sort();
        assert_eq!(web, vec!["sharedJs", "sharedTs"]);
        assert_eq!(labels("y.php", "<?php\nshar"), vec!["shared_php"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn complete_does_not_wait_for_a_running_index_walk() {
        let root = std::env::temp_dir().join(format!("bebok-complete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let idx = Arc::new(SymbolIndex::new());
        // Hold a walk "in progress": a blocking refresh would hang here.
        let walk = idx.clone();
        let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            walk.hold_walk_for_test(|| {
                locked_tx.send(()).unwrap();
                let _ = hold_rx.recv();
            })
        });
        locked_rx.recv().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (r2, i2) = (root.clone(), idx.clone());
        std::thread::spawn(move || {
            let res = complete(&r2, &i2, &req_at("a.rs", "fn local_fn() {}\nloc", "\nloc"));
            let _ = tx.send(res.items.into_iter().map(|i| i.label).collect::<Vec<_>>());
        });
        let labels = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("complete blocked on the index walk");
        assert_eq!(labels.first().map(String::as_str), Some("local_fn"));
        hold_tx.send(()).unwrap();
        holder.join().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn member_completion_lists_the_open_files_members_first() {
        let root = std::env::temp_dir().join(format!("bebok-complete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("other.rs"), "struct O { aaa: i32 }\n").unwrap();
        let idx = built(&root);
        let text = "struct S { zzz: i32 }\nfn main(s: S) {\n    s.\n}\n";
        let items = complete(&root, &idx, &req_at("a.rs", text, "s.")).items;
        let labels: Vec<(&str, &str)> =
            items.iter().map(|i| (i.label.as_str(), i.source)).collect();
        assert_eq!(labels, vec![("zzz", "file"), ("aaa", "project")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The pre-1.16.1 O(n·m²) scorer, kept to prove the O(n·m) one equal.
    fn fuzzy_score_reference(query: &[char], label: &str) -> Option<i32> {
        let chars: Vec<char> = label.trim_start_matches('$').chars().collect();
        let (n, m) = (query.len(), chars.len());
        if n == 0 {
            return Some(0);
        }
        if n > m {
            return None;
        }
        let lower: Vec<char> = chars
            .iter()
            .map(|c| c.to_lowercase().next().unwrap_or(*c))
            .collect();
        let bonus = |j: usize| -> i32 {
            if j == 0 {
                10
            } else if is_boundary(chars[j - 1], chars[j]) {
                8
            } else {
                0
            }
        };
        let mut prev: Vec<Option<i32>> = vec![None; m];
        for (j, slot) in prev.iter_mut().enumerate() {
            if lower[j] == query[0] {
                *slot = Some(16 + bonus(j) - (j as i32).min(5));
            }
        }
        for &q in &query[1..] {
            let mut cur: Vec<Option<i32>> = vec![None; m];
            for j in 1..m {
                if lower[j] != q {
                    continue;
                }
                let mut best: Option<i32> = None;
                for (k, slot) in prev.iter().enumerate().take(j) {
                    let Some(base) = *slot else { continue };
                    let step = if k + 1 == j {
                        16 + bonus(j).max(6)
                    } else {
                        16 + bonus(j) - 2 - ((j - k - 1) as i32).min(8)
                    };
                    best = Some(best.map_or(base + step, |b| b.max(base + step)));
                }
                cur[j] = best;
            }
            prev = cur;
        }
        let best = prev.into_iter().flatten().max()?;
        Some(if n == m { best + 20 } else { best })
    }

    #[test]
    fn linear_fuzzy_score_equals_the_reference() {
        let labels = [
            "getUser",
            "get_user_name",
            "a_very_long_identifier_with_many_parts_and_repeats_aaaa",
            "aXaXaXaXaXaXaXaXaXaXaXaXaXaX",
            "FindInFiles",
            "$request",
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxab",
            "abababababababababababababab",
            "ZażółćGęśląJaźń",
        ];
        let queries = [
            "g",
            "gu",
            "gtusr",
            "aaaa",
            "axa",
            "fif",
            "req",
            "ab",
            "aab",
            "bbb",
            "zgj",
            "xab",
            "vlip",
            "aaaaaaaaaaa",
        ];
        for l in labels {
            for q in queries {
                let q: Vec<char> = q.chars().collect();
                assert_eq!(
                    fuzzy_score(&q, l),
                    fuzzy_score_reference(&q, l),
                    "{l} / {q:?}"
                );
            }
        }
    }

    /// Manual benchmark over this repository (`cargo test -p bebok-core --lib
    /// complete_bench -- --ignored --nocapture`); `BEBOK_BENCH_ROOT` points it
    /// at another project, `BEBOK_BENCH_FILE` at another buffer.
    #[test]
    #[ignore]
    fn complete_bench() {
        let root = std::env::var("BEBOK_BENCH_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
        let root = root.canonicalize().unwrap();
        let file = std::env::var("BEBOK_BENCH_FILE")
            .unwrap_or_else(|_| "engine/crates/bebok-core/src/agent/goto_definition.rs".into());
        let base = std::fs::read_to_string(root.join(&file)).unwrap();
        let idx = Arc::new(SymbolIndex::new());
        let at = base.len() / 2;
        let at = (0..=at).rev().find(|i| base.is_char_boundary(*i)).unwrap();
        let req = |typed: &str| {
            let text = format!("{}\n    {typed}\n{}", &base[..at], &base[at..]);
            CompleteRequest {
                path: file.clone(),
                offset: at + 5 + typed.len(),
                text,
                limit: None,
            }
        };
        let t = std::time::Instant::now();
        let n = complete(&root, &idx, &req("fzsc")).items.len();
        eprintln!("cold first answer: {:?} ({n} items)", t.elapsed());
        while !idx.is_built() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        eprintln!(
            "background index: {:?} ({} files)",
            t.elapsed(),
            idx.file_count()
        );
        for typed in ["f", "fzsc", "req.", "gtUsr", "self.sy"] {
            let r = req(typed);
            let mut times: Vec<std::time::Duration> = (0..30)
                .map(|_| {
                    let t = std::time::Instant::now();
                    let _ = complete(&root, &idx, &r);
                    t.elapsed()
                })
                .collect();
            times.sort();
            eprintln!(
                "warm {typed:>8}: p50 {:?} p95 {:?}",
                times[times.len() / 2],
                times[times.len() * 95 / 100]
            );
        }
    }

    #[test]
    fn prefix_is_identifier_before_caret() {
        assert_eq!(prefix_at("foo.ba", 6, false), "ba");
        assert_eq!(prefix_at("echo $us", 8, true), "$us");
        assert_eq!(prefix_at("echo $us", 8, false), "us");
        assert_eq!(prefix_at("abc", 0, false), "");
    }
}
