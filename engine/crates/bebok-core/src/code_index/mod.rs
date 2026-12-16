//! Built-in code index: one lazily-created [`bebok_index`] backend per
//! project directory.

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
const QUERY_POLL_MS: u64 = 100;

/// Effective index settings for one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexSettings {
    pub enabled: bool,
    pub max_files: usize,
}

impl IndexSettings {
    pub fn from_config(cfg: &ResolvedConfig) -> Self {
        Self {
            enabled: cfg.code_index.enabled && !bebok_index::indexing_disabled(),
            max_files: cfg.code_index.max_files,
        }
    }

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

    pub fn is_enabled(root: &Path) -> bool {
        IndexSettings::for_root(root).enabled
    }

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

    pub fn status(&self, root: &Path, settings: IndexSettings) -> Value {
        let backend = self.backend(root, settings);
        Self::status_json(root, backend.as_ref())
    }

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

    pub fn rebuild(&self, root: &Path, settings: IndexSettings) -> Value {
        let backend = self.backend(root, settings);
        if let Some(b) = &backend {
            b.rebuild();
        }
        Self::status_json(root, backend.as_ref())
    }

    pub fn release(&self, root: &Path) {
        self.backends.lock().unwrap().remove(&directory_key(root));
    }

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
        assert!(!base.join("idx").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn indexes_searches_and_drops_on_disable() {
        let base = tmp("live");
        let root = base.join("proj");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src").join("main.rs"), "fn managerprobefn() {}").unwrap();
        std::fs::write(root.join("src").join("other.ts"), "managerprobefn()").unwrap();
        let m = CodeIndexManager::new(Some(base.join("idx")));

        let r = m.search(&root, ON, "managerprobefn", None, 5).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["results"].as_array().unwrap().len(), 2);
        let r = m.search(&root, ON, "managerprobefn", Some("rs"), 5).await;
        assert_eq!(r["results"][0]["path"], "src/main.rs");
        assert_eq!(r["results"].as_array().unwrap().len(), 1);
        let s = m.status(&root, ON);
        assert_eq!(s["status"], "ready");
        assert_eq!(s["files"], 2);

        std::fs::write(root.join("src").join("late.rs"), "fn latecomerfn() {}").unwrap();
        m.notify(&root, ON, Some("src/late.rs"));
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

        assert_eq!(m.status(&root, OFF)["status"], "disabled");
        assert!(m.backends.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
