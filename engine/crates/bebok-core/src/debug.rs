use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

use serde::Serialize;

/// Total character budget for the debug log (old entries are dropped first).
pub const DEBUG_LOG_MAX_CHARS: usize = 10_000;

/// One log line shown in the Debug tab.
#[derive(Debug, Clone, Serialize)]
pub struct DebugEntry {
    pub ts: i64,
    pub source: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
}

/// The single debug log. `new()` truncates the backing file; `log()` appends
/// (FIFO, capped) and rewrites the file.
pub struct DebugLog {
    entries: RwLock<Vec<DebugEntry>>,
    path: PathBuf,
}

impl DebugLog {
    pub fn new(path: PathBuf) -> Self {
        let _ = std::fs::write(&path, "");
        Self {
            entries: RwLock::new(Vec::new()),
            path,
        }
    }

    pub fn log(
        &self,
        source: &str,
        kind: &str,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) {
        let entry = DebugEntry {
            ts: crate::util::now_ms(),
            source: source.to_string(),
            kind: kind.to_string(),
            title: title.into(),
            detail: detail.into(),
        };
        {
            let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
            entries.push(entry);
            trim(&mut entries);
        }
        self.flush();
    }

    pub fn entries(&self) -> Vec<DebugEntry> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn clear(&self) {
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.flush();
    }

    fn flush(&self) {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        let mut out = String::new();
        for e in entries.iter() {
            out.push_str(&format!(
                "[{}] {}:{} {}\n    {}\n",
                e.ts, e.source, e.kind, e.title, e.detail
            ));
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&self.path, out);
    }
}

fn trim(entries: &mut Vec<DebugEntry>) {
    let mut size: usize = entries.iter().map(size_of).sum();
    while size > DEBUG_LOG_MAX_CHARS && entries.len() > 1 {
        size -= size_of(&entries[0]);
        entries.remove(0);
    }
    if let Some(first) = entries.first_mut()
        && size_of(first) > DEBUG_LOG_MAX_CHARS
    {
        let allowed = DEBUG_LOG_MAX_CHARS.saturating_sub(first.title.len() + 24);
        first.detail = crate::util::truncate_chars(&first.detail, allowed).to_owned();
    }
}

fn size_of(e: &DebugEntry) -> usize {
    e.title.len() + e.detail.len() + e.source.len() + e.kind.len() + 24
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_handles_multibyte_detail() {
        let dir = std::env::temp_dir().join(format!("bebok-debug-test-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let log = DebugLog::new(dir.join("debug.log"));

        let multibyte_detail: String = "é".repeat(DEBUG_LOG_MAX_CHARS * 2);

        log.log("llm", "request", "test-call", &multibyte_detail);

        let entries = log.entries();
        assert_eq!(entries.len(), 1);
        assert!(
            std::str::from_utf8(entries[0].detail.as_bytes()).is_ok(),
            "truncated detail is not valid UTF-8"
        );
        assert!(entries[0].detail.len() < multibyte_detail.len());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
