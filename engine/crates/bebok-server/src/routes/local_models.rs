//! Machine-global local model routes (`/local-models`). No project directory
//! is needed: models live under the engine data dir.

use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use bebok_core::local_model;
use serde_json::{Value, json};

use crate::error::{ApiError, err_response};
use crate::state::AppState;

fn known(id: &str) -> Result<&'static local_model::ModelManifest, Response> {
    local_model::find(id)
        .ok_or_else(|| ApiError::not_found(format!("unknown local model '{id}'")).into_response())
}

/// `local_models.llama_server_path` (global-only, so any directory resolves it).
fn llama_override(state: &AppState) -> String {
    bebok_core::config::load(state.store.data_dir())
        .local_models
        .llama_server_path
}

/// `GET /local-models`.
pub async fn list(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "models": local_model::list(state.store.data_dir()) }))
}

/// `POST /local-models/{id}/download` - starts a background download.
pub async fn download(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let m = known(&id)?;
    let manager = local_model::LocalModelManager::global();
    if manager.status(m.id).map(|s| s.state) == Some(local_model::ModelState::Downloading) {
        return Ok(Json(
            json!({ "ok": true, "id": m.id, "state": "downloading" }),
        ));
    }
    let data_dir = state.store.data_dir().to_path_buf();
    let bus = state.store.bus();
    let llama = llama_override(&state);
    let model_id = m.id;
    // Mark before spawning so a second click sees `downloading`.
    manager.set_state(
        Some(&bus),
        model_id,
        local_model::ModelState::Downloading,
        None,
        None,
    );
    tokio::spawn(async move {
        if let Err(e) = local_model::download_model(&data_dir, model_id, &llama, &bus).await {
            tracing::warn!(model = model_id, "local model download failed: {e}");
        }
    });
    Ok(Json(
        json!({ "ok": true, "id": m.id, "state": "downloading" }),
    ))
}

/// `POST /local-models/{id}/start` - starts llama-server, answers once healthy.
pub async fn start(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let m = known(&id)?;
    let llama = llama_override(&state);
    let port = local_model::start_model(state.store.data_dir(), m.id, &llama, state.store.bus())
        .await
        .map_err(|e| err_response(&e))?;
    Ok(Json(json!({
        "ok": true,
        "id": m.id,
        "model": m.qualified_id(),
        "state": "running",
        "port": port,
    })))
}

/// `POST /local-models/{id}/stop`.
pub async fn stop(Path(id): Path<String>) -> Result<Json<Value>, Response> {
    let m = known(&id)?;
    let stopped = local_model::stop_model(m.id)
        .await
        .map_err(|e| err_response(&e))?;
    Ok(Json(json!({ "ok": true, "id": m.id, "stopped": stopped })))
}

/// `DELETE /local-models/{id}` - removes the downloaded files.
pub async fn delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let m = known(&id)?;
    local_model::delete_model(state.store.data_dir(), m.id, &state.store.bus())
        .await
        .map_err(|e| err_response(&e))?;
    Ok(Json(json!({ "ok": true, "id": m.id })))
}
