//! MCP routes: `GET /mcp`, `POST /mcp`, `PUT /mcp/{name}`,
//! `DELETE /mcp/{name}` + `POST /mcp/{name}/toggle`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use serde::Deserialize;

use bebok_core::config;
use bebok_core::error::CoreError;

use crate::error::{ApiError, err_response};
use crate::routes::common::DirectoryQuery;
use crate::state::AppState;

/// `POST /mcp/{name}/toggle` body.
#[derive(Deserialize)]
pub struct ToggleBody {
    pub enabled: Option<bool>,
}

/// `POST /mcp` body (also used by `PUT /mcp/{name}` for a full replace).
#[derive(Deserialize)]
pub struct UpsertBody {
    /// Required for `POST /mcp`, ignored for `PUT /mcp/{name}`.
    pub name: Option<String>,
    pub transport: Option<String>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<std::collections::HashMap<String, String>>,
    pub url: Option<String>,
    pub headers: Option<std::collections::HashMap<String, String>>,
    pub enabled: Option<bool>,
    /// `PUT /mcp/{name}` only: rename the server.
    pub new_name: Option<String>,
}

/// Validate a server name: non-empty, lowercase letters/digits/dashes.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Build a validated `config.mcp.<name>` entry from an upsert body.
/// Returns `(entry_json, enabled)`.
fn build_entry(body: &UpsertBody) -> Result<serde_json::Value, ApiError> {
    let transport = body.transport.as_deref().ok_or_else(|| {
        ApiError::bad_request("field 'transport' is required ('stdio' or 'http')")
    })?;
    match transport {
        "stdio" => {
            let command = body
                .command
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| ApiError::bad_request("stdio servers need a non-empty 'command'"))?;
            let mut entry = serde_json::json!({
                "transport": "stdio",
                "command": command,
                "enabled": body.enabled.unwrap_or(true),
            });
            if let Some(args) = &body.args {
                entry["args"] = serde_json::json!(args);
            }
            if let Some(env) = &body.env {
                entry["env"] = serde_json::json!(env);
            }
            Ok(entry)
        }
        "http" => {
            let url = body
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .ok_or_else(|| ApiError::bad_request("http servers need a non-empty 'url'"))?;
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(ApiError::bad_request(
                    "invalid 'url' (use http:// or https://)",
                ));
            }
            let mut entry = serde_json::json!({
                "transport": "http",
                "url": url,
                "enabled": body.enabled.unwrap_or(true),
            });
            if let Some(headers) = &body.headers {
                entry["headers"] = serde_json::json!(headers);
            }
            Ok(entry)
        }
        other => Err(ApiError::bad_request(format!(
            "unsupported transport '{other}' (use 'stdio' or 'http')"
        ))),
    }
}

/// Write the whole `mcp` map to the project config, reload the instance and
/// return the fresh status list.
async fn persist_mcp(
    state: &AppState,
    directory: &str,
    mcp: serde_json::Value,
    note: String,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    config::write_project_delta(
        std::path::Path::new(directory),
        &serde_json::json!({ "mcp": mcp }),
    )
    .map_err(|e| err_response(&CoreError::Other(e)))?;
    let instance = state
        .store
        .get_or_create_instance(directory)
        .await
        .map_err(|e| err_response(&e))?;
    instance.add_context_note(note);
    let instance = state
        .store
        .reload_instance(directory)
        .await
        .map_err(|e| err_response(&e))?;
    let servers = instance.mcp.status();
    Ok(Json(serde_json::json!({ "servers": servers })))
}

/// `POST /mcp?directory=` -> create one MCP server.
pub async fn add_mcp(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<UpsertBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| ApiError::bad_request("field 'name' is required").into_response())?;
    if !valid_name(name) {
        return Err(ApiError::bad_request(
            "invalid 'name' (lowercase letters, digits, '-' and '_' only, max 64 chars)",
        )
        .into_response());
    }
    let entry = build_entry(&body).map_err(|e| e.into_response())?;

    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let mut mcp = instance.config_snapshot().mcp;
    let mcp_map = mcp
        .as_object_mut()
        .ok_or_else(|| err_response(&CoreError::Other("mcp config is not an object".into())))?;
    if mcp_map.contains_key(name) {
        return Err(
            ApiError::conflict(format!("mcp server '{name}' already exists")).into_response(),
        );
    }
    mcp_map.insert(name.to_string(), entry);
    let mut resp = persist_mcp(
        &state,
        &q.directory,
        mcp,
        format!("MCP server '{name}' was added"),
    )
    .await?;
    resp.0["name"] = serde_json::json!(name);
    Ok(resp)
}

/// `PUT /mcp/{name}?directory=` -> replace one MCP server definition
/// (optionally rename via `new_name`).
pub async fn update_mcp(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<UpsertBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let target = body
        .new_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(&name);
    if !valid_name(target) {
        return Err(ApiError::bad_request(
            "invalid 'new_name' (lowercase letters, digits, '-' and '_' only, max 64 chars)",
        )
        .into_response());
    }
    let entry = build_entry(&body).map_err(|e| e.into_response())?;

    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let mut mcp = instance.config_snapshot().mcp;
    let mcp_map = mcp
        .as_object_mut()
        .ok_or_else(|| err_response(&CoreError::Other("mcp config is not an object".into())))?;
    if !mcp_map.contains_key(&name) {
        return Err(ApiError::not_found(format!("unknown mcp server '{name}'")).into_response());
    }
    if target != name && mcp_map.contains_key(target) {
        return Err(
            ApiError::conflict(format!("mcp server '{target}' already exists")).into_response(),
        );
    }
    mcp_map.remove(&name);
    mcp_map.insert(target.to_string(), entry);
    let mut resp = persist_mcp(
        &state,
        &q.directory,
        mcp,
        format!("MCP server '{name}' was updated"),
    )
    .await?;
    resp.0["name"] = serde_json::json!(target);
    Ok(resp)
}

/// `DELETE /mcp/{name}?directory=` -> remove one MCP server.
pub async fn delete_mcp(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let mut mcp = instance.config_snapshot().mcp;
    let mcp_map = mcp
        .as_object_mut()
        .ok_or_else(|| err_response(&CoreError::Other("mcp config is not an object".into())))?;
    if mcp_map.remove(&name).is_none() {
        return Err(ApiError::not_found(format!("unknown mcp server '{name}'")).into_response());
    }
    let mut resp = persist_mcp(
        &state,
        &q.directory,
        mcp,
        format!("MCP server '{name}' was deleted (its tools are no longer available)"),
    )
    .await?;
    resp.0["name"] = serde_json::json!(name);
    Ok(resp)
}

/// `GET /mcp?directory=` -> MCP servers + status.
pub async fn list_mcp(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let servers = instance.mcp.status();
    Ok(Json(serde_json::json!({ "servers": servers })))
}

/// `POST /mcp/{name}/toggle` -> enable/disable one MCP server.
///
/// Toggle = config edit: writes `mcp.<name>.enabled` to the project config,
/// re-syncs the MCP manager (connect/disconnect) and returns the new status.
pub async fn toggle_mcp(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<ToggleBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    // Determine the target enabled state (explicit value, else flip).
    let enabled = match body.enabled {
        Some(v) => v,
        None => {
            let current = instance
                .mcp
                .status()
                .into_iter()
                .find(|s| s.name == name)
                .map(|s| s.enabled)
                .unwrap_or(false);
            !current
        }
    };

    // Write the toggle to the project config (`mcp.<name>.enabled`).
    let mut cfg = instance.config_snapshot();
    let mut mcp = cfg.mcp.clone();
    let mcp_map = mcp
        .as_object_mut()
        .ok_or_else(|| err_response(&CoreError::Other("mcp config is not an object".into())))?;
    match mcp_map.get_mut(&name).and_then(|v| v.as_object_mut()) {
        Some(server) => {
            server.insert("enabled".to_string(), serde_json::json!(enabled));
        }
        None => {
            return Err(ApiError::not_found(format!("unknown mcp server '{name}'")).into_response());
        }
    }
    cfg.mcp = mcp;

    config::write_project_delta(&instance.root, &serde_json::json!({ "mcp": cfg.mcp }))
        .map_err(|e| err_response(&CoreError::Other(e)))?;

    // Surface the change to the model in the next prompt's context.
    instance.add_context_note(format!(
        "MCP server '{name}' was {} (its tools are {} available)",
        if enabled { "enabled" } else { "disabled" },
        if enabled { "now" } else { "no longer" }
    ));

    // Reload: re-reads config, re-syncs MCP, emits `config.changed`.
    let instance = state
        .store
        .reload_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let servers = instance.mcp.status();
    Ok(Json(
        serde_json::json!({ "name": name, "enabled": enabled, "servers": servers }),
    ))
}
