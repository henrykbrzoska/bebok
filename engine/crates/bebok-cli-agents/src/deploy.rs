//! Deploy check for a CLI backend: can the *next* turn mount Bebok's tools?
//!
//! Nothing is installed globally. Claude Code gets Bebok's tools per turn from
//! a generated `mcp.json` (`--mcp-config`) inside a managed profile
//! (`--settings`); Grok gets them per turn from a scratch plugin
//! (`--plugin-dir`). So "deploy" means verifying the two preconditions and
//! that the command both backends embed works:
//!
//! 1. the binary advertises what the turn will pass (flags, or a version that
//!    accepts the flag: [`CliBackend::bebok_tools_readiness`]);
//! 2. `bebok-server mcp --project <dir>` answers the MCP handshake and lists
//!    tools ([`mcp_check`]).
//!
//! The check is read-only with respect to the user's configuration: it never
//! writes `~/.claude*`, `~/.grok` or any other CLI config. A repair would have
//! to be a per-project write, and neither backend needs one (the profile is
//! rewritten on every turn anyway), so [`DeployReport::repaired`] is always
//! `false` today.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};

use crate::backend::{CliBackend, CliProbe, ToolReadiness};
use crate::backends::claude::bebok_mcp_server;

/// Upper bound for the whole MCP handshake (spawn, initialize, tools/list).
/// Generous: the first `tools/list` may build the project instance.
pub const MCP_CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// Stderr kept from a failed handshake, for the diagnostic.
const STDERR_CAP: usize = 2_000;

/// `CREATE_NO_WINDOW`: the desktop shell must not flash a console window.
#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

/// One named precondition and its verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployCheck {
    /// Stable id: `binary`, `bebok-tools` or `mcp-server`.
    pub name: &'static str,
    pub ok: bool,
    /// Human-readable reason or evidence.
    pub detail: String,
}

impl DeployCheck {
    fn pass(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            ok: true,
            detail: detail.into(),
        }
    }

    fn fail(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            ok: false,
            detail: detail.into(),
        }
    }
}

/// Result of one deploy check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployReport {
    pub checks: Vec<DeployCheck>,
    /// Whether the check changed anything to make the backend ready. Always
    /// `false` today: neither backend has a persistent state to repair.
    pub repaired: bool,
}

impl DeployReport {
    /// True when every check passed.
    pub fn ok(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }

    /// One-line summary for logs and API consumers.
    pub fn message(&self) -> String {
        if self.ok() {
            return "Bebok tools can be mounted on the next turn".to_string();
        }
        self.checks
            .iter()
            .find(|c| !c.ok)
            .map(|c| format!("{} check failed: {}", c.name, c.detail))
            .unwrap_or_default()
    }
}

/// The checks that need no process beyond the binary's `--version`/`--help`.
///
/// Pure so every branch is testable with synthetic feature output. A missing
/// binary yields one failing `binary` check and nothing else.
pub fn static_checks(
    backend: &dyn CliBackend,
    binary: Option<&Path>,
    probe: &CliProbe,
) -> Vec<DeployCheck> {
    let Some(binary) = binary else {
        return vec![DeployCheck::fail(
            "binary",
            format!(
                "{} binary not found (looked for {} on PATH); set {} to point at it",
                backend.label(),
                backend.binary_names().join(", "),
                backend.env_override(),
            ),
        )];
    };
    let mut out = vec![DeployCheck::pass("binary", binary.display().to_string())];
    out.push(match backend.bebok_tools_readiness(probe) {
        ToolReadiness::NotSupported => DeployCheck::pass(
            "bebok-tools",
            format!(
                "{} does not mount Bebok tools; nothing to deploy",
                backend.label()
            ),
        ),
        ToolReadiness::Ready(detail) => DeployCheck::pass("bebok-tools", detail),
        ToolReadiness::Missing(reason) => DeployCheck::fail("bebok-tools", reason),
    });
    out
}

/// Full deploy check: [`static_checks`], then the `bebok-server mcp` handshake
/// when the backend mounts Bebok's tools and the preconditions passed.
pub async fn deploy_report(
    backend: &dyn CliBackend,
    binary: Option<&Path>,
    probe: &CliProbe,
    project: &Path,
) -> DeployReport {
    let mut checks = static_checks(backend, binary, probe);
    let mounts = matches!(
        backend.bebok_tools_readiness(probe),
        ToolReadiness::Ready(_)
    );
    if mounts && checks.iter().all(|c| c.ok) {
        checks.push(mcp_check(project).await);
    }
    DeployReport {
        checks,
        repaired: false,
    }
}

/// Run the exact command the backends embed (`bebok_mcp_server`, write posture)
/// and check that it answers `initialize` and lists tools.
pub async fn mcp_check(project: &Path) -> DeployCheck {
    let server = bebok_mcp_server(project, true);
    let program = server["command"].as_str().unwrap_or_default().to_string();
    let args: Vec<String> = server["args"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    match handshake(Path::new(&program), &args, MCP_CHECK_TIMEOUT).await {
        Ok(tools) => DeployCheck::pass(
            "mcp-server",
            format!("`{program} mcp` answered initialize and listed {tools} tools"),
        ),
        Err(reason) => DeployCheck::fail("mcp-server", reason),
    }
}

/// Spawn an MCP stdio server, run `initialize` then `tools/list`, and return
/// the number of tools. The child is killed on every exit path.
pub async fn handshake(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<usize, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start {}: {e}", program.display()))?;
    let mut stdin = child.stdin.take().ok_or("no stdin pipe")?;
    let stdout = child.stdout.take().ok_or("no stdout pipe")?;
    let stderr = child.stderr.take().ok_or("no stderr pipe")?;
    // Drained concurrently so a chatty server cannot block on a full pipe; only
    // the first STDERR_CAP bytes are kept for the diagnostic.
    let stderr_task = tokio::spawn(drain_capped(stderr));

    let exchange = async {
        let mut lines: Lines<BufReader<ChildStdout>> = BufReader::new(stdout).lines();
        send(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "bebok-deploy-check", "version": "1" }
                }
            }),
        )
        .await?;
        read_response(&mut lines, 1).await?;
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await?;
        send(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await?;
        let listed = read_response(&mut lines, 2).await?;
        listed["result"]["tools"]
            .as_array()
            .map(Vec::len)
            .ok_or_else(|| "tools/list answered without a tools array".to_string())
    };

    let outcome = tokio::time::timeout(timeout, exchange).await;
    let _ = child.start_kill();
    let stderr_text = match tokio::time::timeout(Duration::from_secs(1), stderr_task).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    let tail = if stderr_text.trim().is_empty() {
        String::new()
    } else {
        format!(" (stderr: {})", stderr_text.trim())
    };

    match outcome {
        Err(_) => Err(format!(
            "`{} mcp` did not answer within {timeout:?}{tail}",
            program.display()
        )),
        Ok(Err(reason)) => Err(format!("{reason}{tail}")),
        Ok(Ok(count)) => Ok(count),
    }
}

async fn send(stdin: &mut tokio::process::ChildStdin, msg: &Value) -> Result<(), String> {
    let mut line = msg.to_string();
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("failed to write to the MCP server: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("failed to write to the MCP server: {e}"))
}

/// Read stdout lines until the response with `id` arrives. Notifications and
/// non-JSON noise are skipped; an `error` member becomes the failure reason.
async fn read_response(
    lines: &mut Lines<BufReader<ChildStdout>>,
    id: u64,
) -> Result<Value, String> {
    loop {
        let line = lines
            .next_line()
            .await
            .map_err(|e| format!("failed to read from the MCP server: {e}"))?
            .ok_or_else(|| "the MCP server exited before answering".to_string())?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id") != Some(&json!(id)) {
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(format!(
                "the MCP server answered request {id} with an error: {error}"
            ));
        }
        return Ok(message);
    }
}

/// Read to EOF, keeping only the first [`STDERR_CAP`] bytes.
async fn drain_capped(mut reader: tokio::process::ChildStderr) -> String {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = STDERR_CAP.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::backend_for;
    use crate::probe::CliFeatures;

    /// A probe from synthetic `--version` / `--help` output.
    fn probe(version: Option<&str>, help: &str) -> CliProbe {
        CliProbe::from_features(CliFeatures::from_outputs(version, help))
    }

    const CLAUDE_HELP_FULL: &str = "\
  --mcp-config <configs...>   Load MCP servers
  --settings <file-or-json>   Path to a settings file
  --strict-mcp-config         Only use MCP servers from --mcp-config
";

    fn claude() -> std::sync::Arc<dyn CliBackend> {
        backend_for("claude").expect("claude is registered")
    }

    fn grok() -> std::sync::Arc<dyn CliBackend> {
        backend_for("grok").expect("grok is registered")
    }

    fn check<'a>(checks: &'a [DeployCheck], name: &str) -> &'a DeployCheck {
        checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no {name} check in {checks:?}"))
    }

    #[test]
    fn missing_binary_is_a_single_failing_check_with_the_env_hint() {
        let checks = static_checks(claude().as_ref(), None, &CliProbe::default());
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].name, "binary");
        assert!(!checks[0].ok);
        assert!(
            checks[0].detail.contains("BEBOK_CLAUDE_BIN"),
            "{}",
            checks[0].detail
        );
    }

    #[test]
    fn claude_with_both_flags_is_ready() {
        let p = probe(Some("2.1.325 (Claude Code)"), CLAUDE_HELP_FULL);
        let checks = static_checks(claude().as_ref(), Some(Path::new("/bin/claude")), &p);
        assert!(check(&checks, "binary").ok);
        let tools = check(&checks, "bebok-tools");
        assert!(tools.ok, "{tools:?}");
        assert!(
            tools.detail.contains("--strict-mcp-config listed"),
            "{}",
            tools.detail
        );
    }

    #[test]
    fn claude_without_settings_or_mcp_config_names_the_missing_flag() {
        let no_settings = probe(
            Some("2.1.325"),
            "  --mcp-config <configs...>  Load MCP servers\n",
        );
        let checks = static_checks(
            claude().as_ref(),
            Some(Path::new("/bin/claude")),
            &no_settings,
        );
        let tools = check(&checks, "bebok-tools");
        assert!(!tools.ok);
        assert!(tools.detail.contains("--settings"), "{}", tools.detail);

        let no_mcp = probe(Some("2.0.1"), "  --settings <f>  x\n");
        let checks = static_checks(claude().as_ref(), Some(Path::new("/bin/claude")), &no_mcp);
        let tools = check(&checks, "bebok-tools");
        assert!(!tools.ok);
        assert!(tools.detail.contains("--mcp-config"), "{}", tools.detail);
    }

    #[test]
    fn claude_with_silent_help_says_the_help_did_not_answer() {
        let silent = probe(None, "");
        let checks = static_checks(claude().as_ref(), Some(Path::new("/bin/claude")), &silent);
        let tools = check(&checks, "bebok-tools");
        assert!(!tools.ok);
        assert!(tools.detail.contains("did not answer"), "{}", tools.detail);
    }

    #[test]
    fn grok_version_gates_the_plugin_dir() {
        let bin = Path::new("/bin/grok");
        let old = probe(Some("grok 1.0.103 (abc) [stable]"), "");
        let checks = static_checks(grok().as_ref(), Some(bin), &old);
        let tools = check(&checks, "bebok-tools");
        assert!(!tools.ok);
        assert!(tools.detail.contains("1.0.104"), "{}", tools.detail);

        let exact = probe(Some("grok 1.0.104 (c886b8920efa) [stable]"), "");
        let checks = static_checks(grok().as_ref(), Some(bin), &exact);
        assert!(check(&checks, "bebok-tools").ok);

        let unknown = probe(None, "");
        let checks = static_checks(grok().as_ref(), Some(bin), &unknown);
        let tools = check(&checks, "bebok-tools");
        assert!(!tools.ok);
        assert!(
            tools.detail.contains("did not report a version"),
            "{}",
            tools.detail
        );
    }

    #[test]
    fn codex_never_mounts_bebok_tools_so_the_check_passes_without_a_handshake() {
        let codex = backend_for("codex").expect("codex is registered");
        let checks = static_checks(
            codex.as_ref(),
            Some(Path::new("/bin/codex")),
            &CliProbe::default(),
        );
        let tools = check(&checks, "bebok-tools");
        assert!(tools.ok);
        assert!(
            tools.detail.contains("nothing to deploy"),
            "{}",
            tools.detail
        );
    }

    #[test]
    fn report_is_ok_only_when_every_check_passed_and_names_the_first_failure() {
        let good = DeployReport {
            checks: vec![DeployCheck::pass("binary", "/bin/x")],
            repaired: false,
        };
        assert!(good.ok());

        let bad = DeployReport {
            checks: vec![
                DeployCheck::pass("binary", "/bin/x"),
                DeployCheck::fail("bebok-tools", "too old"),
                DeployCheck::fail("mcp-server", "later"),
            ],
            repaired: false,
        };
        assert!(!bad.ok());
        assert_eq!(bad.message(), "bebok-tools check failed: too old");
    }

    #[cfg(unix)]
    fn sh(script: &str) -> (std::path::PathBuf, Vec<String>) {
        (
            std::path::PathBuf::from("sh"),
            vec!["-c".to_string(), script.to_string()],
        )
    }

    /// A stub server that answers the two requests in order and then exits.
    #[cfg(unix)]
    #[tokio::test]
    async fn handshake_counts_the_tools_the_server_lists() {
        let (program, args) = sh(
            r#"read a; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}'; read b; read c; echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"read_file"},{"name":"grep"}]}}'"#,
        );
        let count = handshake(&program, &args, Duration::from_secs(10))
            .await
            .expect("handshake succeeds");
        assert_eq!(count, 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handshake_reports_an_exit_before_the_answer_with_stderr() {
        let (program, args) = sh("echo 'boom: no project' >&2; exit 3");
        let err = handshake(&program, &args, Duration::from_secs(10))
            .await
            .expect_err("no answer is a failure");
        // Either the write hits a closed pipe or the read sees EOF first; the
        // stderr line is the part that must always reach the diagnostic.
        assert!(err.contains("boom: no project"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handshake_times_out_and_kills_a_silent_server() {
        let (program, args) = sh("sleep 30");
        let started = std::time::Instant::now();
        let err = handshake(&program, &args, Duration::from_millis(300))
            .await
            .expect_err("silence is a timeout");
        assert!(err.contains("did not answer"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handshake_surfaces_a_jsonrpc_error_for_initialize() {
        let (program, args) = sh(
            r#"read a; echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32600,"message":"nope"}}'"#,
        );
        let err = handshake(&program, &args, Duration::from_secs(10))
            .await
            .expect_err("error response is a failure");
        assert!(err.contains("error"), "{err}");
        assert!(err.contains("nope"), "{err}");
    }

    #[tokio::test]
    async fn handshake_reports_a_missing_program_without_panicking() {
        let err = handshake(
            Path::new("/nonexistent/bebok-deploy-check"),
            &[],
            Duration::from_secs(1),
        )
        .await
        .expect_err("cannot spawn");
        assert!(err.contains("failed to start"), "{err}");
    }
}
