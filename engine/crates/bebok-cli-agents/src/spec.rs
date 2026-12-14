//! `CliSpec` — the CLI-specific knobs, read out of a provider's `extra` map.
//!
//! No new config sections: a CLI provider is an ordinary entry in
//! `providers[]` with `kind: "cli"`, and everything CLI-specific lives in
//! `extra`, which the config store already round-trips verbatim.

use serde_json::Value;

use crate::backend::{CliError, CliMode};

/// Default per-turn timeout when `extra.timeout_secs` is absent.
pub const DEFAULT_TIMEOUT_SECS: u64 = 900;
/// Hard floor: below this a CLI cannot even boot.
pub const MIN_TIMEOUT_SECS: u64 = 30;
/// Hard ceiling: a hung CLI must not pin a turn forever.
pub const MAX_TIMEOUT_SECS: u64 = 7200;

/// `extra.profile`: how much of the CLI's own configuration a turn sees.
///
/// * `bebok` (default): Bebok's managed profile on top of the user's settings
///   (`--setting-sources user`, strict MCP).
/// * `user`: the user's configuration as today; only overrides and project
///   files are layered on top.
/// * `isolated`: `CLAUDE_CONFIG_DIR` points at the profile, so none of the
///   user's configuration is read. Needs its own login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileMode {
    #[default]
    Bebok,
    User,
    Isolated,
}

/// `extra.system_prompt_mode`: whether Bebok's system prompt is appended to the
/// CLI's default prompt or replaces it. Applies to `bebok` and `isolated`;
/// `user` keeps the historical append.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SystemPromptMode {
    #[default]
    Append,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliSpec {
    /// Backend id (`extra.backend`, e.g. `"claude"`).
    pub backend: String,
    /// Explicit binary path (`extra.command`), bypassing discovery.
    pub command: Option<String>,
    /// Extra user flags appended verbatim (`extra.args`).
    pub args: Vec<String>,
    /// `extra.mode`: `agent` (default) or `text`.
    pub mode: CliMode,
    /// `extra.allow_write`. **False by default**: CLI edits bypass Bebok's
    /// permission engine and change tracking.
    pub allow_write: bool,
    /// `extra.timeout_secs`, clamped to [`MIN_TIMEOUT_SECS`]..=[`MAX_TIMEOUT_SECS`].
    pub timeout_secs: u64,
    /// `extra.max_turns`.
    pub max_turns: Option<u32>,
    /// `extra.profile`.
    pub profile: ProfileMode,
    /// `extra.profile_overrides`: an object deep-merged over the profile's
    /// `settings.json` (objects merge key by key, anything else replaces).
    pub profile_overrides: Option<Value>,
    /// `extra.system_prompt_mode`.
    pub system_prompt_mode: SystemPromptMode,
    /// `extra.bebok_tools` (default **true**): mount Bebok's own tools in the
    /// CLI as the `bebok` MCP server (`bebok-server mcp`). Only takes effect
    /// in a managed profile (`bebok` / `isolated`), gated by Bebok's hooks or,
    /// for a CLI without them, by `allow_write` / the read-only mount; see
    /// [`CliSpec::bebok_mcp_active_for`].
    pub bebok_tools: bool,
}

/// Default for `extra.idle_secs`: a pooled CLI idle this long is closed.
pub const DEFAULT_IDLE_SECS: u64 = 600;
/// Default for `extra.max_processes`: pooled CLIs per project instance.
pub const DEFAULT_MAX_PROCESSES: usize = 4;

/// `extra.persistent` and its knobs: keep one CLI process per main session
/// alive between turns (see [`crate::session_pool`]). Parsed separately from
/// [`CliSpec`] because it says how the process is *kept*, not what it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistentOpts {
    /// `extra.persistent` (default **false**: one process per turn, as before).
    pub enabled: bool,
    /// `extra.idle_secs` (default [`DEFAULT_IDLE_SECS`], at least 1).
    pub idle_secs: u64,
    /// `extra.max_processes` (default [`DEFAULT_MAX_PROCESSES`], at least 1).
    pub max_processes: usize,
}

impl Default for PersistentOpts {
    fn default() -> Self {
        Self {
            enabled: false,
            idle_secs: DEFAULT_IDLE_SECS,
            max_processes: DEFAULT_MAX_PROCESSES,
        }
    }
}

impl PersistentOpts {
    /// Read the options out of a provider entry's `extra` map. Anything
    /// missing or of the wrong type keeps its default.
    pub fn from_extra(extra: &serde_json::Map<String, Value>) -> Self {
        let d = Self::default();
        Self {
            enabled: extra
                .get("persistent")
                .and_then(Value::as_bool)
                .unwrap_or(d.enabled),
            idle_secs: extra
                .get("idle_secs")
                .and_then(Value::as_u64)
                .unwrap_or(d.idle_secs)
                .max(1),
            max_processes: extra
                .get("max_processes")
                .and_then(Value::as_u64)
                .map(|n| n.min(usize::MAX as u64) as usize)
                .unwrap_or(d.max_processes)
                .max(1),
        }
    }

    pub fn idle(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.idle_secs)
    }
}

impl CliSpec {
    /// Read a spec out of a provider entry's `extra` map.
    ///
    /// Missing `extra.backend` is an error rather than a default: guessing the
    /// backend from the provider name would silently run the wrong binary.
    pub fn from_extra(extra: &serde_json::Map<String, Value>) -> Result<Self, CliError> {
        let backend = extra
            .get("backend")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CliError::Config("providers[].extra.backend is required for kind \"cli\"".into())
            })?
            .to_string();

        let mode = match extra.get("mode").and_then(Value::as_str) {
            None => CliMode::Agent,
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "agent" => CliMode::Agent,
                "text" => CliMode::Text,
                other => {
                    return Err(CliError::Config(format!(
                        "extra.mode must be \"agent\" or \"text\", got \"{other}\""
                    )));
                }
            },
        };

        let command = extra
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let args: Vec<String> = extra
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let timeout_secs = extra
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS);

        let max_turns = extra
            .get("max_turns")
            .and_then(Value::as_u64)
            .map(|n| n.min(u32::MAX as u64) as u32)
            .filter(|n| *n > 0);

        let profile = match extra.get("profile").and_then(Value::as_str) {
            None => ProfileMode::Bebok,
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "bebok" => ProfileMode::Bebok,
                "user" => ProfileMode::User,
                "isolated" => ProfileMode::Isolated,
                other => {
                    return Err(CliError::Config(format!(
                        "extra.profile must be \"bebok\", \"user\" or \"isolated\", got \"{other}\""
                    )));
                }
            },
        };

        let profile_overrides = match extra.get("profile_overrides") {
            None | Some(Value::Null) => None,
            Some(value @ Value::Object(_)) => Some(value.clone()),
            Some(_) => {
                return Err(CliError::Config(
                    "extra.profile_overrides must be a JSON object".into(),
                ));
            }
        };

        let system_prompt_mode = match extra.get("system_prompt_mode").and_then(Value::as_str) {
            None => SystemPromptMode::Append,
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "append" => SystemPromptMode::Append,
                "replace" => SystemPromptMode::Replace,
                other => {
                    return Err(CliError::Config(format!(
                        "extra.system_prompt_mode must be \"append\" or \"replace\", got \"{other}\""
                    )));
                }
            },
        };

        // SECURITY: a permission bypass smuggled in through the user's own
        // flags would defeat the profile's rules. Refused outright, not
        // filtered, so the user learns why the turn did not run.
        if let Some(bad) = args.iter().find(|arg| {
            arg.contains("bypassPermissions")
                || arg.contains("danger-full-access")
                || arg.contains("allow-all-tools")
                || arg.contains("allow-all-paths")
                || matches!(
                    arg.as_str(),
                    "--dangerously-skip-permissions"
                        | "--dangerously-bypass-approvals-and-sandbox"
                        | "--yolo"
                        | "--allow-all-tools"
                        | "--allow-all-paths"
                )
        }) {
            return Err(CliError::Config(format!(
                "extra.args may not contain \"{bad}\": permission bypass is never allowed for a CLI provider"
            )));
        }

        Ok(Self {
            backend,
            command,
            args,
            mode,
            allow_write: extra
                .get("allow_write")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            timeout_secs,
            max_turns,
            profile,
            profile_overrides,
            system_prompt_mode,
            bebok_tools: extra
                .get("bebok_tools")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        })
    }

    /// Whether Bebok's tools are mounted as the CLI's `bebok` MCP server, for
    /// a backend that does (`has_hooks = true`) or does not have Bebok's
    /// permission hooks ([`crate::backend::CliCapabilities::permission_hooks`]).
    ///
    /// Rule: `bebok_tools && profile != user && (has_hooks || allow_write ||
    /// read-only mount)`.
    ///
    /// SECURITY: `bebok-server mcp` runs every call without asking (the client
    /// is the gatekeeper), so mounting it needs *some* gate:
    /// * `user` profile: never. Bebok does not own the CLI's configuration
    ///   there, so it cannot vouch for what else is mounted or allowed.
    /// * hooks (Claude Code): the `PreToolUse` hook gates every MCP call
    ///   through Bebok's permission engine.
    /// * no hooks, `allow_write = true`: the user explicitly opted in to
    ///   ungated writes; the CLI's own edits bypass Bebok the same way, so the
    ///   bridge adds no new authority.
    /// * no hooks, `allow_write = false`: the turn runs with `req.write =
    ///   false` and every backend mounts the server through
    ///   `backends::claude::bebok_mcp_server(cwd, req.write)`, which adds
    ///   `--read-only` and drops every mutating Bebok tool
    ///   ([`Self::bebok_mcp_read_only`]). A new backend MUST mount through
    ///   that helper (or pass `--read-only` itself) to qualify.
    ///
    /// `allow_write` stays false by default and the `extra.args` bypass
    /// denylist in [`Self::from_extra`] is unchanged.
    pub fn bebok_mcp_active_for(&self, has_hooks: bool) -> bool {
        self.bebok_tools
            && self.profile != ProfileMode::User
            && (has_hooks || self.allow_write || self.bebok_mcp_read_only())
    }

    /// Whether the `bebok` MCP server is mounted with `--read-only`: exactly
    /// when the turn may not write (`req.write` mirrors `allow_write`, see
    /// `provider.rs`), matching `bebok_mcp_server(cwd, write)`.
    pub fn bebok_mcp_read_only(&self) -> bool {
        !self.allow_write
    }

    /// The turn timeout.
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.timeout_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn extra(v: Value) -> serde_json::Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => panic!("expected object"),
        }
    }

    #[test]
    fn minimal_spec_defaults_to_read_only_agent() {
        let spec = CliSpec::from_extra(&extra(json!({ "backend": "claude" }))).unwrap();
        assert_eq!(spec.backend, "claude");
        assert_eq!(spec.mode, CliMode::Agent);
        assert!(!spec.allow_write, "writing must be opt-in");
        assert_eq!(spec.timeout_secs, DEFAULT_TIMEOUT_SECS);
        assert_eq!(spec.max_turns, None);
        assert!(spec.args.is_empty());
        assert!(spec.bebok_tools, "Bebok's tools are mounted by default");
        assert!(spec.bebok_mcp_active_for(true));
        assert!(spec.bebok_mcp_active_for(false), "read-only mount suffices");
        assert!(spec.bebok_mcp_read_only());
    }

    #[test]
    fn bebok_tools_can_be_disabled_and_never_bridge_in_user_mode() {
        let off = CliSpec::from_extra(&extra(json!({ "backend": "claude", "bebok_tools": false })))
            .unwrap();
        assert!(!off.bebok_mcp_active_for(true));
        assert!(!off.bebok_mcp_active_for(false));
        let user =
            CliSpec::from_extra(&extra(json!({ "backend": "claude", "profile": "user" }))).unwrap();
        assert!(user.bebok_tools);
        assert!(
            !user.bebok_mcp_active_for(true),
            "user mode has no hook to gate MCP calls"
        );
        assert!(!user.bebok_mcp_active_for(false));
    }

    #[test]
    fn hookless_backends_bridge_read_only_or_with_explicit_write() {
        let ro = CliSpec::from_extra(&extra(json!({ "backend": "grok" }))).unwrap();
        assert!(ro.bebok_mcp_active_for(false));
        assert!(
            ro.bebok_mcp_read_only(),
            "no hooks, no write: read-only mount"
        );
        let rw =
            CliSpec::from_extra(&extra(json!({ "backend": "grok", "allow_write": true }))).unwrap();
        assert!(rw.bebok_mcp_active_for(false));
        assert!(!rw.bebok_mcp_read_only());
        let isolated_user = CliSpec::from_extra(&extra(json!({
            "backend": "copilot", "profile": "user", "allow_write": true
        })))
        .unwrap();
        assert!(
            !isolated_user.bebok_mcp_active_for(false),
            "user mode never bridges"
        );
    }

    #[test]
    fn profile_keys_parse_every_documented_value() {
        for (raw, want) in [
            ("bebok", ProfileMode::Bebok),
            ("user", ProfileMode::User),
            (" Isolated ", ProfileMode::Isolated),
        ] {
            let spec = CliSpec::from_extra(&extra(json!({ "backend": "claude", "profile": raw })))
                .unwrap();
            assert_eq!(spec.profile, want, "{raw}");
        }
        let spec = CliSpec::from_extra(&extra(json!({
            "backend": "claude",
            "system_prompt_mode": "replace",
            "profile_overrides": { "env": { "FOO": "1" } },
        })))
        .unwrap();
        assert_eq!(spec.system_prompt_mode, SystemPromptMode::Replace);
        assert_eq!(
            spec.profile_overrides,
            Some(json!({ "env": { "FOO": "1" } }))
        );
    }

    #[test]
    fn permission_bypass_in_extra_args_is_refused() {
        for bad in [
            json!({ "backend": "c", "args": ["--dangerously-skip-permissions"] }),
            json!({ "backend": "c", "args": ["--permission-mode", "bypassPermissions"] }),
            json!({ "backend": "codex", "args": ["--dangerously-bypass-approvals-and-sandbox"] }),
            json!({ "backend": "codex", "args": ["--yolo"] }),
            json!({ "backend": "codex", "args": ["--sandbox", "danger-full-access"] }),
            json!({ "backend": "codex", "args": ["--sandbox=danger-full-access"] }),
            json!({ "backend": "copilot", "args": ["--allow-all-tools"] }),
            json!({ "backend": "copilot", "args": ["--allow-all-paths"] }),
        ] {
            let err = CliSpec::from_extra(&extra(bad.clone())).unwrap_err();
            assert!(matches!(err, CliError::Config(_)), "{bad}: {err:?}");
        }
    }
}
