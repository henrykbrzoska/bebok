//! Browser display settings (WP-BROWSER2 / F7-6).
//!
//! The `browser` config section decides how the agent's browser is shown:
//!
//! ```json
//! { "browser": { "display": "headed" | "viewer" | "drawer", "windowPosition": [x, y] } }
//! ```
//!
//! * `headed` (default on desktop) - Chrome/Edge is launched with a visible OS
//!   window (1280x800) so the user watches the agent directly.
//! * `viewer` - headless Chrome; the engine streams `browser.frame` events so
//!   a separate Bebok "viewer" window can mirror the page live.
//! * `drawer` - headless Chrome; only the right-drawer thumbnail (tool
//!   screenshots) is shown, frames are streamed on demand only.
//!
//! `BEBOK_BROWSER_HEADLESS=1` forces headless regardless of the setting (CI,
//! remote engines). On Linux without `DISPLAY`/`WAYLAND_DISPLAY`, and on
//! Android, a headed launch is impossible and silently degrades to headless.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How the agent's browser is presented to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BrowserDisplay {
    #[default]
    Headed,
    Viewer,
    Drawer,
}

impl BrowserDisplay {
    pub const ALL: [BrowserDisplay; 3] = [Self::Headed, Self::Viewer, Self::Drawer];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Headed => "headed",
            Self::Viewer => "viewer",
            Self::Drawer => "drawer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "headed" | "window" | "visible" => Some(Self::Headed),
            "viewer" => Some(Self::Viewer),
            "drawer" | "panel" => Some(Self::Drawer),
            _ => None,
        }
    }
}

/// Which browser binary the agent launches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BrowserEngine {
    #[default]
    System,
    Cloak,
}

impl BrowserEngine {
    pub const ALL: [BrowserEngine; 2] = [Self::System, Self::Cloak];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Cloak => "cloak",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "cloak" | "cloakbrowser" => Some(Self::Cloak),
            _ => None,
        }
    }
}

/// Settings for the optional CloakBrowser backend (`browser.cloak.*`).
///
/// CloakBrowser is a third-party binary the user installs themselves; Bebok
/// never downloads or bundles it. The license key is read from the
/// `BEBOK_CLOAK_LICENSE_KEY` environment variable, never from config.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloakSettings {
    pub executable_path: Option<PathBuf>,
    pub extra_args: Vec<String>,
}

impl CloakSettings {
    pub fn from_config(value: &Value) -> Self {
        let mut out = Self::default();
        let Some(obj) = value.as_object() else {
            return out;
        };
        out.executable_path = obj
            .get("executablePath")
            .or_else(|| obj.get("executable_path"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        if let Some(args) = obj
            .get("extraArgs")
            .or_else(|| obj.get("extra_args"))
            .and_then(Value::as_array)
        {
            out.extra_args = args
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
        out
    }
}

/// Configuration for driving a tab in the user's own browser through the
/// Bebok Companion Chrome extension (`browser.remote.*`, phase 3.2 of the
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserRemote {
    pub enabled: bool,
    pub extension_port: Option<u16>,
    pub tab_id: Option<u64>,
}

impl BrowserRemote {
    pub fn from_config(value: &Value) -> Self {
        let mut out = Self::default();
        let Some(obj) = value.as_object() else {
            return out;
        };
        if let Some(v) = obj.get("enabled").and_then(Value::as_bool) {
            out.enabled = v;
        }
        out.extension_port = obj
            .get("extensionPort")
            .or_else(|| obj.get("extension_port"))
            .and_then(|v| match v {
                Value::Number(n) => n.as_u64().map(|p| p.clamp(0, u16::MAX as u64) as u16),
                _ => None,
            });
        out.tab_id = obj
            .get("tabId")
            .or_else(|| obj.get("tab_id"))
            .and_then(|v| match v {
                Value::Number(n) => n.as_u64(),
                _ => None,
            });
        out
    }
}

/// Resolved `browser` section for one instance root.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowserSettings {
    pub display: BrowserDisplay,
    pub window_position: Option<(i32, i32)>,
    pub remote: BrowserRemote,
    pub engine: BrowserEngine,
    pub cloak: CloakSettings,
}

impl BrowserSettings {
    pub fn from_config(value: &Value) -> Self {
        let mut out = Self::default();
        let Some(obj) = value.as_object() else {
            return out;
        };
        if let Some(display) = obj.get("display").and_then(Value::as_str)
            && let Some(mode) = BrowserDisplay::parse(display)
        {
            out.display = mode;
        }
        let pos = obj
            .get("windowPosition")
            .or_else(|| obj.get("window_position"));
        out.window_position = pos.and_then(parse_position);
        if let Some(remote) = obj.get("remote") {
            out.remote = BrowserRemote::from_config(remote);
        }
        if let Some(engine) = obj.get("engine").and_then(Value::as_str) {
            out.engine = BrowserEngine::parse(engine).unwrap_or_default();
        }
        if let Some(cloak) = obj.get("cloak") {
            out.cloak = CloakSettings::from_config(cloak);
        }
        out
    }

    pub fn headless(&self) -> bool {
        if env_flag("BEBOK_BROWSER_HEADLESS") {
            return true;
        }
        if self.display != BrowserDisplay::Headed {
            return true;
        }
        !can_show_window()
    }

    pub fn headless_with(&self, forced: Option<BrowserDisplay>) -> bool {
        match forced {
            None => self.headless(),
            Some(BrowserDisplay::Headed) => !self.headed_available(),
            Some(_) => true,
        }
    }

    pub fn headed_available(&self) -> bool {
        headed_blocked_reason().is_none()
    }

    pub fn effective_window_position(&self) -> Option<(i32, i32)> {
        self.window_position.or_else(|| {
            std::env::var("BEBOK_BROWSER_WINDOW_POS")
                .ok()
                .and_then(|s| parse_position(&Value::String(s)))
        })
    }
}

fn parse_position(v: &Value) -> Option<(i32, i32)> {
    let to_i32 = |n: &Value| n.as_i64().map(|i| i.clamp(-16_384, 16_384) as i32);
    match v {
        Value::Array(items) if items.len() == 2 => Some((to_i32(&items[0])?, to_i32(&items[1])?)),
        Value::Object(o) => Some((to_i32(o.get("x")?)?, to_i32(o.get("y")?)?)),
        Value::String(s) => {
            let mut it = s.split(',').map(|p| p.trim().parse::<i64>().ok());
            let x = it.next().flatten()?;
            let y = it.next().flatten()?;
            if it.next().is_some() {
                return None;
            }
            Some((
                x.clamp(-16_384, 16_384) as i32,
                y.clamp(-16_384, 16_384) as i32,
            ))
        }
        _ => None,
    }
}

fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let v = v.trim().to_ascii_lowercase();
            !(v.is_empty() || v == "0" || v == "false" || v == "no" || v == "off")
        }
        Err(_) => false,
    }
}

/// Why a visible window is impossible on this host, or `None` when it is
/// possible. The message is model-facing (it ends up in a tool error).
pub fn headed_blocked_reason() -> Option<&'static str> {
    if env_flag("BEBOK_BROWSER_HEADLESS") {
        return Some("BEBOK_BROWSER_HEADLESS is set");
    }
    if !can_show_window() {
        return Some("this host has no display session (DISPLAY / WAYLAND_DISPLAY is unset)");
    }
    None
}

fn can_show_window() -> bool {
    if cfg!(target_os = "android") {
        return false;
    }
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        return true;
    }
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_display_case_insensitively_and_ignores_garbage() {
        for (raw, want) in [
            ("headed", BrowserDisplay::Headed),
            ("VIEWER", BrowserDisplay::Viewer),
            (" drawer ", BrowserDisplay::Drawer),
            ("window", BrowserDisplay::Headed),
        ] {
            assert_eq!(
                BrowserSettings::from_config(&json!({ "display": raw })).display,
                want,
                "{raw}"
            );
        }
        assert_eq!(
            BrowserSettings::from_config(&json!({ "display": "hologram" })).display,
            BrowserDisplay::Headed
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "display": 7 })).display,
            BrowserDisplay::Headed
        );
        assert_eq!(BrowserDisplay::parse("nope"), None);
    }

    #[test]
    fn window_position_accepts_array_object_and_string() {
        assert_eq!(
            BrowserSettings::from_config(&json!({ "windowPosition": [1300, 20] })).window_position,
            Some((1300, 20))
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "window_position": { "x": -5, "y": 0 } }))
                .window_position,
            Some((-5, 0))
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "windowPosition": "10, 20" })).window_position,
            Some((10, 20))
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "windowPosition": "10,20,30" })).window_position,
            None
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "windowPosition": [1] })).window_position,
            None
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "windowPosition": [999_999, -999_999] }))
                .window_position,
            Some((16_384, -16_384))
        );
    }

    #[test]
    fn non_headed_modes_are_always_headless() {
        for mode in [BrowserDisplay::Viewer, BrowserDisplay::Drawer] {
            let s = BrowserSettings {
                display: mode,
                window_position: None,
                ..BrowserSettings::default()
            };
            assert!(s.headless(), "{mode:?}");
        }
    }

    #[test]
    fn engine_defaults_to_system_and_parses_cloak() {
        assert_eq!(BrowserSettings::default().engine, BrowserEngine::System);
        assert_eq!(
            BrowserSettings::from_config(&json!({})).engine,
            BrowserEngine::System
        );
        for raw in ["cloak", "CLOAK", " CloakBrowser ", "cloakbrowser"] {
            assert_eq!(
                BrowserSettings::from_config(&json!({ "engine": raw })).engine,
                BrowserEngine::Cloak,
                "{raw}"
            );
        }
        for raw in ["system", "SYSTEM", " System "] {
            assert_eq!(
                BrowserSettings::from_config(&json!({ "engine": raw })).engine,
                BrowserEngine::System,
                "{raw}"
            );
        }
        assert_eq!(
            BrowserSettings::from_config(&json!({ "engine": "netscape" })).engine,
            BrowserEngine::System
        );
        assert_eq!(
            BrowserSettings::from_config(&json!({ "engine": 7 })).engine,
            BrowserEngine::System
        );
        assert_eq!(BrowserEngine::parse("nope"), None);
    }

    #[test]
    fn cloak_parses_camel_and_snake_case() {
        let s = BrowserSettings::from_config(&json!({
            "cloak": { "executablePath": "/opt/cloak/cloak", "extraArgs": ["--foo=bar", "baz"] }
        }));
        assert_eq!(
            s.cloak.executable_path,
            Some(PathBuf::from("/opt/cloak/cloak"))
        );
        assert_eq!(s.cloak.extra_args, vec!["--foo=bar", "baz"]);

        let s = BrowserSettings::from_config(&json!({
            "cloak": { "executable_path": "  /opt/cloak/cloak  ", "extra_args": ["--x"] }
        }));
        assert_eq!(
            s.cloak.executable_path,
            Some(PathBuf::from("/opt/cloak/cloak"))
        );
        assert_eq!(s.cloak.extra_args, vec!["--x"]);
    }

    #[test]
    fn cloak_empty_path_ignored_and_non_string_args_filtered() {
        let s = BrowserSettings::from_config(&json!({
            "cloak": { "executablePath": "   ", "extraArgs": ["--ok", 7, null, true, "--also-ok"] }
        }));
        assert_eq!(s.cloak.executable_path, None);
        assert_eq!(s.cloak.extra_args, vec!["--ok", "--also-ok"]);

        let s = BrowserSettings::from_config(&json!({ "cloak": "not-an-object" }));
        assert_eq!(s.cloak, CloakSettings::default());
    }

    #[test]
    fn remote_parses_enabled_port_and_tab_id() {
        let s = BrowserSettings::from_config(&json!({
            "remote": {
                "enabled": true,
                "extensionPort": 4317,
                "tabId": 7
            }
        }));
        assert!(s.remote.enabled);
        assert_eq!(s.remote.extension_port, Some(4317));
        assert_eq!(s.remote.tab_id, Some(7));

        let s = BrowserSettings::from_config(&json!({
            "remote": {
                "enabled": true,
                "extension_port": 9,
                "tab_id": 100
            }
        }));
        assert!(s.remote.enabled);
        assert_eq!(s.remote.extension_port, Some(9));
        assert_eq!(s.remote.tab_id, Some(100));
    }
}
