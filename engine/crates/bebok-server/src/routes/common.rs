use serde::Deserialize;

/// `?directory=` query for endpoints that require it (agents/mcp/config).
#[derive(Deserialize)]
pub struct DirectoryQuery {
    pub directory: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub replace: Option<bool>,
}

/// Remove a test temp dir, retrying briefly on Windows: a just-aborted server
/// task may still hold file handles for a moment (OS error 32, "being used by
#[cfg(test)]
pub fn remove_test_dir(base: &std::path::Path) {
    for _ in 0..50 {
        if std::fs::remove_dir_all(base).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if base.exists() {
        eprintln!("remove_test_dir({base:?}): still locked, leaving for the OS to reclaim");
        let _ = std::fs::remove_dir_all(base);
    }
}
