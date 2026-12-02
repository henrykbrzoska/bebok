use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::code_index::{CodeIndexManager, IndexSettings};
use crate::plugin::{BebokPlugin, Hook, HookResult};

/// In-process plugin that debounces file-write events and nudges the
/// built-in code index ([`CodeIndexManager::notify`]) for the affected
/// project directory.
///
/// Multiple writes within a short window are coalesced into a single
/// notification per directory (3-second debounce from the first event);
/// the index adds its own 1.5 s debounce before the incremental rescan.
pub struct IndexRescanPlugin {
    tx: tokio::sync::mpsc::UnboundedSender<String>,
}

impl Default for IndexRescanPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexRescanPlugin {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(Self::debounce_loop(rx));
        Self { tx }
    }
    async fn debounce_loop(mut rx: mpsc::UnboundedReceiver<String>) {
        let mut pending: HashSet<String> = HashSet::new();
        loop {
            // Wait for the first write of the next batch.
            let first = match rx.recv().await {
                Some(dir) => dir,
                None => return,
            };
            pending.insert(first);

            let deadline = tokio::time::sleep(Duration::from_secs(3));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    recv = rx.recv() => {
                        match recv {
                            Some(dir) => {
                                pending.insert(dir);
                            }
                            None => break,
                        }
                    }
                    _ = &mut deadline => break,
                }
            }
            if rx.is_closed() && pending.is_empty() {
                return;
            }

            for dir in pending.drain() {
                // The config read hits the DB: keep it off the async loop.
                tokio::task::spawn_blocking(move || {
                    let root = Path::new(&dir);
                    let settings = IndexSettings::for_root(root);
                    CodeIndexManager::global().notify(root, settings, None);
                });
            }
        }
    }
}

#[async_trait::async_trait]
impl BebokPlugin for IndexRescanPlugin {
    fn name(&self) -> &str {
        "index-rescan"
    }

    async fn on_hook(&self, hook: Hook, payload: &mut serde_json::Value) -> HookResult {
        if hook == Hook::AFTER_FILE_WRITE
            && let Some(dir) = payload.get("directory").and_then(|v| v.as_str())
        {
            let _ = self.tx.send(dir.to_string());
        }
        HookResult::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn on_hook_after_file_write_with_directory_continues() {
        let plugin = IndexRescanPlugin::new();
        let mut payload = serde_json::json!({ "directory": "/some/project" });
        let result = plugin.on_hook(Hook::AFTER_FILE_WRITE, &mut payload).await;
        assert!(matches!(result, HookResult::Continue));
    }

    #[tokio::test]
    async fn on_hook_other_hook_ignores_payload() {
        let plugin = IndexRescanPlugin::new();
        let mut payload = serde_json::json!({ "directory": "/some/project" });
        let result = plugin.on_hook(Hook::TURN_END, &mut payload).await;
        assert!(matches!(result, HookResult::Continue));
    }
}
