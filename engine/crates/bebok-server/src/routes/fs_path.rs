//! Pure helpers behind `POST /fs/resolve` and `POST /fs/reveal`: turn a path
//! mentioned in free text (a model answer, a stack trace, a git diff header)
//! into a real project file, and hand a project path to the OS file manager.
//!
//! Everything here is HTTP-free so it can be unit-tested on a temp tree.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

/// Max paths accepted by one `POST /fs/resolve`.
pub const MAX_RESOLVE_PATHS: usize = 200;
/// Max ranked candidates returned for an `ambiguous` result.
pub const MAX_CANDIDATES: usize = 20;
/// Max files walked when building the suffix-match list.
const MAX_LISTED_FILES: usize = 200_000;
/// How long a project's file list is reused before it is rescanned.
const FILE_LIST_TTL: Duration = Duration::from_secs(30);

/// Outcome of resolving one mentioned path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolveStatus {
    /// `root/<path>` is a file.
    Exact,
    /// Exactly one project file ends with the mentioned path.
    Suffix,
    /// Several project files end with it; see `candidates`.
    Ambiguous,
    /// `root/<path>` is a directory.
    Dir,
    /// Nothing in the project matches (or the path points outside it).
    None,
}

/// One entry of the `POST /fs/resolve` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resolved {
    pub input: String,
    pub status: ResolveStatus,
    /// Project-relative, always `/`-separated; `null` for `none`.
    pub path: Option<String>,
    /// From a trailing `:N` / `:N:M` in the input.
    pub line: Option<usize>,
    /// Ranked matches for `ambiguous` (first = `path`), empty otherwise.
    pub candidates: Vec<String>,
}

/// A mentioned path after normalisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedInput {
    /// Project-relative `/`-separated path (`"."` = the root itself);
    /// `None` when empty, outside the project or containing `..`.
    pub rel: Option<String>,
    pub line: Option<usize>,
}

/// Strip a trailing line reference, returning the rest and the line number.
/// Understood (mirrors the client's `core/line-ref.ts`):
///
/// - `path:12`, `path:12:5` (rustc, gcc, tsc, go, eslint, Java traces),
/// - `path#L12`, `#L12C5`, `#L12-L20` (GitHub / GitLab URLs),
/// - `path(12)`, `path(12,5)` (MSVC, C#),
/// - `path line 12`, `path, line 12`, `path on line 12` (Python, PHP, prose).
///
/// `foo:bar` and `C:` stay untouched.
fn split_line_suffix(s: &str) -> (&str, Option<usize>) {
    if let Some(found) = split_fragment_line(s)
        .or_else(|| split_paren_line(s))
        .or_else(|| split_word_line(s))
    {
        return found;
    }
    split_colon_line(s)
}

fn leading_number(s: &str) -> Option<(usize, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n: usize = s[..end].parse().ok()?;
    (n > 0).then_some((n, &s[end..]))
}

/// `path#L12`, `path#L12C5`, `path#L12-L20`.
fn split_fragment_line(s: &str) -> Option<(&str, Option<usize>)> {
    let i = s.rfind("#L").or_else(|| s.rfind("#l"))?;
    let (line, rest) = leading_number(&s[i + 2..])?;
    let tail_ok = rest
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, 'C' | 'c' | 'L' | 'l' | '-'));
    (i > 0 && tail_ok).then_some((&s[..i], Some(line)))
}

/// `path(12)`, `path(12,5)`, `path (12:5)`.
fn split_paren_line(s: &str) -> Option<(&str, Option<usize>)> {
    let inner = s.strip_suffix(')')?;
    let open = inner.rfind('(')?;
    let (line, rest) = leading_number(inner[open + 1..].trim_start())?;
    let tail_ok = rest
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ',' | ':' | ' ' | '-'));
    let head = s[..open].trim_end();
    (!head.is_empty() && tail_ok).then_some((head, Some(line)))
}

/// `path line 12`, `path, line 12`, `path on line 12`, `path (line 12)`.
fn split_word_line(s: &str) -> Option<(&str, Option<usize>)> {
    // ASCII lowercasing keeps byte offsets, so indices map back onto `s`.
    let lower = s.to_ascii_lowercase();
    let i = lower.rfind("line")?;
    if i == 0 || !matches!(s.as_bytes()[i - 1], b' ' | b'\t' | b',' | b'(') {
        return None;
    }
    let tail = s[i + 4..]
        .trim_start_matches(|c: char| c == '.' || c == ':' || c.is_whitespace())
        .trim_end_matches(['.', ')']);
    let (line, rest) = leading_number(tail)?;
    if !rest.is_empty() {
        return None;
    }
    let mut head = s[..i].trim_end_matches(|c: char| c == ',' || c == '(' || c.is_whitespace());
    for word in [" on", " at", " in"] {
        if head.len() > word.len() && head.to_ascii_lowercase().ends_with(word) {
            head = head[..head.len() - word.len()]
                .trim_end_matches(|c: char| c == ',' || c.is_whitespace());
            break;
        }
    }
    let head = head.trim_end_matches(['"', '\'']);
    (!head.is_empty()).then_some((head, Some(line)))
}

/// `path:12`, `path:12:5`.
fn split_colon_line(s: &str) -> (&str, Option<usize>) {
    fn numeric_tail(s: &str) -> Option<(&str, usize)> {
        let (head, tail) = s.rsplit_once(':')?;
        if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) || head.is_empty() {
            return None;
        }
        Some((head, tail.parse().ok()?))
    }
    match numeric_tail(s) {
        Some((head, n)) => match numeric_tail(head) {
            // `path:line:col` -> the first number is the line.
            Some((head2, line)) => (head2, Some(line)),
            None => (head, Some(n)),
        },
        None => (s, None),
    }
}

/// `true` for `/x`, `//server/x` and `C:/x` (after `\` -> `/`).
fn is_absolute_like(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// Make an absolute `/`-separated path relative to `root`, on a segment
/// boundary. `None` when it lies outside the project.
fn strip_root(abs: &str, root: &Path) -> Option<String> {
    let root_s = root.to_string_lossy().replace('\\', "/");
    let root_s = root_s.trim_end_matches('/');
    if abs.len() < root_s.len() {
        return None;
    }
    let (head, rest) = abs.split_at(root_s.len());
    let same = if cfg!(windows) {
        head.eq_ignore_ascii_case(root_s)
    } else {
        head == root_s
    };
    if !same {
        return None;
    }
    if rest.is_empty() {
        return Some(".".to_string());
    }
    rest.strip_prefix('/').map(str::to_string)
}

/// Normalise one mentioned path: trim, drop surrounding quotes/backticks,
/// split off `:line[:col]`, `\` -> `/`, drop leading `./`, make absolute
/// paths under `root` relative. Paths outside `root`, with a `..` segment or
/// empty after all that yield `rel: None`.
pub fn normalize_input(input: &str, root: &Path) -> NormalizedInput {
    let s = input
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`'))
        .trim();
    let (s, line) = split_line_suffix(s);
    let s = s.replace('\\', "/");
    let rel = if is_absolute_like(&s) {
        strip_root(&s, root)
    } else {
        Some(s)
    };
    let rel = rel.and_then(|r| {
        let mut segs: Vec<&str> = Vec::new();
        for seg in r.split('/') {
            match seg {
                "" | "." => {}
                ".." => return None,
                s => segs.push(s),
            }
        }
        if segs.is_empty() {
            // `"."`/`"./"` mean the root; a blank input means nothing.
            return if r.trim().is_empty() {
                None
            } else {
                Some(".".to_string())
            };
        }
        Some(segs.join("/"))
    });
    NormalizedInput { rel, line }
}

/// Number of trailing path segments `candidate` shares with `rel`.
fn shared_suffix_segments(candidate: &str, rel: &str) -> usize {
    candidate
        .rsplit('/')
        .zip(rel.rsplit('/'))
        .take_while(|(a, b)| a == b)
        .count()
}

/// Project files that end with `rel` on a segment boundary
/// (`candidate == rel` or `candidate` ends with `/<rel>`).
pub fn suffix_matches(files: &[String], rel: &str) -> Vec<String> {
    let tail = format!("/{rel}");
    files
        .iter()
        .filter(|c| c.as_str() == rel || c.ends_with(&tail))
        .cloned()
        .collect()
}

/// Order candidates best-first: longer matched suffix (more segments), then
/// shorter candidate path, then lexicographically.
pub fn rank_candidates(rel: &str, mut candidates: Vec<String>) -> Vec<String> {
    candidates.sort_by(|a, b| {
        shared_suffix_segments(b, rel)
            .cmp(&shared_suffix_segments(a, rel))
            .then(a.len().cmp(&b.len()))
            .then(a.cmp(b))
    });
    candidates
}

/// Project-relative `/` path -> absolute path with native separators.
pub fn abs_path(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .fold(root.to_path_buf(), |p, s| p.join(s))
}

/// Exact lookup of `rel` under `root` (guarded by the explorer path check).
fn exact_status(root: &Path, rel: &str) -> Option<ResolveStatus> {
    bebok_core::explorer::validate_rel(root, rel).ok()?;
    let meta = std::fs::metadata(abs_path(root, rel)).ok()?;
    if meta.is_dir() {
        Some(ResolveStatus::Dir)
    } else if meta.is_file() {
        Some(ResolveStatus::Exact)
    } else {
        None
    }
}

/// Exact, then suffix match for one normalised relative path.
fn resolve_rel(
    root: &Path,
    rel: &str,
    files: &mut dyn FnMut() -> Arc<Vec<String>>,
) -> Option<(ResolveStatus, String, Vec<String>)> {
    if let Some(status) = exact_status(root, rel) {
        return Some((status, rel.to_string(), Vec::new()));
    }
    if rel == "." {
        return None;
    }
    let list = files();
    let ranked = rank_candidates(rel, suffix_matches(&list, rel));
    match ranked.len() {
        0 => None,
        1 => Some((ResolveStatus::Suffix, ranked[0].clone(), Vec::new())),
        _ => {
            let best = ranked[0].clone();
            let mut top = ranked;
            top.truncate(MAX_CANDIDATES);
            Some((ResolveStatus::Ambiguous, best, top))
        }
    }
}

/// Resolve one mentioned path against `root`. `files` lazily supplies the
/// project file list (only called when the exact lookup misses).
pub fn resolve_one(
    root: &Path,
    input: &str,
    files: &mut dyn FnMut() -> Arc<Vec<String>>,
) -> Resolved {
    let NormalizedInput { rel, line } = normalize_input(input, root);
    let none = |line| Resolved {
        input: input.to_string(),
        status: ResolveStatus::None,
        path: None,
        line,
        candidates: Vec::new(),
    };
    let Some(rel) = rel else {
        return none(line);
    };
    let found = resolve_rel(root, &rel, files).or_else(|| {
        // `a/src/x.rs` / `b/src/x.rs` from a git diff header.
        let stripped = rel.strip_prefix("a/").or_else(|| rel.strip_prefix("b/"))?;
        resolve_rel(root, stripped, files)
    });
    match found {
        Some((status, path, candidates)) => Resolved {
            input: input.to_string(),
            status,
            path: Some(path),
            line: if status == ResolveStatus::Dir {
                None
            } else {
                line
            },
            candidates,
        },
        None => none(line),
    }
}

type FileCache = Mutex<HashMap<PathBuf, (Instant, Arc<Vec<String>>)>>;

fn file_cache() -> &'static FileCache {
    static CACHE: OnceLock<FileCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Project file list (gitignore-aware), cached per root for ~30 s so chat
/// messages full of paths do not rescan the tree each time. Blocking I/O:
/// call from `spawn_blocking`.
pub fn cached_files(root: &Path) -> Arc<Vec<String>> {
    if let Ok(cache) = file_cache().lock()
        && let Some((at, files)) = cache.get(root)
        && at.elapsed() < FILE_LIST_TTL
    {
        return files.clone();
    }
    let (files, _truncated) = bebok_core::agent::project_search::list_files(root, MAX_LISTED_FILES);
    let files = Arc::new(files);
    if let Ok(mut cache) = file_cache().lock() {
        cache.retain(|_, (at, _)| at.elapsed() < FILE_LIST_TTL);
        cache.insert(root.to_path_buf(), (Instant::now(), files.clone()));
    }
    files
}

/// Spawn `program [pre_args] <abs>` without a shell, detached from our
/// stdio. The child is reaped on a background thread so it never lingers as
/// a zombie; the caller does not wait for it.
fn spawn_detached(program: &str, pre_args: &[&str], abs: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .args(pre_args)
        .arg(abs)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Open `abs` in the OS file manager: `explorer.exe` on Windows, `open` on
/// macOS, `xdg-open` (falling back to `gio open`) elsewhere.
pub fn open_in_file_manager(abs: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        spawn_detached("explorer.exe", &[], abs)
    }
    #[cfg(target_os = "macos")]
    {
        spawn_detached("open", &[], abs)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        spawn_detached("xdg-open", &[], abs).or_else(|_| spawn_detached("gio", &["open"], abs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::common::remove_test_dir;

    fn tree() -> PathBuf {
        let root = std::env::temp_dir().join(format!("bebok-resolve-{}", uuid::Uuid::new_v4()));
        for f in [
            "app/design/frontend/base/default/template/sf/kawy/listing.phtml",
            "src/lib.rs",
            "engine/src/main.rs",
            "crates/a/src/mod.rs",
            "crates/b/src/mod.rs",
            "deep/x/crates/b/src/mod.rs",
            "docs/readme.md",
        ] {
            let p = abs_path(&root, f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
        }
        root
    }

    fn resolve(root: &Path, input: &str) -> Resolved {
        let root_owned = root.to_path_buf();
        let mut files =
            move || Arc::new(bebok_core::agent::project_search::list_files(&root_owned, 10_000).0);
        resolve_one(root, input, &mut files)
    }

    #[test]
    fn normalize_strips_quotes_line_and_prefixes() {
        let root = Path::new("/proj");
        let n = normalize_input("  `./././src/lib.rs:12:5`  ", root);
        assert_eq!(n.rel.as_deref(), Some("src/lib.rs"));
        assert_eq!(n.line, Some(12));
        let n = normalize_input("\"engine\\src\\main.rs:42\"", root);
        assert_eq!(n.rel.as_deref(), Some("engine/src/main.rs"));
        assert_eq!(n.line, Some(42));
        let n = normalize_input("foo:bar", root);
        assert_eq!(n.rel.as_deref(), Some("foo:bar"));
        assert_eq!(n.line, None);
        // Other line syntaxes (compilers, stack traces, prose).
        for (input, rel, line) in [
            ("src/a.rs#L23", "src/a.rs", 23),
            ("src/a.rs#L23C5", "src/a.rs", 23),
            ("src/a.rs#L23-L30", "src/a.rs", 23),
            ("src/Foo.cs(23,5)", "src/Foo.cs", 23),
            ("src/Foo.cs (23)", "src/Foo.cs", 23),
            ("src/a.py, line 23", "src/a.py", 23),
            ("src/a.php on line 9", "src/a.php", 9),
            ("src/a.pl line 7.", "src/a.pl", 7),
            ("src/a.rs (line 4)", "src/a.rs", 4),
            ("./question_tool.rs:23", "question_tool.rs", 23),
        ] {
            let n = normalize_input(input, root);
            assert_eq!(n.rel.as_deref(), Some(rel), "{input}");
            assert_eq!(n.line, Some(line), "{input}");
        }
        // Not a line reference: `line` as part of a name, no number.
        let n = normalize_input("src/pipeline.rs", root);
        assert_eq!(n.rel.as_deref(), Some("src/pipeline.rs"));
        assert_eq!(n.line, None);
        let n = normalize_input("docs/line notes.md", root);
        assert_eq!(n.line, None);
        assert_eq!(normalize_input("   ", root).rel, None);
        assert_eq!(normalize_input("``", root).rel, None);
        assert_eq!(normalize_input("../etc/passwd", root).rel, None);
        assert_eq!(normalize_input("src/../../x", root).rel, None);
        assert_eq!(normalize_input("/etc/passwd", root).rel, None);
        assert_eq!(normalize_input("/project/x", root).rel, None);
        assert_eq!(
            normalize_input("/proj/src/lib.rs:3", root).rel.as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(normalize_input("/proj", root).rel.as_deref(), Some("."));
    }

    #[test]
    fn ranking_prefers_shorter_then_lexicographic() {
        let ranked = rank_candidates(
            "src/mod.rs",
            vec![
                "deep/x/crates/b/src/mod.rs".into(),
                "crates/b/src/mod.rs".into(),
                "crates/a/src/mod.rs".into(),
            ],
        );
        assert_eq!(
            ranked,
            vec![
                "crates/a/src/mod.rs",
                "crates/b/src/mod.rs",
                "deep/x/crates/b/src/mod.rs"
            ]
        );
    }

    #[test]
    fn resolves_against_a_real_tree() {
        let root = tree();

        let r = resolve(&root, "src/lib.rs");
        assert_eq!(r.status, ResolveStatus::Exact);
        assert_eq!(r.path.as_deref(), Some("src/lib.rs"));
        assert!(r.candidates.is_empty());

        let r = resolve(&root, "template/sf/kawy/listing.phtml");
        assert_eq!(r.status, ResolveStatus::Suffix);
        assert_eq!(
            r.path.as_deref(),
            Some("app/design/frontend/base/default/template/sf/kawy/listing.phtml")
        );

        // Segment boundary only: `ain.rs` must not hit `main.rs`.
        assert_eq!(resolve(&root, "ain.rs").status, ResolveStatus::None);

        let r = resolve(&root, "src/mod.rs:42");
        assert_eq!(r.status, ResolveStatus::Ambiguous);
        assert_eq!(r.line, Some(42));
        assert_eq!(r.path.as_deref(), Some("crates/a/src/mod.rs"));
        assert_eq!(
            r.candidates,
            vec![
                "crates/a/src/mod.rs",
                "crates/b/src/mod.rs",
                "deep/x/crates/b/src/mod.rs"
            ]
        );

        let r = resolve(&root, "b/src/mod.rs");
        assert_eq!(r.status, ResolveStatus::Ambiguous);
        assert_eq!(r.path.as_deref(), Some("crates/b/src/mod.rs"));

        let r = resolve(&root, "docs");
        assert_eq!(r.status, ResolveStatus::Dir);
        assert_eq!(r.path.as_deref(), Some("docs"));

        let r = resolve(&root, "engine/src/main.rs:42:7");
        assert_eq!(r.status, ResolveStatus::Exact);
        assert_eq!(r.line, Some(42));

        let r = resolve(&root, "engine\\src\\main.rs");
        assert_eq!(r.status, ResolveStatus::Exact);
        assert_eq!(r.path.as_deref(), Some("engine/src/main.rs"));

        // Leading `a/` from a git diff header.
        let r = resolve(&root, "a/engine/src/main.rs");
        assert_eq!(r.status, ResolveStatus::Exact);
        assert_eq!(r.path.as_deref(), Some("engine/src/main.rs"));
        let r = resolve(&root, "b/docs/readme.md:3");
        assert_eq!(r.status, ResolveStatus::Exact);
        assert_eq!(r.path.as_deref(), Some("docs/readme.md"));
        assert_eq!(r.line, Some(3));

        let r = resolve(&root, "../src/lib.rs");
        assert_eq!(r.status, ResolveStatus::None);
        assert_eq!(r.path, None);

        let outside = std::env::temp_dir().join("elsewhere").join("lib.rs");
        let r = resolve(&root, &outside.to_string_lossy());
        assert_eq!(r.status, ResolveStatus::None);

        let inside = abs_path(&root, "src/lib.rs");
        let r = resolve(&root, &format!("{}:9", inside.to_string_lossy()));
        assert_eq!(r.status, ResolveStatus::Exact);
        assert_eq!(r.path.as_deref(), Some("src/lib.rs"));
        assert_eq!(r.line, Some(9));

        let json = serde_json::to_value(resolve(&root, "nope.rs")).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "input": "nope.rs", "status": "none", "path": null,
                "line": null, "candidates": []
            })
        );

        remove_test_dir(&root);
    }
}
