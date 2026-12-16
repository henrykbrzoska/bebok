use axum::Json;
use axum::extract::Query;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};

use crate::error::ApiError;

/// `GET /fs/browse?path=&show_hidden=` query.
#[derive(Deserialize)]
pub struct BrowseQuery {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub show_hidden: Option<bool>,
}

/// One row of the picker: always a directory.
#[derive(Debug, Clone, Serialize)]
pub struct BrowseEntry {
    pub name: String,
    pub path: String,
    pub hidden: bool,
    pub readable: bool,
}

/// `GET /fs/browse` -> immediate **subdirectories** of `path`, or the host's
/// roots when `path` is empty. Never returns files or file contents.
pub async fn fs_browse(
    Query(q): Query<BrowseQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let requested = q.path.as_deref().map(str::trim).unwrap_or("");
    let show_hidden = q.show_hidden.unwrap_or(false);

    if requested.is_empty() {
        return Ok(Json(
            serde_json::json!({ "path": serde_json::Value::Null, "entries": roots() }),
        ));
    }

    let path = std::path::Path::new(requested);
    let meta = std::fs::metadata(path)
        .map_err(|e| ApiError::bad_request(format!("cannot read path: {e}")).into_response())?;
    if !meta.is_dir() {
        return Err(ApiError::bad_request("not a directory").into_response());
    }
    let read = std::fs::read_dir(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            ApiError::forbidden(format!("cannot list directory: {e}")).into_response()
        } else {
            ApiError::bad_request(format!("cannot list directory: {e}")).into_response()
        }
    })?;

    let mut entries: Vec<BrowseEntry> = Vec::new();
    for item in read.flatten() {
        let Ok(meta) = item.metadata() else { continue };
        if !meta.is_dir() {
            continue;
        }
        let name = item.file_name().to_string_lossy().to_string();
        let hidden = is_hidden(&name, &meta);
        if hidden && !show_hidden {
            continue;
        }
        let child = item.path();
        entries.push(BrowseEntry {
            name,
            path: bebok_core::util::normalize_path(&child),
            hidden,
            readable: std::fs::read_dir(&child).is_ok(),
        });
    }
    entries.sort_by_key(|e| e.name.to_lowercase());

    Ok(Json(serde_json::json!({
        "path": bebok_core::util::normalize_path(path),
        "entries": entries,
    })))
}

#[allow(unused_variables)]
fn is_hidden(name: &str, meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 || name.starts_with('.')
    }
    #[cfg(not(windows))]
    {
        name.starts_with('.')
    }
}

fn roots() -> Vec<BrowseEntry> {
    let mut entries: Vec<BrowseEntry> = Vec::new();

    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            let path = std::path::Path::new(&root);
            if std::fs::metadata(path).is_ok() {
                entries.push(BrowseEntry {
                    name: root.clone(),
                    path: bebok_core::util::normalize_path(path),
                    hidden: false,
                    readable: std::fs::read_dir(path).is_ok(),
                });
            }
        }
    }

    #[cfg(not(windows))]
    {
        let root = std::path::Path::new("/");
        entries.push(BrowseEntry {
            name: "/".to_string(),
            path: "/".to_string(),
            hidden: false,
            readable: std::fs::read_dir(root).is_ok(),
        });
    }

    if let Some(home) = dirs::home_dir()
        && home.is_dir()
    {
        entries.push(BrowseEntry {
            name: "Home".to_string(),
            path: bebok_core::util::normalize_path(&home),
            hidden: false,
            readable: std::fs::read_dir(&home).is_ok(),
        });
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let base =
            std::env::temp_dir().join(format!("bebok-browse-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    async fn browse(path: Option<&str>, show_hidden: bool) -> Result<serde_json::Value, u16> {
        let query = BrowseQuery {
            path: path.map(str::to_string),
            show_hidden: Some(show_hidden),
        };
        match fs_browse(Query(query)).await {
            Ok(Json(value)) => Ok(value),
            Err(response) => Err(response.status().as_u16()),
        }
    }

    #[tokio::test]
    async fn empty_path_returns_host_roots() {
        let value = browse(None, false).await.unwrap();
        assert!(value["path"].is_null());
        let entries = value["entries"].as_array().unwrap();
        assert!(!entries.is_empty(), "every host has at least one root");
        #[cfg(not(windows))]
        assert!(entries.iter().any(|e| e["path"] == "/"));
        #[cfg(windows)]
        assert!(
            entries
                .iter()
                .any(|e| e["name"].as_str().unwrap_or("").ends_with(":\\")),
            "{entries:?}"
        );
    }

    #[tokio::test]
    async fn lists_subdirectories_only_sorted_case_insensitively() {
        let base = temp_dir("list");
        std::fs::create_dir_all(base.join("Beta")).unwrap();
        std::fs::create_dir_all(base.join("alpha")).unwrap();
        std::fs::write(base.join("a-file.txt"), "x").unwrap();

        let value = browse(Some(&base.to_string_lossy()), false).await.unwrap();
        let names: Vec<String> = value["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["alpha", "Beta"]);
        for entry in value["entries"].as_array().unwrap() {
            assert!(!entry["path"].as_str().unwrap().starts_with(r"\\?\"));
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn show_hidden_toggles_the_result_set() {
        let base = temp_dir("hidden");
        std::fs::create_dir_all(base.join("visible")).unwrap();
        let dotted = base.join(".secret");
        std::fs::create_dir_all(&dotted).unwrap();

        let shown = browse(Some(&base.to_string_lossy()), true).await.unwrap();
        let hidden_off = browse(Some(&base.to_string_lossy()), false).await.unwrap();
        let names = |v: &serde_json::Value| -> Vec<String> {
            v["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["name"].as_str().unwrap().to_string())
                .collect()
        };
        assert!(names(&shown).contains(&".secret".to_string()));
        assert!(!names(&hidden_off).contains(&".secret".to_string()));
        assert!(names(&hidden_off).contains(&"visible".to_string()));
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(windows)]
    #[test]
    fn windows_hidden_detection_uses_the_attribute_bit() {
        let base = temp_dir("win-hidden");
        let plain = base.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let meta = std::fs::metadata(&plain).unwrap();
        assert!(!is_hidden("plain", &meta), "no hidden bit, no dot");
        assert!(is_hidden(".dotted", &meta), "dotfiles count as hidden too");

        let hidden = base.join("attr");
        std::fs::create_dir_all(&hidden).unwrap();
        let ok = std::process::Command::new("attrib")
            .arg("+h")
            .arg(&hidden)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            let meta = std::fs::metadata(&hidden).unwrap();
            assert!(is_hidden("attr", &meta), "FILE_ATTRIBUTE_HIDDEN must count");
        }
        let _ = std::fs::remove_dir_all(base);
    }
}
