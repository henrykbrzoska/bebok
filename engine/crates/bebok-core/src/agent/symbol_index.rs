//! In-memory project symbol index for editor completion (`POST /fs/complete`)
//! and Explorer "Go to Symbol" (`GET /fs/symbols`).
//!
//! `goto_definition::find_symbols` re-parses the whole project on every call,
//! which is fine for Ctrl+Shift+F but too slow per keystroke. This keeps
//! `rel path → (mtime, size, symbols)` per instance:
//!
//! - built **off the request path**: [`SymbolIndex::refresh_in_background`]
//!   schedules a walk on a background thread (at most one at a time, at most
//!   once per [`REFRESH_EVERY`]) and returns at once, so completion answers
//!   from whatever is indexed and never waits for a walk;
//! - a file is re-parsed only when its mtime or size changed, so agent writes
//!   and external edits are picked up on the next walk;
//! - [`SymbolIndex::reindex_file`] re-parses one file right after an editor
//!   save, without a full walk;
//! - symbols are bucketed by language family ([`LangFamily`]) with the
//!   lowercase name computed once, so a keystroke scans only the symbols of
//!   the open file's language and allocates nothing per candidate.
//!
//! It also caches the last parsed editor buffer ([`SymbolIndex::buffer`]):
//! a request with an unchanged buffer (caret move, re-trigger) is not parsed
//! again. Respects `.gitignore` and the same file cap as the other symbol
//! searches.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tree_sitter::Tree;

use super::goto_definition::{self, Lang, LangFamily, SymbolHit};

/// Minimum time between two project walks.
const REFRESH_EVERY: Duration = Duration::from_secs(5);
/// Same cap as `find_symbols` / `find_definitions`.
const MAX_FILES: usize = 20_000;

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

/// One indexed symbol with its lowercase name (computed once at index time).
pub(crate) struct NameEntry {
    pub lower: Box<str>,
    pub hit: SymbolHit,
}

/// The symbols of one file. Never empty inside a bucket.
pub(crate) type FileSymbols = Arc<[NameEntry]>;

/// Every file of one language family that has symbols.
pub(crate) type Bucket = Arc<Vec<FileSymbols>>;

struct Entry {
    stamp: Stamp,
    family: LangFamily,
    names: FileSymbols,
}

#[derive(Default)]
struct State {
    files: HashMap<String, Entry>,
    buckets: HashMap<LangFamily, Bucket>,
    refreshed_at: Option<Instant>,
}

impl State {
    /// Rebuild the buckets of `families` from `files` (Arc clones only).
    fn rebuild(&mut self, families: &HashSet<LangFamily>) {
        for fam in families {
            let bucket: Vec<FileSymbols> = self
                .files
                .values()
                .filter(|e| e.family == *fam && !e.names.is_empty())
                .map(|e| e.names.clone())
                .collect();
            self.buckets.insert(*fam, Arc::new(bucket));
        }
    }
}

/// Last parsed editor buffer.
struct BufferCache {
    rel: String,
    hash: u64,
    tree: Tree,
    symbols: Arc<Vec<SymbolHit>>,
}

/// Process-held per instance (`Instance::symbols`).
#[derive(Default)]
pub struct SymbolIndex {
    state: Mutex<State>,
    /// Serialises project walks (background and blocking).
    walk: Mutex<()>,
    /// A background walk is scheduled or running.
    building: AtomicBool,
    buffer: Mutex<Option<BufferCache>>,
}

impl std::fmt::Debug for SymbolIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SymbolIndex").finish_non_exhaustive()
    }
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(Stamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// Parse one file into an index entry (`None` = unreadable / unsupported).
fn parse_entry(path: &Path, rel: &str, stamp: Stamp) -> Option<Entry> {
    let family = Lang::from_path(rel)?.family();
    let content = std::fs::read_to_string(path).ok()?;
    let names: Vec<NameEntry> = goto_definition::symbols_in_file(rel, &content)
        .into_iter()
        .map(|hit| NameEntry {
            lower: hit.name.to_lowercase().into_boxed_str(),
            hit,
        })
        .collect();
    Some(Entry {
        stamp,
        family,
        names: names.into(),
    })
}

impl SymbolIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// True once the first project walk has finished.
    pub fn is_built(&self) -> bool {
        self.state.lock().unwrap().refreshed_at.is_some()
    }

    fn due(&self) -> bool {
        let st = self.state.lock().unwrap();
        !st.refreshed_at.is_some_and(|t| t.elapsed() < REFRESH_EVERY)
    }

    /// Schedule a walk on a background thread when one is due; returns
    /// immediately. Call it when a project is opened (warm-up) and from every
    /// completion request (cheap when nothing is due).
    pub fn refresh_in_background(self: &Arc<Self>, root: &Path) {
        if !self.due() || self.building.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        let root: PathBuf = root.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("bebok-symbols".into())
            .spawn(move || {
                me.refresh(&root);
                me.building.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.building.store(false, Ordering::Release);
        }
    }

    /// Bring the index up to date with the files under `root`.
    ///
    /// Blocking (walks and parses); call from `spawn_blocking` or a thread.
    /// A no-op when the last walk happened less than [`REFRESH_EVERY`] ago.
    /// The state lock is held only to diff and publish, never while parsing.
    pub fn refresh(&self, root: &Path) {
        let _walk = self.walk.lock().unwrap();
        if !self.due() {
            return;
        }
        let started = Instant::now();
        let (files, _) =
            goto_definition::source_files(root, &goto_definition::source_exts(), MAX_FILES);
        let stamped: Vec<(PathBuf, String, Stamp)> = files
            .into_iter()
            .filter_map(|(path, rel)| stamp_of(&path).map(|s| (path, rel, s)))
            .collect();

        let (stale, removed) = {
            let st = self.state.lock().unwrap();
            let stale: Vec<&(PathBuf, String, Stamp)> = stamped
                .iter()
                .filter(|(_, rel, s)| st.files.get(rel).is_none_or(|e| e.stamp != *s))
                .collect();
            let alive: HashSet<&str> = stamped.iter().map(|(_, r, _)| r.as_str()).collect();
            let removed: Vec<String> = st
                .files
                .keys()
                .filter(|k| !alive.contains(k.as_str()))
                .cloned()
                .collect();
            (stale, removed)
        };
        let parsed: Vec<(String, Entry)> = stale
            .iter()
            .filter_map(|(path, rel, s)| {
                parse_entry(path, rel, s.clone()).map(|e| (rel.clone(), e))
            })
            .collect();

        let mut st = self.state.lock().unwrap();
        let mut changed: HashSet<LangFamily> = HashSet::new();
        for rel in &removed {
            if let Some(e) = st.files.remove(rel) {
                changed.insert(e.family);
            }
        }
        let n_parsed = parsed.len();
        for (rel, e) in parsed {
            changed.insert(e.family);
            st.files.insert(rel, e);
        }
        st.rebuild(&changed);
        st.refreshed_at = Some(Instant::now());
        tracing::debug!(
            target: "bebok::complete",
            files = st.files.len(),
            parsed = n_parsed,
            removed = removed.len(),
            ms = started.elapsed().as_millis() as u64,
            "symbol index refreshed"
        );
    }

    /// Re-parse one project-relative file now (after an editor save); a
    /// vanished or unsupported file is dropped. No project walk.
    pub fn reindex_file(&self, root: &Path, rel: &str) {
        let rel = rel.replace('\\', "/");
        let Some(family) = Lang::from_path(&rel).map(Lang::family) else {
            return;
        };
        let path = root.join(&rel);
        let entry = stamp_of(&path).and_then(|s| parse_entry(&path, &rel, s));
        let mut st = self.state.lock().unwrap();
        match entry {
            Some(e) => {
                st.files.insert(rel, e);
            }
            None => {
                st.files.remove(&rel);
            }
        }
        st.rebuild(&HashSet::from([family]));
    }

    /// Symbols of one language family (shared, no copy). Empty until the
    /// first walk has finished.
    pub(crate) fn bucket(&self, family: LangFamily) -> Option<Bucket> {
        self.state.lock().unwrap().buckets.get(&family).cloned()
    }

    /// Parse tree and definitions of an editor buffer, reusing the previous
    /// result when `rel` and `text` did not change.
    pub(crate) fn buffer(
        &self,
        lang: Lang,
        rel: &str,
        text: &str,
    ) -> Option<(Tree, Arc<Vec<SymbolHit>>)> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let hash = h.finish();
        if let Some(c) = self.buffer.lock().unwrap().as_ref()
            && c.hash == hash
            && c.rel == rel
        {
            return Some((c.tree.clone(), c.symbols.clone()));
        }
        let tree = goto_definition::parse(lang, text)?;
        let symbols = Arc::new(goto_definition::symbols_in_tree(lang, &tree, rel, text));
        *self.buffer.lock().unwrap() = Some(BufferCache {
            rel: rel.to_string(),
            hash,
            tree: tree.clone(),
            symbols: symbols.clone(),
        });
        Some((tree, symbols))
    }

    /// Indexed symbols (all languages) whose name contains `query` as a
    /// case-insensitive subsequence (Explorer "Go to Class / Symbol": `FiF`
    /// finds `FindInFiles`). Ranked exact → prefix → substring → subsequence,
    /// then shorter names, name, path and line; the client re-scores the list.
    pub fn fuzzy(&self, query: &str, limit: usize) -> Vec<SymbolHit> {
        let needle: Vec<char> = query
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '*')
            .flat_map(char::to_lowercase)
            .collect();
        if needle.is_empty() {
            return Vec::new();
        }
        let needle_str: String = needle.iter().collect();
        let tier = |lower: &str| -> Option<u8> {
            if lower == needle_str {
                Some(0)
            } else if lower.starts_with(&needle_str) {
                Some(1)
            } else if lower.contains(&needle_str) {
                Some(2)
            } else {
                is_subsequence(&needle, lower).then_some(3)
            }
        };
        let buckets: Vec<Bucket> = self
            .state
            .lock()
            .unwrap()
            .buckets
            .values()
            .cloned()
            .collect();
        let mut out: Vec<(u8, &SymbolHit)> = Vec::new();
        for file in buckets.iter().flat_map(|b| b.iter()) {
            for n in file.iter() {
                if let Some(t) = tier(&n.lower) {
                    out.push((t, &n.hit));
                }
            }
        }
        out.sort_by(|(ta, a), (tb, b)| {
            ta.cmp(tb)
                .then(a.name.len().cmp(&b.name.len()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
                .then(a.line.cmp(&b.line))
        });
        out.into_iter()
            .take(limit)
            .map(|(_, h)| h.clone())
            .collect()
    }

    /// Run `f` while holding the walk lock (simulates a slow walk).
    #[cfg(test)]
    pub(crate) fn hold_walk_for_test(&self, f: impl FnOnce()) {
        let _walk = self.walk.lock().unwrap();
        f();
    }

    /// Number of indexed files (diagnostics / tests).
    pub fn file_count(&self) -> usize {
        self.state.lock().unwrap().files.len()
    }
}

/// `needle` (lowercase chars) appears in order inside `lower`.
pub(crate) fn is_subsequence(needle: &[char], lower: &str) -> bool {
    let mut it = needle.iter().peekable();
    for c in lower.chars() {
        match it.peek() {
            Some(&&n) if n == c => {
                it.next();
            }
            None => return true,
            _ => {}
        }
    }
    it.peek().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("bebok-symidx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn fuzzy_matches_camel_humps_and_ranks_prefix_first() {
        let root = temp_root();
        std::fs::write(
            root.join("lib.rs"),
            "pub struct FindInFiles;\npub struct Fif;\npub fn unrelated() {}\n",
        )
        .unwrap();
        let idx = SymbolIndex::new();
        idx.refresh(&root);
        let names: Vec<String> = idx.fuzzy("fif", 10).into_iter().map(|h| h.name).collect();
        assert_eq!(names, vec!["Fif".to_string(), "FindInFiles".to_string()]);
        assert!(idx.fuzzy("zzz", 10).is_empty());
        assert!(idx.fuzzy("  ", 10).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn buckets_are_per_language_family_and_reindex_updates_one_file() {
        let root = temp_root();
        std::fs::write(root.join("a.rs"), "pub fn rust_only() {}\n").unwrap();
        std::fs::write(root.join("b.ts"), "export function tsOnly() {}\n").unwrap();
        std::fs::write(root.join("c.js"), "function jsToo() {}\n").unwrap();
        let idx = SymbolIndex::new();
        idx.refresh(&root);
        let names = |fam| -> Vec<String> {
            let mut v: Vec<String> = idx
                .bucket(fam)
                .map(|b| {
                    b.iter()
                        .flat_map(|f| f.iter().map(|n| n.hit.name.clone()))
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            v
        };
        assert_eq!(names(LangFamily::Rust), vec!["rust_only"]);
        assert_eq!(names(LangFamily::Web), vec!["jsToo", "tsOnly"]);
        assert!(names(LangFamily::Php).is_empty());

        std::fs::write(root.join("a.rs"), "pub fn renamed() {}\n").unwrap();
        idx.reindex_file(&root, "a.rs");
        assert_eq!(names(LangFamily::Rust), vec!["renamed"]);
        std::fs::remove_file(root.join("a.rs")).unwrap();
        idx.reindex_file(&root, "a.rs");
        assert!(names(LangFamily::Rust).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn background_refresh_builds_the_index() {
        let root = temp_root();
        std::fs::write(root.join("a.rs"), "pub fn warm() {}\n").unwrap();
        let idx = Arc::new(SymbolIndex::new());
        idx.refresh_in_background(&root);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !idx.is_built() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(idx.is_built());
        assert_eq!(idx.file_count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn buffer_parse_is_cached_per_text() {
        let idx = SymbolIndex::new();
        let (_, a) = idx.buffer(Lang::Rust, "x.rs", "fn one() {}").unwrap();
        let (_, b) = idx.buffer(Lang::Rust, "x.rs", "fn one() {}").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let (_, c) = idx.buffer(Lang::Rust, "x.rs", "fn two() {}").unwrap();
        assert_eq!(c[0].name, "two");
    }

    #[test]
    fn subsequence() {
        let q = |s: &str| s.chars().collect::<Vec<_>>();
        assert!(is_subsequence(&q("gu"), "getuser"));
        assert!(!is_subsequence(&q("ug"), "gu"));
        assert!(is_subsequence(&q(""), "x"));
        assert!(!is_subsequence(&q("abc"), "ab"));
    }
}
