use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use serde::Deserialize;

use crate::error::{ApiError, err_response};
use crate::routes::code_index;
use crate::routes::common::DirectoryQuery;
use crate::state::AppState;

const LEGACY_INDEX_PLUGIN: &str = "bebok-index";

fn builtin_plugin_error(name: &str) -> axum::response::Response {
    ApiError::bad_request(format!(
        "'{name}' is built into the engine and no longer installed as a plugin \
         (use /code-index/* and the code_index config section)"
    ))
    .into_response()
}

fn warn_legacy_route(action: &str) {
    tracing::warn!(
        "deprecated route /plugins/{LEGACY_INDEX_PLUGIN}/{action}: use /code-index/{action} instead"
    );
}

/// Lazily register a declared, enabled, installed dynamic plugin on the
/// global [`PluginHost`](bebok_core::PluginHost) if it is not already
/// registered. This is idempotent: a plugin that is already known is
/// skipped, and an undeclared / disabled / missing plugin is silently
/// left unregistered (the caller will still get a 404).
///
/// Per-project limitation: the global host is keyed by plugin name only,
/// not by `(root, name)` — the host API exposes just `names()`, so there
/// is no way to compare the registered plugin's `slot_dir`
/// ([`DynamicPlugin::slot_dir`](bebok_core::DynamicPlugin::slot_dir))
/// against `root` here. Two projects using the same plugin name therefore
/// share one registration (first one wins).
/// TODO: key registrations per `(root, name)` (or store the owning root
/// alongside the plugin) so per-project enable/disable can't leak across
/// projects; until then callers must not assume the registered slot
/// belongs to their project.
async fn ensure_plugin_registered(root: &std::path::Path, name: &str) {
    let host = bebok_core::PluginHost::global();

    // the host (cross-project safety).
    let decl_path = bebok_core::plugin_decl::decl_path(root, name);
    let decl = match bebok_core::plugin_decl::read_decl(&decl_path) {
        Ok(d) => d,
        Err(_) => return,
    };
    if !decl.enabled {
        return;
    }

    if host.names().await.iter().any(|n| n == name) {
        return;
    }

    let slot_dir = bebok_core::plugin_decl::install_dir(root, name);
    if !slot_dir.is_dir() {
        return;
    }

    match bebok_core::load_dynamic_plugin(&slot_dir) {
        Ok(dyn_plugin) => {
            tracing::info!(
                "lazy-registering plugin '{name}' from {}",
                slot_dir.display()
            );
            host.register(std::sync::Arc::new(dyn_plugin)).await;
        }
        Err(e) => {
            tracing::warn!(
                "failed to load plugin '{name}' from {}: {e}",
                slot_dir.display()
            );
        }
    }
}

/// `POST /plugins/{name}/toggle` body.
#[derive(Deserialize)]
pub struct PluginToggleBody {
    pub enabled: Option<bool>,
}

/// `GET /plugins?directory=` -> declared plugins from
/// `<project>/.bebok/plugins/*.json` (`{ name, repo, url, enabled,
pub async fn list_plugins(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let declared = state.store.list_declared_plugins(&instance.root);
    let host = bebok_core::PluginHost::global();
    Ok(Json(serde_json::json!({
        "declared": declared,
        "plugins": host.names().await,
        "hooks": bebok_core::hook_names(),
        "attached": true,
    })))
}

/// `GET /plugins/registry` -> the installable-plugin catalogue from the
/// central registry (fetched + cached; empty when offline without a cache):
pub async fn plugin_registry(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let data_dir = state.store.data_dir().to_path_buf();
    let cached = bebok_core::plugin_registry::cache_is_fresh(&data_dir);
    let registry = bebok_core::load_registry_or_fallback(&data_dir, bebok_core::REGISTRY_URL).await;
    Ok(Json(
        serde_json::json!({ "plugins": registry.plugins, "cached": cached }),
    ))
}

/// `POST /plugins/{name}/install?directory=` -> clone the plugin repo
/// (latest tag) into the slot dir `<root>/.bebok/plugins/<name>/`, validate
pub async fn install_plugin(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let plugin = state
        .store
        .install_plugin(&instance, &name)
        .await
        .map_err(|e| ApiError::from_core(&e).into_response())?;
    Ok(Json(serde_json::json!({ "plugin": plugin })))
}

/// `POST /plugins/{name}/update?directory=` -> remove the existing slot and
/// re-install from the registry entry. Idempotent. Fails with 409 when the
pub async fn update_plugin(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    if bebok_core::is_builtin_plugin(&name) {
        return Err(builtin_plugin_error(&name));
    }
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    let decl_path = bebok_core::plugin_decl::decl_path(&instance.root, &name);
    if !decl_path.is_file() {
        return Err(
            ApiError::not_found(format!("plugin '{name}' is not declared")).into_response(),
        );
    }

    let host = bebok_core::PluginHost::global();
    if host.names().await.iter().any(|n| n == &name) {
        if host
            .invoke(&name, "status", &serde_json::json!({}))
            .await
            .is_some()
        {
            return Err(ApiError::conflict(format!(
                "plugin '{name}' is running — stop it before updating"
            ))
            .into_response());
        }
    }

    let slot = bebok_core::plugin_decl::install_dir(&instance.root, &name);
    if slot.is_dir() {
        let (_, binary) = bebok_core::plugin_decl::slot_state(&instance.root, &name, true);
        if binary == "missing" {
            let body = serde_json::json!({
                "error": "binary_missing",
                "message": format!(
                    "plugin '{name}' binary is missing — run Update in Settings"
                ),
            });
            return Err(ApiError::service_unavailable(body.to_string()).into_response());
        }
    }

    host.unregister(&name).await;

    let plugin = state
        .store
        .update_plugin(&instance, &name)
        .await
        .map_err(|e| ApiError::from_core(&e).into_response())?;

    ensure_plugin_registered(&instance.root, &name).await;

    Ok(Json(serde_json::json!({ "plugin": plugin })))
}

/// `POST /plugins/{name}/toggle?directory=` -> flip the `enabled` switch of
/// a declared plugin (body `{ enabled: bool }`; missing = flip the current
pub async fn toggle_plugin(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<PluginToggleBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    if bebok_core::is_builtin_plugin(&name) {
        return Err(builtin_plugin_error(&name));
    }
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let enabled = match body.enabled {
        Some(v) => v,
        None => {
            let current = state
                .store
                .list_declared_plugins(&instance.root)
                .into_iter()
                .find(|p| p.name == name)
                .map(|p| p.enabled)
                .unwrap_or(false);
            !current
        }
    };
    let plugin = state
        .store
        .set_plugin_enabled(&instance, &name, enabled)
        .map_err(|e| ApiError::from_core(&e).into_response())?;

    // TODO on `ensure_plugin_registered`) — another project may still be
    // TODO: keep per-(root, name) registrations so toggle OFF only affects
    if !enabled {
        tracing::warn!(
            "unregistering plugin '{name}' globally on toggle OFF for {}",
            instance.root.display()
        );
        bebok_core::PluginHost::global().unregister(&name).await;
    } else {
        ensure_plugin_registered(&instance.root, &name).await;
    }

    Ok(Json(serde_json::json!({ "plugin": plugin })))
}

/// `GET /plugins/{name}/status?directory=` — query the status of a dynamic
/// plugin subprocess. The plugin receives `{"directory": <project dir>}` as
pub async fn plugin_status(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    if name == LEGACY_INDEX_PLUGIN {
        warn_legacy_route("status");
        return code_index::status(State(state), Query(q)).await;
    }
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    // Cross-project safety: a disabled declaration in THIS project blocks
    if bebok_core::plugin_decl::is_disabled(&instance.root, &name) {
        return Err(
            ApiError::not_found(format!("no plugin registered with name '{name}'")).into_response(),
        );
    }

    ensure_plugin_registered(&instance.root, &name).await;
    let host = bebok_core::PluginHost::global();
    let input = serde_json::json!({ "directory": instance.root.to_string_lossy() });
    match host.invoke(&name, "status", &input).await {
        Some(resp) => Ok(Json(resp)),
        None => Err(
            ApiError::not_found(format!("no plugin registered with name '{name}'")).into_response(),
        ),
    }
}

/// `POST /plugins/{name}/{action}?directory=` — invoke an action on a
/// dynamic plugin subprocess. The request body is forwarded as the action
pub async fn plugin_invoke(
    State(state): State<AppState>,
    Path((name, action)): Path<(String, String)>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    if matches!(action.as_str(), "install" | "update" | "toggle" | "status") {
        return Err(ApiError::bad_request(format!(
            "action '{action}' is reserved — use POST /plugins/{{name}}/{action} instead"
        ))
        .into_response());
    }
    if name == LEGACY_INDEX_PLUGIN {
        return match action.as_str() {
            "search" => {
                warn_legacy_route("search");
                let body: code_index::CodeIndexSearchBody =
                    serde_json::from_value(body).unwrap_or_default();
                code_index::search(State(state), Query(q), Some(Json(body))).await
            }
            "rebuild" => {
                warn_legacy_route("rebuild");
                code_index::rebuild(State(state), Query(q)).await
            }
            _ => Err(ApiError::not_found(format!(
                "action '{action}' is not available: '{name}' is built in, see /code-index/*"
            ))
            .into_response()),
        };
    }
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    // Cross-project safety: a disabled declaration in THIS project blocks
    if bebok_core::plugin_decl::is_disabled(&instance.root, &name) {
        return Err(ApiError::not_found(format!(
            "no plugin registered with name '{name}' (or action '{action}' not handled)"
        ))
        .into_response());
    }

    ensure_plugin_registered(&instance.root, &name).await;
    let host = bebok_core::PluginHost::global();
    let input = match body.as_object() {
        Some(obj) if !obj.contains_key("directory") => {
            let mut obj = obj.clone();
            obj.insert("directory".to_string(), serde_json::json!(q.directory));
            serde_json::Value::Object(obj)
        }
        _ => body,
    };
    match host.invoke(&name, &action, &input).await {
        Some(resp) => Ok(Json(resp)),
        None => Err(ApiError::not_found(format!(
            "no plugin registered with name '{name}' (or action '{action}' not handled)"
        ))
        .into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp_base(tag: &str) -> std::path::PathBuf {
        let base =
            std::env::temp_dir().join(format!("bebok-plugins-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn state_for(base: &std::path::Path) -> AppState {
        AppState {
            store: bebok_core::InstanceStore::with_data_dir(base.join("data")),
            #[cfg(not(target_os = "android"))]
            ptys: Arc::new(bebok_pty::PtyManager::new()),
            debug: Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
            llm_trace: Arc::new(bebok_core::LlmTrace::new(2)),
            remote_extensions: Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
            command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: Arc::new(bebok_core::BatchStore::new()),
        }
    }

    fn query(dir: &str) -> DirectoryQuery {
        DirectoryQuery {
            directory: dir.to_string(),
            scope: None,
            replace: None,
        }
    }

    #[cfg(windows)]
    fn write_stub(slot_dir: &std::path::Path, plugin: &str) -> String {
        let stub = slot_dir.join("stub.ps1");
        std::fs::write(
            &stub,
            format!(
                "while (($line = [Console]::In.ReadLine()) -ne $null) {{\r\n  if ($line -match '\"action\"\\s*:\\s*\"([^\"]+)\"') {{ $action = $Matches[1] }} else {{ $action = \"unknown\" }}\r\n  '{{\"ok\":true,\"action\":\"' + $action + '\",\"plugin\":\"{plugin}\"}}'\r\n}}\r\n",
            ),
        )
        .unwrap();
        let ps = if std::process::Command::new("where")
            .arg("pwsh")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            "pwsh"
        } else {
            "powershell"
        };
        format!(
            "{ps} -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" --plugin-server",
            stub.display()
        )
    }

    #[cfg(not(windows))]
    fn write_stub(slot_dir: &std::path::Path, plugin: &str) -> String {
        let stub = slot_dir.join("stub.sh");
        std::fs::write(
            &stub,
            format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  action=$(echo "$line" | awk -F'"action"' '{{split($2,a,"\""); print a[2]}}')
  [ -z "$action" ] && action="unknown"
  printf '{{"ok":true,"action":"%s","plugin":"{plugin}"}}\n' "$action"
done
"#,
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        format!("sh {} --plugin-server", stub.display())
    }

    const SAMPLE: &str = "sample-plugin";

    fn seed_registry(base: &std::path::Path, name: &str) {
        let file = bebok_core::PluginRegistryFile {
            plugins: vec![bebok_core::RegistryPlugin {
                name: name.to_string(),
                repo: format!("henrykbrzoska/{name}"),
                url: format!("https://github.com/henrykbrzoska/{name}"),
                description: String::new(),
                version: None,
                asset_url: None,
                asset_sha256: None,
            }],
        };
        bebok_core::plugin_registry::write_cached_registry(&base.join("data"), &file).unwrap();
    }

    async fn status_of(resp: axum::response::Response) -> (axum::http::StatusCode, String) {
        let (parts, body) = resp.into_parts();
        let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        (parts.status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn builtin_index_plugin_is_rejected_and_status_forwards() {
        let base = temp_base("builtin");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);
        seed_registry(&base, "bebok-index");

        let err = install_plugin(
            State(state.clone()),
            Path("bebok-index".to_string()),
            Query(query(&dir)),
        )
        .await
        .expect_err("built-in plugin install must fail");
        let (code, text) = status_of(err).await;
        assert_eq!(code, axum::http::StatusCode::BAD_REQUEST);
        assert!(text.contains("built into the engine"), "{text}");
        assert!(!project.join(".bebok").join("plugins").exists());

        let err = update_plugin(
            State(state.clone()),
            Path("bebok-index".to_string()),
            Query(query(&dir)),
        )
        .await
        .expect_err("built-in plugin update must fail");
        assert_eq!(status_of(err).await.0, axum::http::StatusCode::BAD_REQUEST);

        let err = toggle_plugin(
            State(state.clone()),
            Path("bebok-index".to_string()),
            Query(query(&dir)),
            Json(PluginToggleBody {
                enabled: Some(true),
            }),
        )
        .await
        .expect_err("built-in plugin toggle must fail");
        assert_eq!(status_of(err).await.0, axum::http::StatusCode::BAD_REQUEST);

        let s = plugin_status(
            State(state.clone()),
            Path("bebok-index".to_string()),
            Query(query(&dir)),
        )
        .await
        .unwrap();
        assert_eq!(s["ok"], true);
        assert_eq!(
            std::fs::canonicalize(s["directory"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn list_install_toggle_roundtrip() {
        let base = temp_base("roundtrip");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);

        let listed = list_plugins(State(state.clone()), Query(query(&dir)))
            .await
            .unwrap();
        assert_eq!(listed["declared"].as_array().unwrap().len(), 0);
        assert!(listed.get("plugins").is_some());
        assert!(listed.get("hooks").is_some());

        seed_registry(&base, SAMPLE);
        let slot_dir = project.join(".bebok").join("plugins").join(SAMPLE);
        std::fs::create_dir_all(&slot_dir).unwrap();
        std::fs::write(
            slot_dir.join("bebok-plugin.json"),
            format!(r#"{{"name":"{SAMPLE}","version":"0.0.0-test","min_engine_version":"0.0.0"}}"#),
        )
        .unwrap();
        let installed = match install_plugin(
            State(state.clone()),
            Path(SAMPLE.to_string()),
            Query(query(&dir)),
        )
        .await
        {
            Ok(v) => v,
            Err(resp) => {
                let (parts, body) = resp.into_parts();
                let bytes = axum::body::to_bytes(body, 64 * 1024)
                    .await
                    .unwrap_or_default();
                panic!(
                    "install_plugin failed: HTTP {}: {}",
                    parts.status,
                    String::from_utf8_lossy(&bytes)
                );
            }
        };
        assert_eq!(installed["plugin"]["name"], SAMPLE);
        assert_eq!(
            installed["plugin"]["repo"],
            format!("henrykbrzoska/{SAMPLE}")
        );
        assert_eq!(installed["plugin"]["enabled"], true);
        assert_eq!(installed["plugin"]["installed"], true);
        assert!(
            project
                .join(".bebok")
                .join("plugins")
                .join(format!("{SAMPLE}.json"))
                .is_file()
        );
        assert!(slot_dir.is_dir());

        let listed = list_plugins(State(state.clone()), Query(query(&dir)))
            .await
            .unwrap();
        let declared = listed["declared"].as_array().unwrap();
        assert_eq!(declared.len(), 1);
        assert_eq!(declared[0]["name"], SAMPLE);
        assert_eq!(declared[0]["installed"], true);

        let off = toggle_plugin(
            State(state.clone()),
            Path(SAMPLE.to_string()),
            Query(query(&dir)),
            Json(PluginToggleBody {
                enabled: Some(false),
            }),
        )
        .await
        .unwrap();
        assert_eq!(off["plugin"]["enabled"], false);
        let on = toggle_plugin(
            State(state.clone()),
            Path(SAMPLE.to_string()),
            Query(query(&dir)),
            Json(PluginToggleBody { enabled: None }),
        )
        .await
        .unwrap();
        assert_eq!(on["plugin"]["enabled"], true);

        let _ = toggle_plugin(
            State(state.clone()),
            Path(SAMPLE.to_string()),
            Query(query(&dir)),
            Json(PluginToggleBody {
                enabled: Some(false),
            }),
        )
        .await
        .unwrap();
        let again = install_plugin(
            State(state.clone()),
            Path(SAMPLE.to_string()),
            Query(query(&dir)),
        )
        .await
        .unwrap();
        assert_eq!(again["plugin"]["enabled"], false);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn install_rejects_unknown_plugins_and_toggle_rejects_undeclared() {
        let base = temp_base("reject");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);

        let err = install_plugin(
            State(state.clone()),
            Path("evil-plugin".to_string()),
            Query(query(&dir)),
        )
        .await
        .expect_err("unknown plugin must be rejected");
        let (mut parts, body) = err.into_parts();
        let text = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        assert_eq!(parts.status, axum::http::StatusCode::BAD_REQUEST);
        assert!(String::from_utf8_lossy(&text).contains("evil-plugin"));
        let _ = &mut parts;

        let err = toggle_plugin(
            State(state.clone()),
            Path("nope".to_string()),
            Query(query(&dir)),
            Json(PluginToggleBody {
                enabled: Some(true),
            }),
        )
        .await
        .expect_err("undeclared toggle must fail");
        let (parts, body) = err.into_parts();
        let text = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        assert_eq!(parts.status, axum::http::StatusCode::BAD_REQUEST);
        assert!(String::from_utf8_lossy(&text).contains("nope"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn plugin_invoke_rejects_reserved_actions() {
        let base = temp_base("reserved");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);

        for action in ["install", "update", "toggle", "status"] {
            let err = plugin_invoke(
                State(state.clone()),
                Path(("bebok-index".to_string(), action.to_string())),
                Query(query(&dir)),
                Json(serde_json::json!({})),
            )
            .await
            .expect_err(&format!("reserved action '{action}' must 400"));
            let (parts, body) = err.into_parts();
            let text = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
            assert_eq!(parts.status, axum::http::StatusCode::BAD_REQUEST);
            let text = String::from_utf8_lossy(&text);
            assert!(text.contains("reserved"), "body: {text}");
            assert!(text.contains(action), "body: {text}");
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn dynamic_plugin_invoke_roundtrip() {
        let base = temp_base("dynamic");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();

        let slot_dir = project.join(".bebok").join("plugins").join("dyn-test");
        std::fs::create_dir_all(&slot_dir).unwrap();
        let entrypoint = write_stub(&slot_dir, "dyn-test");

        let dyn_plugin =
            bebok_core::DynamicPlugin::new("dyn-test", slot_dir.clone(), Some(entrypoint));
        let host = bebok_core::PluginHost::global();
        host.register(std::sync::Arc::new(dyn_plugin)).await;

        let resp = host
            .invoke("dyn-test", "status", &serde_json::json!({}))
            .await
            .expect("expected response from dynamic plugin");
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["action"], "status");
        assert_eq!(resp["plugin"], "dyn-test");

        let resp = host
            .invoke(
                "dyn-test",
                "search",
                &serde_json::json!({"query": "fn main"}),
            )
            .await
            .expect("expected response from dynamic plugin");
        assert_eq!(resp["action"], "search");

        host.unregister("dyn-test").await;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn lazy_registration_ensures_plugin_available() {
        let base = temp_base("lazy");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);
        let plugin_name = "lazy-test";

        let decl = bebok_core::PluginDecl {
            name: plugin_name.to_string(),
            repo: "test/repo".to_string(),
            url: "https://example.com/test/repo".to_string(),
            enabled: true,
            asset_url: None,
            asset_sha256: None,
        };
        let plugins_dir = project.join(".bebok").join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::write(
            plugins_dir.join(format!("{plugin_name}.json")),
            serde_json::to_string_pretty(&decl).unwrap(),
        )
        .unwrap();

        let slot_dir = plugins_dir.join(plugin_name);
        std::fs::create_dir_all(&slot_dir).unwrap();
        let entrypoint = write_stub(&slot_dir, plugin_name);
        let manifest = serde_json::json!({
            "name": plugin_name,
            "entrypoint": entrypoint
        });
        std::fs::write(
            slot_dir.join("bebok-plugin.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let host = bebok_core::PluginHost::global();
        assert!(
            !host.names().await.iter().any(|n| n == plugin_name),
            "plugin must not be registered before lazy ensure"
        );

        let root = project.clone();
        let name = plugin_name.to_string();
        ensure_plugin_registered(&root, &name).await;
        assert!(
            host.names().await.iter().any(|n| n == plugin_name),
            "plugin should now be registered after lazy ensure"
        );

        let resp = plugin_status(
            State(state.clone()),
            Path(plugin_name.to_string()),
            Query(query(&dir)),
        )
        .await
        .unwrap();
        assert_eq!(resp.0["ok"], true);
        assert_eq!(resp.0["plugin"], "lazy-test");

        let resp = plugin_invoke(
            State(state.clone()),
            Path((plugin_name.to_string(), "search".to_string())),
            Query(query(&dir)),
            Json(serde_json::json!({"query": "fn main"})),
        )
        .await
        .unwrap();
        assert_eq!(resp.0["ok"], true);
        assert_eq!(resp.0["action"], "search");

        host.unregister(plugin_name).await;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn lazy_registration_skips_disabled_plugin() {
        let base = temp_base("lazy-disabled");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);
        let plugin_name = "lazy-disabled";

        let decl = bebok_core::PluginDecl {
            name: plugin_name.to_string(),
            repo: "test/repo".to_string(),
            url: "https://example.com/test/repo".to_string(),
            enabled: false,
            asset_url: None,
            asset_sha256: None,
        };
        let plugins_dir = project.join(".bebok").join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::write(
            plugins_dir.join(format!("{plugin_name}.json")),
            serde_json::to_string_pretty(&decl).unwrap(),
        )
        .unwrap();

        let slot_dir = plugins_dir.join(plugin_name);
        std::fs::create_dir_all(&slot_dir).unwrap();
        let manifest = serde_json::json!({"name": plugin_name});
        std::fs::write(
            slot_dir.join("bebok-plugin.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let root = project.clone();
        let name = plugin_name.to_string();
        ensure_plugin_registered(&root, &name).await;

        let host = bebok_core::PluginHost::global();
        assert!(
            !host.names().await.iter().any(|n| n == plugin_name),
            "disabled plugin must not be registered"
        );

        let err = plugin_status(
            State(state.clone()),
            Path(plugin_name.to_string()),
            Query(query(&dir)),
        )
        .await
        .expect_err("disabled plugin must 404");
        let (parts, _) = err.into_parts();
        assert_eq!(parts.status, axum::http::StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn toggle_off_unregisters_plugin_from_host() {
        let base = temp_base("toggle-unreg");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);
        let plugin_name = "toggle-unreg";

        let decl = bebok_core::PluginDecl {
            name: plugin_name.to_string(),
            repo: "test/repo".to_string(),
            url: "https://example.com/test/repo".to_string(),
            enabled: true,
            asset_url: None,
            asset_sha256: None,
        };
        let plugins_dir = project.join(".bebok").join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::write(
            plugins_dir.join(format!("{plugin_name}.json")),
            serde_json::to_string_pretty(&decl).unwrap(),
        )
        .unwrap();

        let slot_dir = plugins_dir.join(plugin_name);
        std::fs::create_dir_all(&slot_dir).unwrap();
        let dyn_plugin = bebok_core::DynamicPlugin::new(plugin_name, slot_dir, None);
        let host = bebok_core::PluginHost::global();
        host.register(Arc::new(dyn_plugin)).await;
        assert!(
            host.names().await.iter().any(|n| n == plugin_name),
            "stub must be registered before toggle"
        );

        let resp = toggle_plugin(
            State(state.clone()),
            Path(plugin_name.to_string()),
            Query(query(&dir)),
            Json(PluginToggleBody {
                enabled: Some(false),
            }),
        )
        .await
        .unwrap();
        assert_eq!(resp["plugin"]["enabled"], false);

        assert!(
            !host.names().await.iter().any(|n| n == plugin_name),
            "toggle-off must unregister the plugin from the host"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn disabled_plugin_status_invoke_404_cross_project() {
        let base = temp_base("cross-project");
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);
        let plugin_name = "cross-proj";

        let decl = bebok_core::PluginDecl {
            name: plugin_name.to_string(),
            repo: "test/repo".to_string(),
            url: "https://example.com/test/repo".to_string(),
            enabled: false,
            asset_url: None,
            asset_sha256: None,
        };
        let plugins_dir = project.join(".bebok").join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::write(
            plugins_dir.join(format!("{plugin_name}.json")),
            serde_json::to_string_pretty(&decl).unwrap(),
        )
        .unwrap();

        let slot_dir = plugins_dir.join(plugin_name);
        std::fs::create_dir_all(&slot_dir).unwrap();
        let dyn_plugin = bebok_core::DynamicPlugin::new(plugin_name, slot_dir, None);
        let host = bebok_core::PluginHost::global();
        host.register(Arc::new(dyn_plugin)).await;
        assert!(host.names().await.iter().any(|n| n == plugin_name));

        let err = plugin_status(
            State(state.clone()),
            Path(plugin_name.to_string()),
            Query(query(&dir)),
        )
        .await
        .expect_err("disabled plugin must 404 even if registered globally");
        let (parts, _) = err.into_parts();
        assert_eq!(parts.status, axum::http::StatusCode::NOT_FOUND);

        let err = plugin_invoke(
            State(state.clone()),
            Path((plugin_name.to_string(), "search".to_string())),
            Query(query(&dir)),
            Json(serde_json::json!({"query": "test"})),
        )
        .await
        .expect_err("disabled plugin invoke must 404");
        let (parts, _) = err.into_parts();
        assert_eq!(parts.status, axum::http::StatusCode::NOT_FOUND);

        host.unregister(plugin_name).await;
        let _ = std::fs::remove_dir_all(&base);
    }
}
