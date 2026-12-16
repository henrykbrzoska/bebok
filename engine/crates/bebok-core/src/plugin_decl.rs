//! On-disk plugin declaration contract (TOR B — silnik).
//!
//! A *declared* plugin is a JSON file under `<project>/.bebok/plugins/`:
//!
//! ```json
//! {
//!   "name": "bebok-jev",
//!   "repo": "henrykbrzoska/bebok-jev",
//!   "url": "https://github.com/henrykbrzoska/bebok-jev",
//!   "enabled": true
//! }
//! ```
//!
//! This module only parses, lists and writes those declaration files. It
//! never touches the network and never loads code: the in-process plugin
//! host lives in [`super::plugin`](crate::plugin). The `enabled` flag is a
//! local on/off switch; `installed` (directory/file exists) is derived at
//! read time, never persisted.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Directory below `.bebok/` holding plugin declarations.
pub const PLUGINS_SUBDIR: [&str; 2] = [".bebok", "plugins"];

/// Former plugins that are now built into the engine. Their leftover
/// declaration files / slot dirs are ignored (never deleted), they are
pub const BUILTIN_PLUGINS: &[&str] = &["bebok-index"];

/// True when `name` is a former plugin that is now part of the engine.
pub fn is_builtin(name: &str) -> bool {
    BUILTIN_PLUGINS.contains(&name)
}

/// On-disk declaration of one plugin (`<project>/.bebok/plugins/<name>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDecl {
    pub name: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub asset_url: Option<String>,
    #[serde(default)]
    pub asset_sha256: Option<String>,
}

fn default_enabled() -> bool {
    true
}

impl PluginDecl {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(CoreError::BadRequest("plugin name is empty".to_string()));
        }
        if self.name.contains(['/', '\\', '.'])
            || self.name.contains("..")
            || self.name.trim() != self.name
        {
            return Err(CoreError::BadRequest(format!(
                "invalid plugin name '{}'",
                self.name
            )));
        }
        if !self.repo.is_empty() {
            let mut parts = self.repo.split('/');
            match (parts.next(), parts.next(), parts.next()) {
                (Some(owner), Some(repo), None) if !owner.is_empty() && !repo.is_empty() => {}
                _ => {
                    return Err(CoreError::BadRequest(format!(
                        "invalid plugin repo '{}' (expected owner/repo)",
                        self.repo
                    )));
                }
            }
        }
        if !self.url.is_empty()
            && !self.url.starts_with("http://")
            && !self.url.starts_with("https://")
        {
            return Err(CoreError::BadRequest(format!(
                "invalid plugin url '{}' (expected http(s)://)",
                self.url
            )));
        }
        Ok(())
    }
}

/// Declared plugin with its derived install state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredPlugin {
    pub name: String,
    pub repo: String,
    pub url: String,
    pub enabled: bool,
    pub installed: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub binary: String,
}

impl DeclaredPlugin {
    pub fn with_state(root: &Path, decl: PluginDecl, installed: bool) -> Self {
        let (version, binary) = slot_state(root, &decl.name, installed);
        Self {
            name: decl.name,
            repo: decl.repo,
            url: decl.url,
            enabled: decl.enabled,
            installed,
            version,
            binary,
        }
    }
}

/// Slot-derived `(version, binary)` for [`DeclaredPlugin::with_state`].
pub fn slot_state(root: &Path, name: &str, installed: bool) -> (String, String) {
    if !installed {
        return (String::new(), "missing".to_string());
    }
    let slot = install_dir(root, name);
    if !slot.is_dir() {
        return (String::new(), "missing".to_string());
    }
    let version = crate::plugin_registry::read_manifest(&slot)
        .map(|m| m.version)
        .unwrap_or_default();
    let binary = if slot_has_binary(&slot, name) {
        "present"
    } else {
        "missing"
    }
    .to_string();
    (version, binary)
}

fn slot_has_binary(slot: &Path, name: &str) -> bool {
    let full: String = match crate::plugin_registry::read_manifest(slot) {
        Ok(m) => {
            #[cfg(windows)]
            let ep = m.entrypoint_windows.as_deref().or(m.entrypoint.as_deref());
            #[cfg(not(windows))]
            let ep = m.entrypoint_unix.as_deref().or(m.entrypoint.as_deref());
            ep.unwrap_or(name).to_string()
        }
        Err(_) => name.to_string(),
    };
    let cmd: &str = full.split_whitespace().next().unwrap_or(name);
    if Path::new(cmd).is_absolute() {
        return Path::new(cmd).exists();
    }
    if slot.join(cmd).exists() {
        return true;
    }
    #[cfg(windows)]
    if slot.join(format!("{cmd}.exe")).exists() {
        return true;
    }
    if cmd == "sh" {
        let mut rest = full.as_str();
        while let Some(i) = rest.find("./") {
            let after = &rest[i + 2..];
            let end = after
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.'))
                .unwrap_or(after.len());
            let file = &after[..end];
            if !file.is_empty() && slot.join(file).exists() {
                return true;
            }
            rest = &after[end..];
        }
    }
    false
}

impl From<(PluginDecl, bool)> for DeclaredPlugin {
    fn from((decl, installed): (PluginDecl, bool)) -> Self {
        Self {
            name: decl.name,
            repo: decl.repo,
            url: decl.url,
            enabled: decl.enabled,
            installed,
            version: String::new(),
            binary: String::new(),
        }
    }
}

/// `<root>/.bebok/plugins` (root = project directory).
pub fn plugins_dir(root: &Path) -> PathBuf {
    root.join(PLUGINS_SUBDIR[0]).join(PLUGINS_SUBDIR[1])
}

/// Declaration file path: `<root>/.bebok/plugins/<name>.json`.
pub fn decl_path(root: &Path, name: &str) -> PathBuf {
    plugins_dir(root).join(format!("{name}.json"))
}

/// Install marker: `<root>/.bebok/plugins/<name>/` (a checkout dir).
pub fn install_dir(root: &Path, name: &str) -> PathBuf {
    plugins_dir(root).join(name)
}

/// Parse one declaration file (validates field values).
pub fn read_decl(path: &Path) -> Result<PluginDecl> {
    let text = std::fs::read_to_string(path).map_err(CoreError::Io)?;
    let decl: PluginDecl = serde_json::from_str(&text).map_err(CoreError::Json)?;
    decl.validate()?;
    Ok(decl)
}

/// Write one declaration file (creates `.bebok/plugins/`; validates first).
pub fn write_decl(root: &Path, decl: &PluginDecl) -> Result<PathBuf> {
    decl.validate()?;
    let dir = plugins_dir(root);
    std::fs::create_dir_all(&dir).map_err(CoreError::Io)?;
    let path = decl_path(root, &decl.name);
    let text = serde_json::to_string_pretty(decl).map_err(CoreError::Json)?;
    std::fs::write(&path, format!("{text}\n")).map_err(CoreError::Io)?;
    Ok(path)
}

/// List every declared plugin of a project (sorted by name), each with its
/// derived `installed` flag. Unreadable/invalid files are skipped (logged),
pub fn list_declared(root: &Path) -> Vec<DeclaredPlugin> {
    let dir = plugins_dir(root);
    let mut out = Vec::new();
    let entries = std::fs::read_dir(&dir).map(|r| {
        r.filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                (path.extension().and_then(|x| x.to_str()) == Some("json")).then_some(path)
            })
            .collect::<Vec<_>>()
    });
    let mut entries = match entries {
        Ok(entries) => entries,
        Err(_) => return out,
    };
    entries.sort();
    for path in entries {
        match read_decl(&path) {
            Ok(decl) if is_builtin(&decl.name) => {}
            Ok(decl) => {
                let installed = install_dir(root, &decl.name).is_dir();
                out.push(DeclaredPlugin::with_state(root, decl, installed));
            }
            Err(e) => {
                tracing::warn!(
                    "skipping invalid plugin declaration {}: {e}",
                    path.display()
                );
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Flip the `enabled` switch of a declared plugin (read-modify-write).
pub fn set_enabled(root: &Path, name: &str, enabled: bool) -> Result<DeclaredPlugin> {
    let path = decl_path(root, name);
    if !path.is_file() {
        return Err(CoreError::BadRequest(format!(
            "unknown plugin '{name}' (no declaration file)"
        )));
    }
    let mut decl = read_decl(&path)?;
    decl.enabled = enabled;
    write_decl(root, &decl)?;
    let installed = install_dir(root, &decl.name).is_dir();
    Ok(DeclaredPlugin::with_state(root, decl, installed))
}

/// Returns `true` when the plugin is effectively off for this project:
pub fn is_disabled(root: &Path, name: &str) -> bool {
    let path = decl_path(root, name);
    if !path.is_file() {
        return false;
    }
    match read_decl(&path) {
        Ok(decl) => !decl.enabled,
        Err(e) => {
            tracing::warn!(
                "treating plugin '{name}' as disabled: unreadable declaration {}: {e}",
                path.display()
            );
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("bebok-plugin-decl-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn sample(enabled: bool) -> PluginDecl {
        PluginDecl {
            name: "sample-plugin".to_string(),
            repo: "henrykbrzoska/sample-plugin".to_string(),
            url: "https://github.com/henrykbrzoska/sample-plugin".to_string(),
            enabled,
            asset_url: None,
            asset_sha256: None,
        }
    }

    #[test]
    fn invalid_names_repos_urls_are_rejected() {
        for bad in ["", "a/b", "..", "x.json", " leading", "trailing "] {
            let decl = PluginDecl {
                name: bad.to_string(),
                repo: String::new(),
                url: String::new(),
                enabled: true,
                asset_url: None,
                asset_sha256: None,
            };
            assert!(decl.validate().is_err(), "{bad:?}");
        }
        let bad_repo = PluginDecl {
            name: "ok".to_string(),
            repo: "no-slash".to_string(),
            url: String::new(),
            enabled: true,
            asset_url: None,
            asset_sha256: None,
        };
        assert!(bad_repo.validate().is_err());
        let bad_url = PluginDecl {
            name: "ok".to_string(),
            repo: String::new(),
            url: "git@github.com:x/y.git".to_string(),
            enabled: true,
            asset_url: None,
            asset_sha256: None,
        };
        assert!(bad_url.validate().is_err());
    }

    #[test]
    fn list_skips_broken_files_and_reports_installed() {
        let root = temp_root("list");
        write_decl(&root, &sample(true)).unwrap();
        std::fs::write(decl_path(&root, "broken"), "{not json").unwrap();
        std::fs::write(decl_path(&root, "empty"), "{}").unwrap();

        let listed = list_declared(&root);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "sample-plugin");
        assert!(!listed[0].installed);

        std::fs::create_dir_all(install_dir(&root, "sample-plugin")).unwrap();
        let listed = list_declared(&root);
        assert!(listed[0].installed);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_enabled_flips_the_switch_and_rejects_unknown() {
        let root = temp_root("toggle");
        write_decl(&root, &sample(true)).unwrap();
        let off = set_enabled(&root, "sample-plugin", false).unwrap();
        assert!(!off.enabled);
        assert_eq!(off.name, "sample-plugin");
        assert!(
            !read_decl(&decl_path(&root, "sample-plugin"))
                .unwrap()
                .enabled
        );
        let on = set_enabled(&root, "sample-plugin", true).unwrap();
        assert!(on.enabled);
        assert!(set_enabled(&root, "nope", true).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_hides_leftover_builtin_plugins() {
        let root = temp_root("builtin");
        std::fs::create_dir_all(plugins_dir(&root)).unwrap();
        std::fs::write(
            decl_path(&root, "bebok-index"),
            r#"{"name":"bebok-index","repo":"henrykbrzoska/bebok-index","enabled":true}"#,
        )
        .unwrap();
        std::fs::create_dir_all(install_dir(&root, "bebok-index")).unwrap();
        write_decl(&root, &sample(true)).unwrap();
        let names: Vec<_> = list_declared(&root).into_iter().map(|d| d.name).collect();
        assert_eq!(names, vec!["sample-plugin".to_string()]);
        assert!(decl_path(&root, "bebok-index").is_file());
        assert!(is_builtin("bebok-index"));
        assert!(!is_builtin("bebok-jev"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slot_state_reports_present_for_shim_entrypoint() {
        let root = temp_root("shim");
        let slot = install_dir(&root, "bebok-jev");
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(
            slot.join("bebok-plugin.json"),
            r#"{"name":"bebok-jev","version":"0.1.0","entrypoint":"bebok-jev --plugin-server","entrypoint_unix":"sh -c \"if [ $(uname) = Darwin ]; then B=./bebok-jev-macos; else B=./bebok-jev; fi; chmod +x $B && exec $B --plugin-server\""}"#,
        )
        .unwrap();
        std::fs::write(slot.join("bebok-jev"), "fake").unwrap();
        let (version, binary) = slot_state(&root, "bebok-jev", true);
        assert_eq!(version, "0.1.0");
        assert_eq!(binary, "present");

        let slot2 = install_dir(&root, "other");
        std::fs::create_dir_all(&slot2).unwrap();
        std::fs::write(
            slot2.join("bebok-plugin.json"),
            r#"{"name":"other","entrypoint_unix":"sh -c \"exec ./other --x\""}"#,
        )
        .unwrap();
        assert_eq!(slot_state(&root, "other", true).1, "missing");
        let _ = std::fs::remove_dir_all(&root);
    }
}
