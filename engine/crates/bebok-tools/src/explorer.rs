use std::path::{Path, PathBuf};

use crate::pathguard::resolve_in_root;

use serde::Serialize;

/// One directory entry surfaced to tools / the explorer API.
#[derive(Debug, Clone, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// Build a WalkBuilder configured for an explorer: gitignore-aware, dotfiles
/// visible, works without a `.git` directory.
pub fn explorer_walker(root: &Path) -> ignore::WalkBuilder {
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .standard_filters(true)
        .hidden(false)
        .require_git(false)
        .parents(true)
        .git_global(true);
    builder
}

/// Immediate children of `rel` (or the root when `rel` is empty/`.`).
pub fn list_children(root: &Path, rel: &str) -> Vec<FsEntry> {
    let Ok(base) = normalize_rel(root, rel) else {
        return Vec::new();
    };
    let data_dir = root.parent().unwrap_or(root);
    let mut entries: Vec<FsEntry> = Vec::new();

    let walker = explorer_walker(&base).max_depth(Some(1)).build();
    for result in walker {
        let Ok(entry) = result else {
            continue;
        };
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        if is_under_data_dir(path, root, data_dir) {
            continue;
        }
        let rel_path = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let name = entry.file_name().to_string_lossy().to_string();
        entries.push(FsEntry {
            name,
            path: rel_path,
            is_dir: path.is_dir(),
        });
    }
    entries.sort_by(|a, b| (b.is_dir, a.name.as_str()).cmp(&(a.is_dir, b.name.as_str())));
    entries
}

/// A recursive tree (up to `max_depth` levels beyond the base) rendered as text.
pub fn tree_text(root: &Path, rel: &str, max_depth: usize) -> String {
    let base = match normalize_rel(root, rel) {
        Ok(base) => base,
        Err(e) => return format!("error: {e}"),
    };
    let data_dir = root.parent().unwrap_or(root);
    let mut out = String::new();
    out.push_str(&base.to_string_lossy());
    out.push('\n');

    let walker = explorer_walker(&base).max_depth(Some(max_depth)).build();
    for result in walker {
        let Ok(entry) = result else {
            continue;
        };
        if entry.depth() == 0 {
            continue;
        }
        if is_under_data_dir(entry.path(), root, data_dir) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let indent = "  ".repeat(entry.depth());
        if entry.path().is_dir() {
            out.push_str(&format!("{indent}{name}/\n"));
        } else {
            out.push_str(&format!("{indent}{name}\n"));
        }
    }
    out
}

fn normalize_rel(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    if rel.is_empty() || rel == "." {
        return Ok(root.to_path_buf());
    }
    resolve_in_root(root, rel)
}

/// Validate an explorer path before constructing a successful HTTP response.
pub fn validate_rel(root: &Path, rel: &str) -> Result<(), String> {
    normalize_rel(root, rel).map(|_| ())
}

/// Return `true` when `path` is a descendant of `data_dir` (the engine's
/// canonical data root) — i.e. the path should be hidden from tools to
pub fn is_under_data_dir(path: &Path, root: &Path, data_dir: &Path) -> bool {
    path.strip_prefix(data_dir).is_ok() && path.strip_prefix(root).is_err()
}

/// Maximum file size for binary reads: 10 MiB.
pub const MAX_BINARY_READ_BYTES: usize = 10 * 1024 * 1024;

/// Read a file's raw bytes for the `/fs/file?binary=true` endpoint, guarding
/// against escaping the root. Returns `Ok(bytes)` for readable files up to
pub fn read_file_bytes(root: &Path, rel: &str) -> Result<Vec<u8>, String> {
    let path = normalize_rel(root, rel)?;
    if !path.is_file() {
        return Err(format!("not a file: {rel}"));
    }
    let meta = std::fs::metadata(&path).map_err(|e| format!("failed to stat {rel}: {e}"))?;
    if meta.len() > MAX_BINARY_READ_BYTES as u64 {
        return Err(format!(
            "file too large for binary read: {} bytes (max {MAX_BINARY_READ_BYTES})",
            meta.len()
        ));
    }
    std::fs::read(&path).map_err(|e| format!("failed to read {rel}: {e}"))
}

/// Read a file's contents for the `/fs/file` viewer endpoint, guarding against
/// escaping the root. Returns `Ok(text)` for readable UTF-8 text, an error
pub fn read_file_text(root: &Path, rel: &str) -> Result<String, String> {
    let path = normalize_rel(root, rel)?;
    if !path.is_file() {
        return Err(format!("not a file: {rel}"));
    }
    std::fs::read_to_string(&path).map_err(|e| format!("failed to read {rel}: {e}"))
}

/// Write text content to a file (for the explorer's edit mode), guarding
/// against escaping the root. Creates parent directories as needed.
pub fn write_file_text(root: &Path, rel: &str, content: &str) -> Result<(), String> {
    let path = normalize_rel(root, rel)?;
    if path.is_dir() {
        return Err(format!("not a file: {rel}"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create parent: {e}"))?;
    }
    std::fs::write(&path, content).map_err(|e| format!("failed to write {rel}: {e}"))
}

/// Create an empty file (explorer "New file"). Creates parent directories as
/// needed. Refuses when the target already exists.
pub fn create_file(root: &Path, rel: &str) -> Result<(), String> {
    let path = normalize_rel(root, rel)?;
    if path.exists() {
        return Err(format!("already exists: {rel}"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create parent: {e}"))?;
    }
    std::fs::write(&path, "").map_err(|e| format!("failed to create {rel}: {e}"))
}

/// Create a directory (explorer "New folder"). Creates parents as needed.
pub fn create_dir(root: &Path, rel: &str) -> Result<(), String> {
    let path = normalize_rel(root, rel)?;
    if path.exists() {
        return Err(format!("already exists: {rel}"));
    }
    std::fs::create_dir_all(&path).map_err(|e| format!("failed to create {rel}: {e}"))
}

/// Delete a file or directory (explorer "Delete"). Directories must be empty
/// unless `recursive` is set. Refuses to delete the project root itself.
pub fn delete_path(root: &Path, rel: &str, recursive: bool) -> Result<(), String> {
    let path = normalize_rel(root, rel)?;
    if path == root {
        return Err("refusing to delete the project root".to_string());
    }
    if !path.exists() && !path.is_symlink() {
        return Err(format!("not found: {rel}"));
    }
    if path.is_dir() && !path.is_symlink() {
        if recursive {
            std::fs::remove_dir_all(&path).map_err(|e| format!("failed to delete {rel}: {e}"))
        } else {
            std::fs::remove_dir(&path)
                .map_err(|e| format!("failed to delete {rel} (directory not empty?): {e}"))
        }
    } else {
        std::fs::remove_file(&path).map_err(|e| format!("failed to delete {rel}: {e}"))
    }
}

/// Atomically rename / move a file or directory within the project root
/// (explorer "Rename"). Both sides must stay inside the root; refuses when
pub fn rename_path(root: &Path, from: &str, to: &str) -> Result<(), String> {
    let src = normalize_rel(root, from)?;
    let dst = normalize_rel(root, to)?;
    if src == root || dst == root {
        return Err("refusing to rename the project root".to_string());
    }
    if !src.exists() && !src.is_symlink() {
        return Err(format!("not found: {from}"));
    }
    if dst.exists() {
        return Err(format!("already exists: {to}"));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create parent: {e}"))?;
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("failed to rename {from}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_file_bytes_works_and_rejects_traversal() {
        let base = std::env::temp_dir().join(format!("bebok-explorer-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();

        let bin_path = root.join("image.png");
        let data: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        std::fs::write(&bin_path, &data).unwrap();

        let got = read_file_bytes(&root, "image.png").unwrap();
        assert_eq!(got, data);

        assert!(read_file_bytes(&root, ".").is_err());

        assert!(read_file_bytes(&root, "../secret.txt").is_err());

        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn read_file_bytes_rejects_oversized() {
        let base = std::env::temp_dir().join(format!("bebok-explorer-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();

        let big = root.join("big.bin");
        let payload = vec![0u8; MAX_BINARY_READ_BYTES + 1];
        std::fs::write(&big, &payload).unwrap();

        let err = read_file_bytes(&root, "big.bin").unwrap_err();
        assert!(err.contains("too large"), "{err}");

        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rejects_traversal_for_read_write_and_tree() {
        let base = std::env::temp_dir().join(format!("bebok-explorer-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let secret = base.join("secret.txt");
        std::fs::write(&secret, "secret").unwrap();
        for rel in [
            "../secret.txt",
            r"..\secret.txt",
            "/tmp/secret.txt",
            r"C:\secret.txt",
        ] {
            assert!(validate_rel(&root, rel).is_err(), "{rel}");
            assert!(read_file_text(&root, rel).is_err(), "{rel}");
            assert!(write_file_text(&root, rel, "overwritten").is_err(), "{rel}");
            assert!(list_children(&root, rel).is_empty(), "{rel}");
            assert!(tree_text(&root, rel, 2).starts_with("error:"), "{rel}");
        }
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Hub security: entries under the engine data directory are filtered out.
    /// Simulates the global instance where root = `<data_dir>/global/` and
    /// `<data_dir>/instances/` contains internal engine state.
    #[test]
    fn data_dir_entries_are_filtered_in_list_children() {
        let base =
            std::env::temp_dir().join(format!("bebok-explorer-data-dir-{}", uuid::Uuid::new_v4()));
        let data_dir = base.clone();
        let root = base.join("global");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("project.txt"), "hello").unwrap();
        std::fs::create_dir_all(base.join("instances").join("abc")).unwrap();
        std::fs::write(base.join("instances").join("abc").join("secret.json"), "{}").unwrap();
        let entries = list_children(&root, "");
        for entry in &entries {
            let full = root.join(&entry.path);
            assert!(
                !is_under_data_dir(&full, &root, &data_dir),
                "entry {} must not be under data_dir",
                entry.path
            );
        }
        assert!(entries.iter().any(|e| e.path == "project.txt"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn create_rename_delete_roundtrip() {
        let base =
            std::env::temp_dir().join(format!("bebok-explorer-crud-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();

        create_file(&root, "src/main.ts").unwrap();
        assert!(root.join("src/main.ts").exists());
        create_dir(&root, "docs/api").unwrap();
        assert!(root.join("docs/api").is_dir());

        assert!(create_file(&root, "src/main.ts").is_err());
        assert!(create_dir(&root, "docs/api").is_err());

        rename_path(&root, "src/main.ts", "src/app.ts").unwrap();
        assert!(!root.join("src/main.ts").exists());
        assert!(root.join("src/app.ts").exists());
        create_file(&root, "src/other.ts").unwrap();
        assert!(rename_path(&root, "src/app.ts", "src/other.ts").is_err());

        delete_path(&root, "src/other.ts", false).unwrap();
        assert!(!root.join("src/other.ts").exists());

        assert!(delete_path(&root, "src", false).is_err());
        assert!(root.join("src/app.ts").exists());
        delete_path(&root, "src", true).unwrap();
        assert!(!root.join("src").exists());

        assert!(delete_path(&root, ".", true).is_err());
        assert!(rename_path(&root, ".", "other").is_err());

        for rel in ["../evil.txt", r"..\evil.txt"] {
            assert!(create_file(&root, rel).is_err(), "{rel}");
            assert!(create_dir(&root, rel).is_err(), "{rel}");
            assert!(delete_path(&root, rel, true).is_err(), "{rel}");
            assert!(rename_path(&root, "docs/api", rel).is_err(), "{rel}");
        }
        assert!(!base.join("evil.txt").exists());

        std::fs::remove_dir_all(base).unwrap();
    }
}
