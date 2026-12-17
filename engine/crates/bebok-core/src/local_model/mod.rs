//! On-machine models served by a managed `llama-server` (llama.cpp).
//!
//! Layout under the engine data dir (`.../bebok`):
//! - `models/<id>/` - GGUF weights (+ vision projector),
//! - `llama/<tag>/` - the unpacked llama.cpp release (`llama-server`),
//! - `llama/logs/<id>.log` - the server's own stdout/stderr.
//!
//! A running model is addressed as `local/<id>`; `provider.rs` synthesises
//! the `local` OpenAI-compatible provider spec with the live port.

pub mod download;
pub mod manager;
pub mod manifest;
pub mod vision;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::error::{CoreError, Result};
use crate::event::{Event, EventBus};

pub use download::{DownloadRequest, download_resumable};
pub use manager::{LaunchSpec, LocalModelManager, ModelState, ModelStatus};
pub use manifest::{LLAMA_TAG, LOCAL_PROVIDER, ModelManifest, find, manifests};

/// Minimum gap between two `model.download.progress` events.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

/// One row of `GET /local-models`.
#[derive(Debug, Clone, Serialize)]
pub struct LocalModelInfo {
    pub id: String,
    pub name: String,
    pub model: String,
    pub size: u64,
    pub downloaded: u64,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Whether every file of `m` is fully present (size check only).
pub fn is_downloaded(data_dir: &Path, m: &ModelManifest) -> bool {
    let dir = manifest::model_dir(data_dir, m.id);
    m.files().iter().all(|f| {
        std::fs::metadata(dir.join(f.file_name()))
            .map(|md| md.len() == f.size)
            .unwrap_or(false)
    })
}

/// Bytes on disk for `m` (final files plus part files).
pub fn downloaded_bytes(data_dir: &Path, m: &ModelManifest) -> u64 {
    let dir = manifest::model_dir(data_dir, m.id);
    m.files()
        .iter()
        .map(|f| download::bytes_on_disk(&dir.join(f.file_name())))
        .sum()
}

/// Status row for one model.
pub fn info(data_dir: &Path, m: &ModelManifest) -> LocalModelInfo {
    let tracked = LocalModelManager::global().status(m.id);
    let on_disk = if is_downloaded(data_dir, m) {
        ModelState::Downloaded
    } else {
        ModelState::NotDownloaded
    };
    let (state, port, error) = match tracked {
        Some(s) if s.state == ModelState::Stopped => (on_disk, None, None),
        Some(s) if s.state == ModelState::Error => (ModelState::Error, None, s.error),
        Some(s) if s.state == ModelState::Downloaded => (on_disk, None, None),
        Some(s) => (s.state, s.port, s.error),
        None => (on_disk, None, None),
    };
    LocalModelInfo {
        id: m.id.to_string(),
        name: m.name.to_string(),
        model: m.qualified_id(),
        size: m.total_size(),
        downloaded: downloaded_bytes(data_dir, m),
        state: state.as_str().to_string(),
        port,
        error,
    }
}

/// Status rows for every known model.
pub fn list(data_dir: &Path) -> Vec<LocalModelInfo> {
    manifests().iter().map(|m| info(data_dir, m)).collect()
}

fn unknown(id: &str) -> CoreError {
    CoreError::BadRequest(format!("unknown local model '{id}'"))
}

/// Find `llama-server[.exe]` under `dir` (archives may nest a folder).
pub fn find_llama_server(dir: &Path) -> Option<PathBuf> {
    fn walk(dir: &Path, depth: u32) -> Option<PathBuf> {
        let exe = manifest::llama_server_exe();
        let direct = dir.join(exe);
        if direct.is_file() {
            return Some(direct);
        }
        if depth == 0 {
            return None;
        }
        let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();
        subdirs.into_iter().find_map(|d| walk(&d, depth - 1))
    }
    walk(dir, 3)
}

/// Resolve the llama-server binary: the configured override, else the
/// engine-managed download. `None` when neither exists.
pub fn resolve_llama_server(data_dir: &Path, override_path: &str) -> Option<PathBuf> {
    let o = override_path.trim();
    if !o.is_empty() {
        let p = PathBuf::from(o);
        return p.is_file().then_some(p);
    }
    find_llama_server(&manifest::llama_dir(data_dir))
}

/// Download and unpack the default llama.cpp release for this platform
/// unless a `llama-server` is already there. Returns the binary path.
pub async fn ensure_llama_server(data_dir: &Path, override_path: &str) -> Result<PathBuf> {
    if let Some(p) = resolve_llama_server(data_dir, override_path) {
        return Ok(p);
    }
    if !override_path.trim().is_empty() {
        return Err(CoreError::BadRequest(format!(
            "local_models.llama_server_path does not exist: {override_path}"
        )));
    }
    let asset = manifest::default_llama_asset()
        .ok_or_else(|| CoreError::BadRequest("no llama.cpp build for this platform".to_string()))?;
    let dir = manifest::llama_dir(data_dir);
    let archive = dir.join(asset);
    let req = DownloadRequest::new(manifest::llama_asset_url(asset), archive.clone());
    tracing::info!(asset, "downloading llama.cpp release");
    download_resumable(&req, |_, _| {}).await?;
    let kind = crate::plugin_download::kind_from_url(asset)
        .ok_or_else(|| CoreError::Other(format!("unknown archive type: {asset}")))?;
    let (a, d) = (archive.clone(), dir.clone());
    tokio::task::spawn_blocking(move || crate::plugin_download::unpack(&a, &d, kind))
        .await
        .map_err(|e| CoreError::Other(format!("unpack task failed: {e}")))??;
    let _ = std::fs::remove_file(&archive);
    let exe = find_llama_server(&dir)
        .ok_or_else(|| CoreError::Other(format!("llama-server not found in {asset}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
    }
    Ok(exe)
}

/// Download every file of model `id` (resumable, verified) and the
/// llama-server runtime. Publishes `model.download.progress` (throttled)
/// and `model.state`.
pub async fn download_model(
    data_dir: &Path,
    id: &str,
    llama_override: &str,
    bus: &EventBus,
) -> Result<()> {
    let m = find(id).ok_or_else(|| unknown(id))?;
    let manager = LocalModelManager::global();
    manager.set_state(Some(bus), m.id, ModelState::Downloading, None, None);
    let result = download_files(data_dir, m, llama_override, bus).await;
    match &result {
        Ok(()) => manager.set_state(Some(bus), m.id, ModelState::Downloaded, None, None),
        Err(e) => manager.set_state(
            Some(bus),
            m.id,
            ModelState::Error,
            None,
            Some(e.to_string()),
        ),
    }
    result
}

async fn download_files(
    data_dir: &Path,
    m: &ModelManifest,
    llama_override: &str,
    bus: &EventBus,
) -> Result<()> {
    let dir = manifest::model_dir(data_dir, m.id);
    let total = m.total_size();
    let mut done_before = 0u64;
    for f in m.files() {
        let mut req = DownloadRequest::new(f.url, dir.join(f.file_name()));
        req.expected_size = Some(f.size);
        req.sha256 = Some(f.sha256.to_string());
        let mut last = Instant::now() - PROGRESS_EVERY;
        let base = done_before;
        download_resumable(&req, |n, _| {
            if last.elapsed() >= PROGRESS_EVERY || n == f.size {
                last = Instant::now();
                bus.publish(Event::model_download_progress("", m.id, base + n, total));
            }
        })
        .await?;
        done_before += f.size;
    }
    bus.publish(Event::model_download_progress("", m.id, total, total));
    ensure_llama_server(data_dir, llama_override).await?;
    Ok(())
}

/// Start (lazily) the server for model `id`; returns the port once healthy.
pub async fn start_model(
    data_dir: &Path,
    id: &str,
    llama_override: &str,
    bus: EventBus,
) -> Result<u16> {
    let m = find(id).ok_or_else(|| unknown(id))?;
    let manager = LocalModelManager::global();
    if let Some(port) = manager.running_port(m.id) {
        return Ok(port);
    }
    if !is_downloaded(data_dir, m) {
        return Err(CoreError::BadRequest(format!(
            "model '{}' is not downloaded",
            m.id
        )));
    }
    let exe = ensure_llama_server(data_dir, llama_override).await?;
    let log = data_dir
        .join("llama")
        .join("logs")
        .join(format!("{}.log", m.id));
    let spec = LaunchSpec::from_manifest(m, exe, &manifest::model_dir(data_dir, m.id), log);
    manager.ensure_running(spec, bus).await
}

/// Stop the server for model `id`; `false` when none was running.
pub async fn stop_model(id: &str) -> Result<bool> {
    let m = find(id).ok_or_else(|| unknown(id))?;
    Ok(LocalModelManager::global().stop(m.id).await)
}

/// Delete the downloaded files of model `id` (stops its server first).
pub async fn delete_model(data_dir: &Path, id: &str, bus: &EventBus) -> Result<()> {
    let m = find(id).ok_or_else(|| unknown(id))?;
    let manager = LocalModelManager::global();
    if manager.status(m.id).map(|s| s.state) == Some(ModelState::Downloading) {
        return Err(CoreError::BadRequest(format!(
            "model '{}' is downloading",
            m.id
        )));
    }
    manager.stop(m.id).await;
    let dir = manifest::model_dir(data_dir, m.id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(CoreError::Io)?;
    }
    manager.set_state(Some(bus), m.id, ModelState::NotDownloaded, None, None);
    Ok(())
}

/// Port of a running local server for `model` (`local/<id>` or `local`).
pub fn running_port_for_model(model: &str) -> Option<u16> {
    let rest = model.strip_prefix("local/").unwrap_or("");
    let manager = LocalModelManager::global();
    if rest.is_empty() {
        return manager.any_running_port();
    }
    manager.running_port(rest).or_else(|| {
        find(rest)
            .is_none()
            .then(|| manager.any_running_port())
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("bebok-lm-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn list_reports_not_downloaded() {
        let d = tmp();
        let rows = list(&d);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "minicpm-v-4.7-1b");
        assert_eq!(rows[0].model, "local/minicpm-v-4.7-1b");
        assert_eq!(rows[0].downloaded, 0);
        assert_eq!(rows[0].state, "not_downloaded");
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert!(json.get("port").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn find_llama_server_nested() {
        let d = tmp();
        assert!(find_llama_server(&d).is_none());
        let nested = d.join("build").join("bin");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join(manifest::llama_server_exe()), b"x").unwrap();
        assert_eq!(
            find_llama_server(&d),
            Some(nested.join(manifest::llama_server_exe()))
        );
        assert!(resolve_llama_server(&d, "").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn event_payload_shapes() {
        let e = Event::model_download_progress("", "m", 5, 10);
        assert_eq!(e.kind, "model.download.progress");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["properties"]["downloaded"], 5);
        assert_eq!(v["properties"]["total"], 10);
        assert_eq!(v["properties"]["id"], "m");

        let v = serde_json::to_value(Event::model_state("", "m", "running", Some(7))).unwrap();
        assert_eq!(v["type"], "model.state");
        assert_eq!(v["properties"]["port"], 7);
        let v = serde_json::to_value(Event::model_state("", "m", "stopped", None)).unwrap();
        assert!(v["properties"].get("port").is_none());

        let v = serde_json::to_value(Event::computer_frame(
            "d",
            "s",
            serde_json::json!({"png": "x"}),
        ))
        .unwrap();
        assert_eq!(v["type"], "computer.frame");
        assert_eq!(v["sessionID"], "s");
        assert_eq!(v["properties"]["png"], "x");
    }
}
