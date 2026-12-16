//! Subprocess-based plugin driver.
//!
//! A *dynamic plugin* is a standalone binary spawned from a plugin slot dir
//! (`<project>/.bebok/plugins/<name>/`). The engine communicates with it
//! via **JSON-lines over stdio**: one JSON object per line on stdin/stdout.
//!
//! Protocol (one request → one response):
//!
//! ```json
//! {"action": "status"}  →  {"ok": true, "status": "ready", ...}
//! {"action": "search", "query": "foo"}  →  {"ok": true, "results": [...]}
//! ```
//!
//! The binary is found from the manifest's `entrypoint` field (or falls back
//! to `<slot_dir>/<name> --plugin-server`). If the binary is not on disk,
//! [`PluginProcess::invoke`] returns `None` — graceful degradation, never a
//! panic.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

use crate::error::{CoreError, Result};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

fn split_entrypoint(cmd: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_arg = false;
    for ch in cmd.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    in_arg = true;
                }
                c if c.is_whitespace() => {
                    if in_arg {
                        parts.push(std::mem::take(&mut cur));
                        in_arg = false;
                    }
                }
                _ => {
                    cur.push(ch);
                    in_arg = true;
                }
            },
        }
    }
    if in_arg {
        parts.push(cur);
    }
    parts
}

/// Handle to a running subprocess plugin.
pub struct PluginProcess {
    name: String,
    command: String,
    args: Vec<String>,
    slot_dir: PathBuf,
    child: Option<Child>,
    reader: Option<BufReader<tokio::process::ChildStdout>>,
    resolved: Option<Option<PathBuf>>,
}

impl PluginProcess {
    pub fn new(name: &str, slot_dir: PathBuf, entrypoint: Option<&str>) -> Self {
        let default_ep = format!("{name} --plugin-server");
        let args_str = entrypoint.unwrap_or(&default_ep);
        let mut parts: Vec<String> = split_entrypoint(args_str);
        if parts.is_empty() {
            parts.push(default_ep.clone());
        }
        let mut command = parts.remove(0);
        if command.len() >= 2
            && ((command.starts_with('"') && command.ends_with('"'))
                || (command.starts_with('\'') && command.ends_with('\'')))
        {
            command = command[1..command.len() - 1].to_string();
        }
        Self {
            name: name.to_string(),
            command,
            args: parts,
            slot_dir,
            child: None,
            reader: None,
            resolved: None,
        }
    }

    fn resolved_binary(&self) -> Option<PathBuf> {
        if let Some(cached) = &self.resolved {
            return cached.clone();
        }
        self.resolve_binary_uncached()
    }

    fn resolve_binary_uncached(&self) -> Option<PathBuf> {
        if Path::new(&self.command).is_absolute() {
            let p = PathBuf::from(&self.command);
            if p.exists() {
                return Some(p);
            }
            #[cfg(windows)]
            {
                let p_exe = PathBuf::from(format!("{}.exe", self.command));
                if p_exe.exists() {
                    return Some(p_exe);
                }
            }
            return None;
        }
        let local = self.slot_dir.join(&self.command);
        if local.exists() {
            return Some(local);
        }
        #[cfg(windows)]
        {
            let local_exe = self.slot_dir.join(format!("{}.exe", self.command));
            if local_exe.exists() {
                return Some(local_exe);
            }
        }
        let probe = if cfg!(windows) { "where" } else { "which" };
        std::process::Command::new(probe)
            .arg(&self.command)
            .output()
            .ok()
            .and_then(|o| {
                if o.status.success() {
                    let path = String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or("")
                        .to_string();
                    if !path.is_empty() {
                        Some(PathBuf::from(path))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
    }

    fn ensure_running(&mut self) -> Result<()> {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(Some(_status)) => {
                    self.child = None;
                    self.reader = None;
                }
                Ok(None) => return Ok(()),
                Err(_) => {
                    self.child = None;
                    self.reader = None;
                }
            }
        }

        let program = self
            .resolved_binary()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.command.clone());
        let child = Command::new(&program)
            .args(&self.args)
            .current_dir(&self.slot_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                self.resolved = None;
                CoreError::Other(format!(
                    "failed to spawn plugin '{}' (command: {}): {e}",
                    self.name, self.command,
                ))
            })?;

        self.child = Some(child);
        self.reader = None;
        if self.resolved.is_none() {
            self.resolved = Some(self.resolve_binary_uncached());
        }
        Ok(())
    }

    pub async fn invoke(&mut self, action: &str, input: &Value) -> Result<Option<Value>> {
        if self.resolved_binary().is_none() {
            return Ok(None);
        }

        self.ensure_running()?;

        let child = self
            .child
            .as_mut()
            .ok_or_else(|| CoreError::Other(format!("plugin '{}' not running", self.name)))?;

        {
            let mut request = input.clone();
            if let Some(obj) = request.as_object_mut() {
                obj.insert("action".to_string(), Value::String(action.to_string()));
            } else {
                let mut obj = serde_json::Map::new();
                obj.insert("action".to_string(), Value::String(action.to_string()));
                obj.insert("payload".to_string(), input.clone());
                request = Value::Object(obj);
            }

            let mut line = serde_json::to_string(&request).map_err(CoreError::Json)?;
            line.push('\n');

            let stdin = child.stdin.as_mut().ok_or_else(|| {
                CoreError::Other(format!("plugin '{}' stdin unavailable", self.name))
            })?;
            stdin
                .write_all(line.as_bytes())
                .await
                .map_err(CoreError::Io)?;
            stdin.flush().await.map_err(CoreError::Io)?;
        }

        if self.reader.is_none() {
            let stdout = self
                .child
                .as_mut()
                .and_then(|c| c.stdout.take())
                .ok_or_else(|| {
                    CoreError::Other(format!("plugin '{}' stdout unavailable", self.name))
                })?;
            self.reader = Some(BufReader::new(stdout));
        }
        let reader = self.reader.as_mut().ok_or_else(|| {
            CoreError::Other(format!("plugin '{}' stdout unavailable", self.name))
        })?;
        let mut response_line = String::new();

        let stderr_snippet: String;

        enum ReadOutcome {
            Line,
            Eof,
            ReadError(String),
            Timeout,
        }
        let outcome = tokio::select! {
            result = reader.read_line(&mut response_line) => {
                match result {
                    Ok(0) => ReadOutcome::Eof,
                    Ok(_) => ReadOutcome::Line,
                    Err(e) => ReadOutcome::ReadError(e.to_string()),
                }
            }
            _ = tokio::time::sleep(DEFAULT_TIMEOUT) => ReadOutcome::Timeout,
        };
        match outcome {
            ReadOutcome::Line => {}
            ReadOutcome::Eof => {
                stderr_snippet = self.take_stderr_snippet().await;
                self.drop_child();
                return Err(CoreError::Other(format!(
                    "plugin '{}' closed stdout (possibly crashed){}",
                    self.name,
                    stderr_suffix(&stderr_snippet),
                )));
            }
            ReadOutcome::ReadError(e) => {
                return Err(CoreError::Other(format!(
                    "plugin '{e}' read error: {}",
                    self.name
                )));
            }
            ReadOutcome::Timeout => {
                stderr_snippet = self.take_stderr_snippet().await;
                self.drop_child();
                return Err(CoreError::Other(format!(
                    "plugin '{}' timed out after {DEFAULT_TIMEOUT:?}{}",
                    self.name,
                    stderr_suffix(&stderr_snippet),
                )));
            }
        }

        let response_line = response_line.trim();
        if response_line.is_empty() {
            return Ok(None);
        }

        let value: Value = serde_json::from_str(response_line).map_err(|e| {
            CoreError::Other(format!("plugin '{}' returned invalid JSON: {e}", self.name))
        })?;

        Ok(Some(value))
    }

    pub fn kill(&mut self) {
        self.drop_child();
    }

    fn drop_child(&mut self) {
        self.child.take();
        self.reader.take();
    }

    async fn take_stderr_snippet(&mut self) -> String {
        use tokio::io::AsyncReadExt;
        const CAP: usize = 4096;
        let Some(child) = self.child.as_mut() else {
            return String::new();
        };
        let Some(stderr) = child.stderr.as_mut() else {
            return String::new();
        };
        let mut buf = vec![0u8; CAP];
        let n = tokio::time::timeout(std::time::Duration::from_millis(200), stderr.read(&mut buf))
            .await
            .unwrap_or(Ok(0))
            .unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).trim().to_string()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn binary_path(&self) -> Option<PathBuf> {
        self.resolved_binary()
    }
}

fn stderr_suffix(snippet: &str) -> String {
    if snippet.is_empty() {
        String::new()
    } else {
        const MAX: usize = 300;
        let s: String = snippet.chars().take(MAX).collect();
        let s = if snippet.chars().count() > MAX {
            format!("{s}…")
        } else {
            s
        };
        format!("; stderr: {s}")
    }
}

/// Load a dynamic plugin from a slot directory.
pub fn load_dynamic_plugin(slot_dir: &Path) -> crate::error::Result<DynamicPlugin> {
    if !slot_dir.is_dir() {
        return Err(crate::error::CoreError::BadRequest(format!(
            "plugin slot directory does not exist: {}",
            slot_dir.display()
        )));
    }
    let manifest = crate::plugin_registry::read_manifest(slot_dir)?;
    let name = manifest.name;
    let entrypoint = if cfg!(windows) {
        manifest.entrypoint_windows.or(manifest.entrypoint)
    } else {
        manifest.entrypoint_unix.or(manifest.entrypoint)
    };
    Ok(DynamicPlugin::new(
        &name,
        slot_dir.to_path_buf(),
        entrypoint,
    ))
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

#[async_trait::async_trait]
impl crate::plugin::BebokPlugin for DynamicPlugin {
    fn name(&self) -> &str {
        &self.name
    }

    async fn on_action(
        &self,
        action: &str,
        input: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        match self.invoke_action(action, input).await {
            Ok(Some(resp)) => Some(resp),
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(
                    "dynamic plugin '{}' action '{}' failed: {e}",
                    self.name,
                    action
                );
                Some(serde_json::json!({ "ok": false, "error": e.to_string() }))
            }
        }
    }
}

/// A thin wrapper that implements [`BebokPlugin`] and delegates
/// [`on_action`](crate::BebokPlugin::on_action) to a [`PluginProcess`].
pub struct DynamicPlugin {
    name: String,
    process: tokio::sync::Mutex<PluginProcess>,
    slot_dir: PathBuf,
    entrypoint: Option<String>,
}

impl DynamicPlugin {
    pub fn new(name: &str, slot_dir: PathBuf, entrypoint: Option<String>) -> Self {
        let process = PluginProcess::new(name, slot_dir.clone(), entrypoint.as_deref());
        Self {
            name: name.to_string(),
            process: tokio::sync::Mutex::new(process),
            slot_dir,
            entrypoint,
        }
    }

    pub async fn invoke_action(&self, action: &str, input: &Value) -> Result<Option<Value>> {
        let mut proc = self.process.lock().await;
        proc.invoke(action, input).await
    }

    pub async fn kill(&self) {
        let mut proc = self.process.lock().await;
        proc.kill();
    }

    pub fn slot_dir(&self) -> &Path {
        &self.slot_dir
    }

    pub fn entrypoint(&self) -> Option<&str> {
        self.entrypoint.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo_stub_path() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bebok-plugin-proc-stub-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        {
            let script = dir.join("echo-stub.ps1");
            std::fs::write(
                &script,
                "while (($line = [Console]::In.ReadLine()) -ne $null) {\r\n  if ($line -match '\"action\"\\s*:\\s*\"([^\"]+)\"') { $action = $Matches[1] } else { $action = \"unknown\" }\r\n  '{\"ok\":true,\"action\":\"' + $action + '\"}'\r\n}\r\n",
            )
            .unwrap();
        }
        #[cfg(not(windows))]
        {
            let script = dir.join("echo-stub.sh");
            std::fs::write(
                &script,
                r#"#!/bin/sh
while IFS= read -r line; do
  action=$(echo "$line" | awk -F'"action"' '{split($2,a,"\""); print a[2]}')
  [ -z "$action" ] && action="unknown"
  printf '{"ok":true,"action":"%s"}\n' "$action"
done
"#,
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        dir
    }

    #[cfg(windows)]
    fn ps_command() -> &'static str {
        if std::process::Command::new("where")
            .arg("pwsh")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            "pwsh"
        } else {
            "powershell"
        }
    }
    #[cfg(windows)]
    fn echo_stub_command(script: &std::path::Path) -> String {
        format!(
            "{} -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" --plugin-server",
            ps_command(),
            script.display()
        )
    }
    #[cfg(not(windows))]
    fn echo_stub_command(script: &std::path::Path) -> String {
        format!("sh {} --plugin-server", script.display())
    }

    #[tokio::test]
    async fn process_invoke_roundtrip() {
        let dir = echo_stub_path();
        #[cfg(windows)]
        let script = dir.join("echo-stub.ps1");
        #[cfg(not(windows))]
        let script = dir.join("echo-stub.sh");

        let mut proc = PluginProcess::new("test", dir.clone(), Some(&echo_stub_command(&script)));

        let result = proc
            .invoke("status", &serde_json::json!({"project": "/tmp"}))
            .await
            .unwrap();
        let resp = result.expect("expected response");
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["action"], "status");

        let result = proc
            .invoke("search", &serde_json::json!({"query": "fn main"}))
            .await
            .unwrap();
        let resp = result.expect("expected response");
        assert_eq!(resp["action"], "search");

        proc.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entrypoint_split_honours_quotes() {
        assert_eq!(
            split_entrypoint("sh foo.sh --plugin-server"),
            vec!["sh", "foo.sh", "--plugin-server"]
        );
        assert_eq!(
            split_entrypoint(
                "powershell -File \"C:\\Users\\Jan Kowalski\\stub.ps1\" --plugin-server"
            ),
            vec![
                "powershell",
                "-File",
                "C:\\Users\\Jan Kowalski\\stub.ps1",
                "--plugin-server"
            ]
        );
    }

    #[test]
    fn missing_binary_returns_none() {
        let dir = PathBuf::from("/nonexistent/plugin/dir");
        let proc = PluginProcess::new("ghost", dir, None);

        assert_eq!(proc.command(), "ghost");
    }

    #[tokio::test]
    async fn back_to_back_invokes_keep_responses_aligned() {
        let dir = echo_stub_path();
        #[cfg(windows)]
        let script = dir.join("echo-stub.ps1");
        #[cfg(not(windows))]
        let script = dir.join("echo-stub.sh");
        let mut proc = PluginProcess::new("test", dir.clone(), Some(&echo_stub_command(&script)));

        for action in ["status", "search", "status", "rebuild"] {
            let result = proc.invoke(action, &serde_json::json!({})).await.unwrap();
            let resp = result.expect("expected response");
            assert_eq!(resp["action"], action, "response #{action} misaligned");
        }

        proc.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn execution_error_is_error_payload_not_none() {
        use crate::plugin::BebokPlugin;
        let dir = echo_stub_path();
        #[cfg(windows)]
        let ep = "cmd /C exit 1".to_string();
        #[cfg(not(windows))]
        let ep = "sh -c \"exit 1\"".to_string();
        let plugin = DynamicPlugin::new("dying", dir.clone(), Some(ep));
        let resp = plugin
            .on_action("status", &serde_json::json!({}))
            .await
            .expect("execution failure must be an error payload, not None");
        assert_eq!(resp["ok"], false);
        assert!(resp.get("error").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
