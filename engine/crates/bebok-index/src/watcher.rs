use std::path::PathBuf;
use std::sync::Arc;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::scan::scan_project;
use super::schema::is_excluded;

/// Snapshot pushed to the watcher callback.
#[derive(Debug, Clone)]
pub struct IndexStatus {
    pub state: String,
    pub files: usize,
}

/// Watch `root` recursively; on create/modify/remove events rescan (capped)
/// and invoke `callback`. No debounce, no tokio.
pub fn spawn_watcher(
    root: PathBuf,
    callback: impl Fn(IndexStatus) + Send + Sync + 'static,
) -> Result<RecommendedWatcher, notify::Error> {
    let callback = Arc::new(callback);
    let scan_root = root.clone();
    let mut watcher =
        notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            let relevant = match res {
                Ok(ev) => matches!(
                    ev.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                ),
                Err(_) => false,
            };
            if !relevant {
                return;
            }
            let files = scan_project(&scan_root, &[], 20_000).len();
            callback(IndexStatus {
                state: "indexing".to_string(),
                files,
            });
        })?;
    watcher.watch(&root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

/// Lightweight FS watcher wiring for the per-instance code index.
pub fn spawn_index_watcher(
    root: PathBuf,
    user_excludes: Vec<String>,
    on_change: impl Fn(Option<String>) + Send + Sync + 'static,
) -> Result<RecommendedWatcher, notify::Error> {
    let scan_root = root.clone();
    let mut watcher =
        notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            let Ok(ev) = res else { return };
            if !matches!(
                ev.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            ) {
                return;
            }
            let rel = ev
                .paths
                .iter()
                .filter_map(|p| p.strip_prefix(&scan_root).ok())
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                .filter(|rel| !rel.is_empty())
                .find(|rel| !is_excluded(rel, &user_excludes));
            let Some(rel) = rel else { return };
            on_change(Some(rel));
        })?;
    watcher.watch(&root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn index_watcher_signals_on_write_and_ignores_excludes() {
        let base = std::env::temp_dir().join(format!("bebok-idxwatch-{}", uuid::Uuid::new_v4()));
        let root = base.join("proj");
        std::fs::create_dir_all(root.join("target")).unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let _watcher = spawn_index_watcher(root.clone(), vec![], move |rel| {
            let _ = tx.send(rel.unwrap_or_default());
        })
        .unwrap();

        std::fs::write(root.join("src_main.rs"), "fn probe() {}").unwrap();
        let got = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("watcher must signal a new file");
        assert!(got.contains("src_main.rs"), "got {got}");
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}

        std::fs::write(root.join("target").join("a"), "x").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_secs(1)).is_err(),
            "excluded path must not signal"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
