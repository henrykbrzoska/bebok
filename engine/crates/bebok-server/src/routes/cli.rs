use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use serde::Serialize;
use tokio::process::Command;

use bebok_cli_agents::{
    CliBackend, CliCapabilities, CliFeatures, CliProbe, CliSpec, DeployReport, ProfilePreview,
    all_backends, backend_for, deploy_report, discover_binary, preview_profile, probe_features,
};
use bebok_llm::ProviderKind;

use crate::error::ApiError;
use crate::routes::common::DirectoryQuery;
use crate::state::AppState;

const VERSION_TIMEOUT: Duration = Duration::from_secs(2);

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

const VERSION_CAP: usize = 120;

const OUTPUT_CAP: usize = 4000;

const CACHE_TTL: Duration = Duration::from_secs(60);

/// One backend as the settings card renders it. A local DTO rather than
/// `(backend, capabilities)` serialised directly because `CliCapabilities`
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliBackendDto {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub binary: Option<String>,
    pub version: Option<String>,
    pub capabilities: CliCapabilitiesDto,
    pub default_models: Vec<String>,
    pub env_override: String,
}

/// camelCase mirror of [`CliCapabilities`].
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliCapabilitiesDto {
    pub streaming: bool,
    pub resume: bool,
    pub system_prompt: bool,
    pub tool_events: bool,
    pub usage: bool,
    pub images: bool,
    pub mcp: bool,
}

impl From<CliCapabilities> for CliCapabilitiesDto {
    fn from(c: CliCapabilities) -> Self {
        Self {
            streaming: c.streaming,
            resume: c.resume,
            system_prompt: c.system_prompt,
            tool_events: c.tool_events,
            usage: c.usage,
            images: c.images,
            mcp: c.mcp,
        }
    }
}

/// `POST /cli/backends/{id}/probe` payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliProbeDto {
    pub id: String,
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub features: Option<CliFeaturesDto>,
    pub models: Vec<String>,
}

/// camelCase mirror of [`CliFeatures`] for the settings card.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliFeaturesDto {
    pub version: Option<String>,
    pub flags: Vec<String>,
}

fn features_dto(features: &CliFeatures) -> CliFeaturesDto {
    CliFeaturesDto {
        version: features.version.clone(),
        flags: features.sorted_flags(),
    }
}

/// `POST /cli/backends/{id}/deploy?directory=` payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliDeployDto {
    pub id: String,
    pub ok: bool,
    pub checks: Vec<CliDeployCheckDto>,
    pub repaired: bool,
    pub message: String,
}

/// One named precondition of [`CliDeployDto`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliDeployCheckDto {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

fn deploy_dto(id: &str, report: &DeployReport) -> CliDeployDto {
    CliDeployDto {
        id: id.to_string(),
        ok: report.ok(),
        checks: report
            .checks
            .iter()
            .map(|c| CliDeployCheckDto {
                name: c.name.to_string(),
                ok: c.ok,
                detail: c.detail.clone(),
            })
            .collect(),
        repaired: report.repaired,
        message: report.message(),
    }
}

struct ProbeOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

type CacheEntry = (Instant, Vec<CliBackendDto>);

static CACHE: LazyLock<Mutex<Option<CacheEntry>>> = LazyLock::new(|| Mutex::new(None));

/// `GET /cli/backends` -> `{ "backends": [CliBackendDto, ...] }`.
pub async fn list_cli_backends() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "backends": backend_rows().await }))
}

/// `POST /cli/backends/{id}/probe` -> `{id, ok, code, stdout, stderr}`.
pub async fn probe_cli_backend(
    UrlPath(id): UrlPath<String>,
) -> Result<Json<CliProbeDto>, ApiError> {
    let backend = backend_for(&id)
        .ok_or_else(|| ApiError::not_found(format!("unknown CLI backend '{id}'")))?;

    let Some(binary) = discover_binary(backend.as_ref()) else {
        invalidate_cache();
        return Ok(Json(missing_binary_probe(backend.as_ref())));
    };

    let outcome = match run_probe(backend.as_ref(), &binary, PROBE_TIMEOUT).await {
        Ok(out) => out,
        Err(reason) => ProbeOutput {
            code: None,
            stdout: String::new(),
            stderr: reason,
        },
    };

    let features = probe_features(&binary).await;
    let models = bebok_cli_agents::query_cli_models(backend.as_ref(), &binary).await;
    let dto = CliProbeDto {
        id: backend.id().to_string(),
        ok: outcome.code == Some(0),
        code: outcome.code,
        stdout: truncate(&outcome.stdout, OUTPUT_CAP),
        stderr: truncate(&outcome.stderr, OUTPUT_CAP),
        features: Some(features_dto(&features)),
        models,
    };
    invalidate_cache();
    Ok(Json(dto))
}

/// `POST /cli/backends/{id}/deploy?directory=` -> [`CliDeployDto`].
pub async fn deploy_cli_backend(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<CliDeployDto>, ApiError> {
    let backend = backend_for(&id)
        .ok_or_else(|| ApiError::not_found(format!("unknown CLI backend '{id}'")))?;
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| ApiError::from_core(&e))?;

    let binary = discover_binary(backend.as_ref());
    let probe = match binary.as_deref() {
        Some(path) => CliProbe::from_features(probe_features(path).await),
        None => CliProbe::default(),
    };
    let report = deploy_report(backend.as_ref(), binary.as_deref(), &probe, &instance.root).await;
    Ok(Json(deploy_dto(backend.id(), &report)))
}

/// `GET /cli/profile/{provider}?directory=` -> the managed profile the provider
/// would write for this project: files, extra argv and env.
pub async fn get_cli_profile(
    State(state): State<AppState>,
    UrlPath(provider): UrlPath<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<ProfilePreview>, ApiError> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| ApiError::from_core(&e))?;
    let cfg = instance.config_snapshot();
    let spec = cfg
        .provider_spec(&provider)
        .ok_or_else(|| ApiError::not_found(format!("unknown provider '{provider}'")))?;
    if spec.kind != ProviderKind::Cli {
        return Err(ApiError::bad_request(format!(
            "provider '{provider}' is not a CLI provider"
        )));
    }
    let cli_spec =
        CliSpec::from_extra(&spec.extra).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let backend = backend_for(&cli_spec.backend).ok_or_else(|| {
        ApiError::bad_request(format!("unknown CLI backend '{}'", cli_spec.backend))
    })?;

    let probe = match discover_binary(backend.as_ref()) {
        Some(binary) => CliProbe::from_features(probe_features(&binary).await),
        None => CliProbe::default(),
    };
    preview_profile(backend.as_ref(), &cli_spec, &instance.root, &probe)
        .map(Json)
        .map_err(|e| ApiError::bad_request(e.to_string()))
}

fn missing_binary_probe(backend: &dyn CliBackend) -> CliProbeDto {
    CliProbeDto {
        id: backend.id().to_string(),
        ok: false,
        code: None,
        stdout: String::new(),
        stderr: format!(
            "{} binary not found (looked for {} on PATH); set {} to point at it",
            backend.label(),
            backend.binary_names().join(", "),
            backend.env_override(),
        ),
        features: None,
        models: Vec::new(),
    }
}

async fn backend_rows() -> Vec<CliBackendDto> {
    if let Some(rows) = cache_snapshot() {
        return rows;
    }
    let mut rows = Vec::new();
    for backend in all_backends() {
        let binary = discover_binary(backend.as_ref());
        let version = match &binary {
            Some(path) => probe_version(backend.as_ref(), path).await,
            None => None,
        };
        rows.push(describe(backend.as_ref(), binary, version));
    }
    store_cache(&rows);
    rows
}

fn describe(
    backend: &dyn CliBackend,
    binary: Option<PathBuf>,
    version: Option<String>,
) -> CliBackendDto {
    CliBackendDto {
        id: backend.id().to_string(),
        label: backend.label().to_string(),
        available: binary.is_some(),
        binary: binary.map(|p| p.display().to_string()),
        version,
        capabilities: backend.capabilities().into(),
        default_models: backend.default_models(),
        env_override: backend.env_override().to_string(),
    }
}

async fn probe_version(backend: &dyn CliBackend, binary: &Path) -> Option<String> {
    let out = run_probe(backend, binary, VERSION_TIMEOUT).await.ok()?;
    if out.code != Some(0) {
        return None;
    }
    first_version_line(&out.stdout)
}

fn first_version_line(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| truncate(line, VERSION_CAP))
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

async fn run_probe(
    backend: &dyn CliBackend,
    binary: &Path,
    timeout: Duration,
) -> Result<ProbeOutput, String> {
    let mut cmd = Command::new(binary);
    cmd.args(backend.probe_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(NO_WINDOW);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to start {}: {e}", binary.display()))?;

    let out = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Err(_) => return Err(format!("probe timed out after {timeout:?}")),
        Ok(Err(e)) => return Err(format!("failed to run {}: {e}", binary.display())),
        Ok(Ok(out)) => out,
    };

    Ok(ProbeOutput {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

fn truncate(text: &str, cap: usize) -> String {
    let mut out: String = text.chars().take(cap).collect();
    if text.chars().count() > cap {
        out.push('…');
    }
    out
}

fn cache_snapshot() -> Option<Vec<CliBackendDto>> {
    let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some((taken, rows)) if taken.elapsed() < CACHE_TTL => Some(rows.clone()),
        _ => None,
    }
}

fn store_cache(rows: &[CliBackendDto]) {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some((Instant::now(), rows.to_vec()));
}

fn invalidate_cache() {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bebok_cli_agents::spec::CliSpec;
    use bebok_cli_agents::{CliError, CliEvent, CliRequest, CliStreamState};

    struct StubBackend;

    impl CliBackend for StubBackend {
        fn id(&self) -> &'static str {
            "stub"
        }
        fn label(&self) -> &'static str {
            "Stub CLI"
        }
        fn capabilities(&self) -> CliCapabilities {
            CliCapabilities {
                streaming: true,
                resume: false,
                system_prompt: true,
                tool_events: true,
                usage: false,
                images: true,
                mcp: false,
                permission_hooks: false,
            }
        }
        fn default_models(&self) -> Vec<String> {
            vec!["one".into(), "two".into()]
        }
        fn binary_names(&self) -> &'static [&'static str] {
            &["stub"]
        }
        fn env_override(&self) -> &'static str {
            "BEBOK_STUB_BIN"
        }
        fn build_command(
            &self,
            _spec: &CliSpec,
            _req: &CliRequest,
            _probe: &bebok_cli_agents::backend::CliProbe,
            _scratch: &mut bebok_cli_agents::backend::TurnScratch,
        ) -> Result<(String, Vec<String>), CliError> {
            Ok(("stub".to_string(), Vec::new()))
        }
        fn parse_line(
            &self,
            _line: &str,
            _st: &mut CliStreamState,
        ) -> Result<Option<CliEvent>, CliError> {
            Ok(None)
        }
    }

    #[test]
    fn describe_maps_backend_fields_and_derives_availability() {
        let row = describe(
            &StubBackend,
            Some(PathBuf::from("/opt/bin/stub")),
            Some("1.2.3".into()),
        );
        assert_eq!(row.id, "stub");
        assert_eq!(row.label, "Stub CLI");
        assert_eq!(row.env_override, "BEBOK_STUB_BIN");
        assert_eq!(row.default_models, vec!["one".to_string(), "two".into()]);
        assert_eq!(row.binary.as_deref(), Some("/opt/bin/stub"));
        assert_eq!(row.version.as_deref(), Some("1.2.3"));
        assert!(row.available);
        assert!(row.capabilities.streaming);
        assert!(!row.capabilities.resume);
        assert!(row.capabilities.images);

        let missing = describe(&StubBackend, None, None);
        assert!(!missing.available);
        assert!(missing.binary.is_none());
        assert!(missing.version.is_none());
    }

    #[test]
    fn dto_serialises_camel_case() {
        let row = describe(&StubBackend, Some(PathBuf::from("/opt/bin/stub")), None);
        let json = serde_json::to_value(&row).expect("serialisable");

        assert!(json.get("defaultModels").is_some(), "{json}");
        assert!(json.get("envOverride").is_some(), "{json}");
        assert!(json.get("default_models").is_none(), "{json}");
        assert!(json.get("env_override").is_none(), "{json}");

        let caps = json["capabilities"]
            .as_object()
            .expect("capabilities object");
        for key in [
            "streaming",
            "resume",
            "systemPrompt",
            "toolEvents",
            "usage",
            "images",
            "mcp",
        ] {
            assert!(caps.contains_key(key), "{key} missing from {json}");
        }
        assert!(!caps.contains_key("system_prompt"), "{json}");
        assert!(!caps.contains_key("tool_events"), "{json}");
        assert_eq!(json["binary"], "/opt/bin/stub");
    }

    #[test]
    fn probe_payload_serialises_camel_case_and_reports_ok_from_the_code() {
        let dto = CliProbeDto {
            id: "stub".into(),
            ok: true,
            code: Some(0),
            stdout: "Stub CLI 1.0\n".into(),
            stderr: String::new(),
            features: Some(CliFeaturesDto {
                version: Some("1.0".into()),
                flags: vec!["--settings".into()],
            }),
            models: vec!["stub-model".into()],
        };
        let json = serde_json::to_value(&dto).expect("serialisable");
        for key in ["id", "ok", "code", "stdout", "stderr", "features", "models"] {
            assert!(json.get(key).is_some(), "{key} missing from {json}");
        }
        assert_eq!(json["ok"], true);
        assert_eq!(dto.ok, dto.code == Some(0));

        let killed = CliProbeDto {
            ok: false,
            code: None,
            ..dto
        };
        assert!(!killed.ok);
        assert_eq!(
            serde_json::to_value(&killed).unwrap()["code"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn deploy_payload_serialises_camel_case_and_mirrors_the_report() {
        let report = DeployReport {
            checks: vec![bebok_cli_agents::DeployCheck {
                name: "bebok-tools",
                ok: false,
                detail: "too old".into(),
            }],
            repaired: false,
        };
        let json = serde_json::to_value(deploy_dto("grok", &report)).expect("serialisable");
        assert_eq!(json["id"], "grok");
        assert_eq!(json["ok"], false);
        assert_eq!(json["repaired"], false);
        assert_eq!(json["message"], "bebok-tools check failed: too old");
        assert_eq!(json["checks"][0]["name"], "bebok-tools");
        assert_eq!(json["checks"][0]["ok"], false);
        assert_eq!(json["checks"][0]["detail"], "too old");
    }

    #[test]
    fn missing_binary_probe_is_a_200_shaped_body_with_the_env_hint() {
        let dto = missing_binary_probe(&StubBackend);
        assert_eq!(dto.id, "stub");
        assert!(!dto.ok);
        assert!(dto.code.is_none());
        assert!(dto.stdout.is_empty());
        assert!(dto.stderr.contains("BEBOK_STUB_BIN"), "{}", dto.stderr);
        assert!(dto.stderr.contains("stub"), "{}", dto.stderr);
    }

    #[test]
    fn truncate_is_character_safe_and_marks_the_cut() {
        assert_eq!(truncate("short", 120), "short");
        assert_eq!(truncate("", 10), "");
        assert_eq!(truncate("abcd", 4), "abcd");
        assert_eq!(truncate("abcdef", 4), "abcd…");
        let long = "ęgłąźć".repeat(10);
        let cut = truncate(&long, 4);
        assert_eq!(cut, "ęgłą…");
        assert_eq!(cut.chars().count(), 5);
    }

    #[test]
    fn first_version_line_skips_blanks_and_trims() {
        assert_eq!(
            first_version_line("\n   \n  2.1.318 (Claude Code)  \nsecond\n").as_deref(),
            Some("2.1.318 (Claude Code)")
        );
        assert_eq!(first_version_line(""), None);
        assert_eq!(first_version_line("\n\n"), None);

        let chatty = format!("  {}  ", "x".repeat(VERSION_CAP + 50));
        let line = first_version_line(&chatty).expect("some line");
        assert_eq!(
            line.chars().count(),
            VERSION_CAP + 1,
            "capped plus ellipsis"
        );
        assert!(line.ends_with('…'));
    }
}
