//! Built-in code index: one lazily-created [`bebok_index`] backend per
//! project directory.
//!
//! Replaces the former `bebok-index` stdio plugin. Callers (agent tools,
//! the auto-rescan hook, Find in Files, the `/code-index/*` routes) go
//! through [`CodeIndexManager::global`]; responses keep the plugin's JSON
//! shape (`{ ok, status, files, symbols, directory }` /
//! `{ ok, results: [{ path, score }], directory }`) so clients need no
//! translation.
//!
//! The switch is `code_index.enabled` (default on) plus the
//! `BEBOK_NO_INDEX=1` kill-switch. A disabled project never spawns a backend
//! (zero I/O) and a running one is dropped when the switch flips off.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bebok_index::{
    CODE_INDEX_DISABLED, CODE_INDEX_READY, CodeIndexBackend, StatusCallback,
    factory::spawn_default_backend,
};
use serde_json::{Value, json};

use crate::config::ResolvedConfig;

pub use bebok_index::{index_dir_for, indexing_disabled};

/// Default hit limit when a search carries no `limit`.
pub const DEFAULT_LIMIT: usize = 5;
/// How long `search` waits for the first build before giving up.
pub const QUERY_WAIT_TOTAL_MS: u64 = 25_000;
/// Poll interval while waiting for `ready`.
const QUERY_POLL_MS: u64 = 100;

/// Effective index settings for one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexSettings {
    /// `code_index.enabled` with the `BEBOK_NO_INDEX` kill-switch applied.
    pub enabled: bool,
    /// `code_index.max_files` scan cap.
    pub max_files: usize,
}

impl IndexSettings {
    /// Settings derived from a resolved config (kill-switch applied).
    pub fn from_config(cfg: &ResolvedConfig) -> Self {
        Self {
            enabled: cfg.code_index.enabled && !bebok_index::indexing_disabled(),
            max_files: cfg.code_index.max_files,
        }
    }

    /// Settings for `root`, read from the config DB.
    pub fn for_root(root: &Path) -> Self {
        Self::from_config(&crate::config::load(root))
    }
}

struct Entry {
    backend: Arc<dyn CodeIndexBackend>,
    max_files: usize,
}

/// Process-wide registry of per-project index backends.
pub struct CodeIndexManager {
    backends: Mutex<HashMap<String, Entry>>,
    /// Index storage root override (tests); `None` = [`bebok_index::index_dir_for`].
    storage: Option<PathBuf>,
}

fn directory_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

fn err(msg: impl Into<String>) -> Value {
    json!({ "ok": false, "error": msg.into() })
}

impl CodeIndexManager {
    fn new(storage: Option<PathBuf>) -> Self {
        Self {
            backends: Mutex::new(HashMap::new()),
            storage,
        }
    }

    /// The process-wide manager.
    pub fn global() -> &'static CodeIndexManager {
        static GLOBAL: OnceLock<CodeIndexManager> = OnceLock::new();
        GLOBAL.get_or_init(|| CodeIndexManager::new(None))
    }

    fn index_dir(&self, directory: &str) -> PathBuf {
        match &self.storage {
            Some(base) => base.join(
                bebok_index::index_dir_for(directory)
                    .file_name()
                    .unwrap_or_default(),
            ),
            None => bebok_index::index_dir_for(directory),
        }
    }

    /// Whether the index is on for `root` (config + kill-switch).
    pub fn is_enabled(root: &Path) -> bool {
        IndexSettings::for_root(root).enabled
    }

    /// Backend for `root`, created on first use. `None` when disabled (any
    /// running backend is dropped, which stops its worker). A changed
    /// `max_files` recreates the backend.
    fn backend(&self, root: &Path, settings: IndexSettings) -> Option<Arc<dyn CodeIndexBackend>> {
        let key = directory_key(root);
        let mut map = self.backends.lock().unwrap();
        if !settings.enabled {
            map.remove(&key);
            return None;
        }
        if let Some(entry) = map.get(&key)
            && entry.max_files == settings.max_files
        {
            return Some(entry.backend.clone());
        }
        let index_dir = self.index_dir(&key);
        let noop: StatusCallback = Arc::new(|_| {});
        let backend = spawn_default_backend(
            root.to_path_buf(),
            index_dir,
            Vec::new(),
            settings.max_files,
            true,
            noop,
        );
        map.insert(
            key,
            Entry {
                backend: backend.clone(),
                max_files: settings.max_files,
            },
        );
        Some(backend)
    }

    fn status_json(root: &Path, backend: Option<&Arc<dyn CodeIndexBackend>>) -> Value {
        let (status, files, symbols) = match backend {
            Some(b) => {
                let s = b.status();
                (s.status, s.files, s.symbols)
            }
            None => (CODE_INDEX_DISABLED.to_string(), 0, 0),
        };
        json!({
            "ok": true,
            "status": status,
            "files": files,
            "symbols": symbols,
            "directory": directory_key(root),
        })
    }

    /// `{ ok, status, files, symbols, directory }`; starts the first build
    /// when the index is enabled and not yet created.
    pub fn status(&self, root: &Path, settings: IndexSettings) -> Value {
        let backend = self.backend(root, settings);
        Self::status_json(root, backend.as_ref())
    }

    /// Full-text search. Waits up to [`QUERY_WAIT_TOTAL_MS`] for the first
    /// build. Returns `{ ok, results: [{ path, score }], directory }` or
    /// `{ ok: false, error }`.
    pub async fn search(
        &self,
        root: &Path,
        settings: IndexSettings,
        query: &str,
        extension: Option<&str>,
        limit: usize,
    ) -> Value {
        let query = query.trim();
        if query.is_empty() {
            return err("query must not be empty");
        }
        let Some(backend) = self.backend(root, settings) else {
            return err("code index is disabled");
        };
        let mut waited = 0u64;
        loop {
            let state = backend.status().status;
            if state == CODE_INDEX_READY {
                break;
            }
            if state == CODE_INDEX_DISABLED {
                // The orchestrator parks as `disabled` when a build failed.
                return err("code index build failed");
            }
            if waited >= QUERY_WAIT_TOTAL_MS {
                return err("index not ready (still indexing)");
            }
            tokio::time::sleep(Duration::from_millis(QUERY_POLL_MS)).await;
            waited += QUERY_POLL_MS;
        }
        match backend.query(query, extension, limit).await {
            Ok(hits) => json!({
                "ok": true,
                "results": hits
                    .iter()
                    .map(|h| json!({ "path": h.path.replace('\\', "/"), "score": h.score }))
                    .collect::<Vec<_>>(),
                "directory": directory_key(root),
            }),
            Err(e) => err(e.to_string()),
        }
    }

    /// Trigger a full rebuild; returns the status snapshot.
    pub fn rebuild(&self, root: &Path, settings: IndexSettings) -> Value {
        let backend = self.backend(root, settings);
        if let Some(b) = &backend {
            b.rebuild();
        }
        Self::status_json(root, backend.as_ref())
    }

    /// Drop the backend of `root` (stops its worker); the next use while
    /// enabled creates a fresh one over the persisted index.
    pub fn release(&self, root: &Path) {
        self.backends.lock().unwrap().remove(&directory_key(root));
    }

    /// Nudge a debounced incremental rescan after a file change. A project
    /// whose index was never created is left alone: its first build scans
    /// everything anyway.
    pub fn notify(&self, root: &Path, settings: IndexSettings, rel_path: Option<&str>) {
        if !settings.enabled {
            self.release(root);
            return;
        }
        let backend = self
            .backends
            .lock()
            .unwrap()
            .get(&directory_key(root))
            .map(|e| e.backend.clone());
        if let Some(b) = backend {
            b.notify_changed(rel_path);
        }
    }

    /// Project-relative paths ranked best for `query` (empty when the index
    /// is disabled, not ready or the query fails). Used by Find in Files.
    pub async fn ranked_paths(
        &self,
        root: &Path,
        settings: IndexSettings,
        query: &str,
        limit: usize,
    ) -> Vec<String> {
        if query.trim().is_empty() || !settings.enabled {
            return Vec::new();
        }
        let value = self.search(root, settings, query, None, limit).await;
        value
            .get("results")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r.get("path").and_then(|p| p.as_str()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("bebok-cim-{tag}-{}", uuid::Uuid::new_v4()))
    }

    const ON: IndexSettings = IndexSettings {
        enabled: true,
        max_files: 1000,
    };
    const OFF: IndexSettings = IndexSettings {
        enabled: false,
        max_files: 1000,
    };

    #[tokio::test]
    async fn disabled_reports_status_and_refuses_search() {
        let base = tmp("off");
        let root = base.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let m = CodeIndexManager::new(Some(base.join("idx")));
        let s = m.status(&root, OFF);
        assert_eq!(s["ok"], true);
        assert_eq!(s["status"], "disabled");
        assert_eq!(s["directory"], root.to_string_lossy().as_ref());
        let r = m.search(&root, OFF, "x", None, 5).await;
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().contains("disabled"), "{r}");
        assert!(m.ranked_paths(&root, OFF, "x", 5).await.is_empty());
        // Nothing was written for a disabled project.
        assert!(!base.join("idx").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn empty_query_is_rejected() {
        let m = CodeIndexManager::new(Some(tmp("empty")));
        let r = m.search(Path::new("/tmp"), ON, "   ", None, 5).await;
        assert_eq!(r["ok"], false);
    }

    #[tokio::test]
    async fn indexes_searches_and_drops_on_disable() {
        let base = tmp("live");
        let root = base.join("proj");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src").join("main.rs"), "fn managerprobefn() {}").unwrap();
        std::fs::write(root.join("src").join("other.ts"), "managerprobefn()").unwrap();
        let m = CodeIndexManager::new(Some(base.join("idx")));

        // search waits for the first build itself.
        let r = m.search(&root, ON, "managerprobefn", None, 5).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["results"].as_array().unwrap().len(), 2);
        let r = m.search(&root, ON, "managerprobefn", Some("rs"), 5).await;
        assert_eq!(r["results"][0]["path"], "src/main.rs");
        assert_eq!(r["results"].as_array().unwrap().len(), 1);
        let s = m.status(&root, ON);
        assert_eq!(s["status"], "ready");
        assert_eq!(s["files"], 2);

        // A file written after the build shows up after notify.
        std::fs::write(root.join("src").join("late.rs"), "fn latecomerfn() {}").unwrap();
        m.notify(&root, ON, Some("src/late.rs"));
        // Debounce is 1.5 s; the margin covers a loaded Windows CI runner and
        // one failed-build retry.
        let mut found = false;
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let r = m.search(&root, ON, "latecomerfn", None, 5).await;
            if r["results"].as_array().is_some_and(|a| !a.is_empty()) {
                found = true;
                break;
            }
        }
        assert!(found, "notify never picked up the new file");

        assert_eq!(
            m.ranked_paths(&root, ON, "latecomerfn", 5).await,
            vec!["src/late.rs".to_string()]
        );

        // Flipping the switch off drops the backend.
        assert_eq!(m.status(&root, OFF)["status"], "disabled");
        assert!(m.backends.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
