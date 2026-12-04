//! `xdebug` config section and server <-> project path mapping.
//!
//! ```json
//! "xdebug": {
//!   "enabled": true,
//!   "port": 9003,
//!   "bind": "0.0.0.0",
//!   "break_at_first_line": false,
//!   "idekey": "",
//!   "max_children": 100, "max_data": 10000, "max_depth": 1,
//!   "servers": [
//!     { "name": "ddev", "host": "https://app.ddev.site",
//!       "mappings": [{ "remote": "/var/www/html", "local": "." }] },
//!     { "name": "dev4", "host": "https://dev4.example.com",
//!       "mappings": [{ "remote": "/home/app/www", "local": "." }],
//!       "tunnel": { "enabled": true, "target": "user@dev4.example.com", "remote_port": 9003 },
//!       "trigger_value": "secret-from-xdebug.trigger_value" }
//!   ]
//! }
//! ```
//!
//! `local` is relative to the project root (or absolute). A server with an
//! SSH `tunnel` gets a reverse forward (`ssh -N -R remote_port:127.0.0.1:port`)
//! while the listener runs, so Xdebug on that host connects to its own
//! `127.0.0.1:remote_port` (`xdebug.client_host=127.0.0.1`).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_PORT: u16 = 9003;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct XdebugConfig {
    /// Master toggle: listener + agent tools exist only when true.
    pub enabled: bool,
    /// DBGp port to listen on (Xdebug 3 default 9003).
    pub port: u16,
    /// Bind address; `0.0.0.0` so Docker containers (ddev) can reach it.
    pub bind: String,
    /// Stop on the first line of every new debug session.
    pub break_at_first_line: bool,
    /// Accept only sessions with this IDE key (empty = any).
    pub idekey: String,
    pub max_children: u32,
    pub max_data: u32,
    pub max_depth: u32,
    pub servers: Vec<XdebugServer>,
}

impl Default for XdebugConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            bind: "0.0.0.0".to_string(),
            break_at_first_line: false,
            idekey: String::new(),
            max_children: 100,
            max_data: 10_000,
            max_depth: 1,
            servers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct XdebugServer {
    pub name: String,
    /// Informational (the site URL); shown in the UI.
    pub host: String,
    pub mappings: Vec<PathMapping>,
    pub tunnel: Option<SshTunnel>,
    /// Value of the server's `xdebug.trigger_value` (empty = any). Sent as
    /// the trigger cookie when Bebok runs a request against this `host`.
    pub trigger_value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PathMapping {
    /// Absolute path on the server (`/var/www/html`).
    pub remote: String,
    /// Project-relative (or absolute) local path (`.`, `web`).
    pub local: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshTunnel {
    pub enabled: bool,
    /// `user@host` (or a `~/.ssh/config` alias).
    pub target: String,
    /// Port Xdebug connects to on the remote host.
    pub remote_port: u16,
    /// SSH port (default: ssh's own default / config).
    pub ssh_port: Option<u16>,
    /// Private key file (`-i`).
    pub identity_file: Option<String>,
    /// Extra `ssh` arguments placed before the target.
    pub extra_args: Vec<String>,
}

impl Default for SshTunnel {
    fn default() -> Self {
        Self {
            enabled: true,
            target: String::new(),
            remote_port: DEFAULT_PORT,
            ssh_port: None,
            identity_file: None,
            extra_args: Vec::new(),
        }
    }
}

impl XdebugConfig {
    /// Parse the raw `xdebug` section; a bare bool toggles `enabled`.
    /// An invalid section falls back to the defaults (with a warning).
    pub fn from_value(v: &Value) -> Self {
        match v {
            Value::Null => Self::default(),
            Value::Bool(b) => Self {
                enabled: *b,
                ..Self::default()
            },
            other => serde_json::from_value(other.clone()).unwrap_or_else(|e| {
                tracing::warn!("invalid `xdebug` config ({e}); using defaults");
                Self::default()
            }),
        }
    }
}

impl XdebugConfig {
    /// The config the engine actually runs with for `root`:
    /// - a PHP project (see [`is_php_project`]) without an explicit `enabled`
    ///   gets Xdebug on, so breakpoints and the agent tools work out of the box;
    /// - a ddev project gets an implicit `ddev` server (`/var/www/html` -> `.`)
    ///   after the configured ones, so a wrong or missing mapping still
    ///   resolves (server selection prefers mappings whose local file exists).
    pub fn resolve(root: &Path, v: &Value) -> Self {
        let mut cfg = Self::from_value(v);
        let explicit = v.is_boolean() || v.get("enabled").is_some_and(Value::is_boolean);
        if !explicit && is_php_project(root) {
            cfg.enabled = true;
        }
        if let Some(ddev) = ddev_server(root)
            && !cfg.servers.iter().any(|s| s.name == ddev.name)
        {
            cfg.servers.push(ddev);
        }
        cfg
    }
}

/// Name of the implicit server added for ddev projects.
pub const DDEV_SERVER: &str = "ddev (auto)";

/// `.ddev/config.yaml` -> `{ name: "ddev (auto)", host: https://<name>.ddev.site,
/// mappings: /var/www/html -> . }` (ddev mounts the project root there).
pub fn ddev_server(root: &Path) -> Option<XdebugServer> {
    let text = std::fs::read_to_string(root.join(".ddev").join("config.yaml")).ok()?;
    let name = text
        .lines()
        .find_map(|l| l.strip_prefix("name:"))
        .map(|n| n.trim().trim_matches(['"', '\'']).to_string())
        .filter(|n| !n.is_empty());
    Some(XdebugServer {
        name: DDEV_SERVER.to_string(),
        host: name
            .map(|n| format!("https://{n}.ddev.site"))
            .unwrap_or_default(),
        mappings: vec![PathMapping {
            remote: "/var/www/html".into(),
            local: ".".into(),
        }],
        tunnel: None,
        trigger_value: String::new(),
    })
}

/// A project PHP can run in: ddev, composer, or PHP sources at the top
/// (root, `htdocs`, `public`, `web`, `src`).
pub fn is_php_project(root: &Path) -> bool {
    if root.join(".ddev").join("config.yaml").is_file() || root.join("composer.json").is_file() {
        return true;
    }
    ["", "htdocs", "public", "web", "src", "app"]
        .iter()
        .filter_map(|d| std::fs::read_dir(root.join(d)).ok())
        .any(|entries| {
            entries.flatten().take(500).any(|e| {
                e.path()
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("php"))
            })
        })
}

// ---------------------------------------------------------------------------
// URIs
// ---------------------------------------------------------------------------

/// `file:///var/www/a%20b.php` -> `/var/www/a b.php`;
/// `file:///C:/x.php` -> `C:/x.php`. Non-file URIs (`dbgp://...`) come back as is.
pub fn uri_to_path(uri: &str) -> String {
    let Some(rest) = uri.strip_prefix("file://") else {
        return uri.to_string();
    };
    let decoded = percent_decode(rest);
    // `/C:/x` -> `C:/x` (Windows drive paths).
    let b = decoded.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        return decoded[1..].to_string();
    }
    decoded
}

/// Inverse of [`uri_to_path`].
pub fn path_to_uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    let b = path.as_bytes();
    let prefixed = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        format!("/{path}")
    } else {
        path
    };
    format!("file://{}", percent_encode(&prefixed))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 3 <= bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:@!$&'()*+,;=".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Mapping
// ---------------------------------------------------------------------------

/// Normalise to `/`-separated, no trailing slash (except the root itself).
fn norm(p: &str) -> String {
    let s = p.replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// `rest` of `path` after `prefix` on a component boundary.
fn strip_component_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix == "/" {
        return path.strip_prefix('/');
    }
    let rest = path.strip_prefix(prefix)?;
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix('/')
    }
}

/// Lexically clean a path (`a/./b/../c` -> `a/c`) without touching the disk.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Path translator for one debug session (one server's mappings).
#[derive(Debug, Clone)]
pub struct Mapper {
    root: PathBuf,
    /// `(remote prefix, local absolute prefix as /-string)`.
    pairs: Vec<(String, String)>,
}

impl Mapper {
    pub fn new(root: &Path, mappings: &[PathMapping]) -> Self {
        let pairs = mappings
            .iter()
            .filter(|m| !m.remote.trim().is_empty())
            .map(|m| {
                let local = Path::new(m.local.trim());
                let abs = if local.is_absolute() {
                    clean(local)
                } else {
                    clean(&root.join(local))
                };
                (norm(m.remote.trim()), norm(&abs.to_string_lossy()))
            })
            .collect();
        Self {
            root: root.to_path_buf(),
            pairs,
        }
    }

    /// Mapper without mappings: server paths are local paths (PHP on this machine).
    pub fn identity(root: &Path) -> Self {
        Self::new(root, &[])
    }

    pub fn has_mappings(&self) -> bool {
        !self.pairs.is_empty()
    }

    /// Server path -> local absolute path (longest matching prefix wins);
    /// `None` when no mapping covers it and it is not a local path already.
    pub fn to_local(&self, remote: &str) -> Option<PathBuf> {
        let remote = norm(remote);
        let best = self
            .pairs
            .iter()
            .filter_map(|(r, l)| strip_component_prefix(&remote, r).map(|rest| (r.len(), l, rest)))
            .max_by_key(|(len, _, _)| *len);
        if let Some((_, local, rest)) = best {
            let p = if rest.is_empty() {
                PathBuf::from(local)
            } else {
                Path::new(local).join(rest)
            };
            return Some(p);
        }
        let p = PathBuf::from(&remote);
        if p.is_absolute() && p.starts_with(&self.root) {
            return Some(p);
        }
        None
    }

    /// Local absolute path -> server path (longest matching local prefix).
    pub fn to_remote(&self, local: &Path) -> String {
        let local = norm(&clean(local).to_string_lossy());
        let best = self
            .pairs
            .iter()
            .filter_map(|(r, l)| strip_component_prefix(&local, l).map(|rest| (l.len(), r, rest)))
            .max_by_key(|(len, _, _)| *len);
        match best {
            Some((_, remote, "")) => remote.clone(),
            Some((_, remote, rest)) if remote == "/" => format!("/{rest}"),
            Some((_, remote, rest)) => format!("{remote}/{rest}"),
            None => local,
        }
    }

    /// Project-relative `/` path for a local absolute path (None outside the project).
    pub fn relative(&self, local: &Path) -> Option<String> {
        let rel = clean(local).strip_prefix(&self.root).ok()?.to_path_buf();
        Some(rel.to_string_lossy().replace('\\', "/"))
    }

    /// Server URI -> project-relative path, if it maps into the project.
    pub fn uri_to_relative(&self, uri: &str) -> Option<String> {
        self.to_local(&uri_to_path(uri))
            .and_then(|p| self.relative(&p))
    }

    /// Project-relative path -> server URI.
    pub fn relative_to_uri(&self, rel: &str) -> String {
        let local = clean(&self.root.join(rel));
        path_to_uri(&self.to_remote(&local))
    }
}

/// Pick the server whose mappings cover the session's entry file. Several
/// matches (one checkout served by ddev *and* a remote box) are resolved by
/// preferring the one whose mapped local file exists.
pub fn select_server<'a>(
    root: &Path,
    servers: &'a [XdebugServer],
    file_uri: &str,
) -> Option<&'a XdebugServer> {
    let remote = uri_to_path(file_uri);
    let candidates: Vec<(&XdebugServer, PathBuf)> = servers
        .iter()
        .filter(|s| !s.mappings.is_empty())
        .filter_map(|s| {
            let m = Mapper::new(root, &s.mappings);
            if !m
                .pairs
                .iter()
                .any(|(r, _)| strip_component_prefix(&norm(&remote), r).is_some())
            {
                return None;
            }
            m.to_local(&remote).map(|p| (s, p))
        })
        .collect();
    candidates
        .iter()
        .find(|(_, p)| p.exists())
        .or_else(|| candidates.first())
        .map(|(s, _)| *s)
}

/// Server for a connection whose entry file says nothing (`dbgp://stdin`
/// from `php -r`, an eval'd script): a loopback peer came in through an SSH
/// reverse tunnel, so the (first) tunnelled server; otherwise the only
/// configured server with mappings, if there is exactly one.
pub fn fallback_server<'a>(servers: &'a [XdebugServer], peer: &str) -> Option<&'a XdebugServer> {
    let loopback = peer
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback());
    let tunnelled = || {
        servers
            .iter()
            .find(|s| !s.mappings.is_empty() && s.tunnel.as_ref().is_some_and(|t| t.enabled))
    };
    if loopback && let Some(s) = tunnelled() {
        return Some(s);
    }
    let mut mapped = servers
        .iter()
        .filter(|s| !s.mappings.is_empty() && s.name != DDEV_SERVER);
    match (mapped.next(), mapped.next()) {
        (Some(s), None) => Some(s),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\proj")
        } else {
            PathBuf::from("/home/me/proj")
        }
    }

    #[test]
    fn uri_roundtrip() {
        assert_eq!(uri_to_path("file:///var/www/a%20b.php"), "/var/www/a b.php");
        assert_eq!(uri_to_path("file:///C:/x/y.php"), "C:/x/y.php");
        assert_eq!(path_to_uri("/var/www/a b.php"), "file:///var/www/a%20b.php");
        assert_eq!(path_to_uri(r"C:\x\y.php"), "file:///C:/x/y.php");
        assert_eq!(uri_to_path("dbgp://1"), "dbgp://1");
    }

    #[test]
    fn maps_both_ways_with_longest_prefix() {
        let m = Mapper::new(
            &root(),
            &[
                PathMapping {
                    remote: "/var/www/html/".into(),
                    local: ".".into(),
                },
                PathMapping {
                    remote: "/var/www/html/vendor".into(),
                    local: "libs/vendor".into(),
                },
            ],
        );
        assert_eq!(
            m.uri_to_relative("file:///var/www/html/src/A.php")
                .as_deref(),
            Some("src/A.php")
        );
        assert_eq!(
            m.uri_to_relative("file:///var/www/html/vendor/x/B.php")
                .as_deref(),
            Some("libs/vendor/x/B.php")
        );
        assert_eq!(
            m.relative_to_uri("libs/vendor/x/B.php"),
            "file:///var/www/html/vendor/x/B.php"
        );
        assert_eq!(
            m.relative_to_uri("src/A.php"),
            "file:///var/www/html/src/A.php"
        );
        // Component boundary: /var/www/html2 is not under /var/www/html.
        assert_eq!(m.uri_to_relative("file:///var/www/html2/a.php"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn identity_mapper_keeps_local_paths() {
        let m = Mapper::identity(&root());
        assert_eq!(
            m.uri_to_relative("file:///home/me/proj/index.php")
                .as_deref(),
            Some("index.php")
        );
        assert_eq!(
            m.relative_to_uri("index.php"),
            "file:///home/me/proj/index.php"
        );
        assert_eq!(m.uri_to_relative("file:///etc/passwd"), None);
    }

    #[test]
    fn selects_server_by_mapping() {
        let servers = vec![
            XdebugServer {
                name: "a".into(),
                mappings: vec![PathMapping {
                    remote: "/srv/a".into(),
                    local: ".".into(),
                }],
                ..Default::default()
            },
            XdebugServer {
                name: "b".into(),
                mappings: vec![PathMapping {
                    remote: "/var/www/html".into(),
                    local: ".".into(),
                }],
                ..Default::default()
            },
        ];
        let s = select_server(&root(), &servers, "file:///var/www/html/index.php").unwrap();
        assert_eq!(s.name, "b");
        assert!(select_server(&root(), &servers, "file:///opt/x.php").is_none());
    }

    #[test]
    fn config_parses_bool_and_object() {
        assert!(XdebugConfig::from_value(&Value::Bool(true)).enabled);
        let c = XdebugConfig::from_value(&serde_json::json!({
            "enabled": true, "port": 9100,
            "servers": [{ "name": "r", "tunnel": { "target": "u@h" } }]
        }));
        assert_eq!(c.port, 9100);
        assert_eq!(c.bind, "0.0.0.0");
        let t = c.servers[0].tunnel.as_ref().unwrap();
        assert!(t.enabled);
        assert_eq!(t.remote_port, 9003);
    }
}
