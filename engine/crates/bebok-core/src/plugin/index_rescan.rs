use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::code_index::{CodeIndexManager, IndexSettings};
use crate::plugin::{BebokPlugin, Hook, HookResult};

/// In-process plugin that debounces file-write events and nudges the
/// built-in code index ([`CodeIndexManager::notify`]) for the affected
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
