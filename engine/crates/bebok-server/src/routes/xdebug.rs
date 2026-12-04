//! Xdebug (DBGp) debugger routes - the Debug panel and the editor gutter.
//! All take `?directory=<project>`; state lives in
//! [`bebok_core::xdebug::XdebugManager`] (events `xdebug.*`, see its docs).
//!
//! - `GET    /xdebug/status`
//! - `POST   /xdebug/listen`                    `{ enabled }`
//! - `POST   /xdebug/run`                       `{ url?, method?, body?, command? }` - Bebok
//!   starts the request / CLI command with the Xdebug trigger in the background
//! - `GET    /xdebug/breakpoints`
//! - `POST   /xdebug/breakpoints`               `{ file, line, condition? }`
//! - `DELETE /xdebug/breakpoints`               (clear all)
//! - `POST   /xdebug/breakpoints/toggle`        `{ file, line }`
//! - `PATCH  /xdebug/breakpoints/{id}`          `{ enabled?, condition? }`
//! - `DELETE /xdebug/breakpoints/{id}`
//! - `POST   /xdebug/sessions/clear`            (forget ended sessions)
//! - `GET    /xdebug/session/{id}/stack`
//! - `GET    /xdebug/session/{id}/contexts?depth=`
//! - `GET    /xdebug/session/{id}/variables?depth=&context=`
//! - `GET    /xdebug/session/{id}/property?name=&depth=&context=&page=`
//! - `POST   /xdebug/session/{id}/eval`         `{ expression }`
//! - `POST   /xdebug/session/{id}/{action}`     run | step_into | step_over | step_out | stop | detach

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use bebok_core::xdebug::{DebugSession, XdebugManager};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::routes::common::DirectoryQuery;
use crate::state::AppState;

type ApiResult = Result<Json<Value>, Response>;

async fn root_of(state: &AppState, directory: &str) -> Result<PathBuf, Response> {
    let instance = state
        .store
        .get_or_create_instance(directory)
        .await
        .map_err(|e| ApiError::from(e).into_response())?;
    Ok(instance.root.clone())
}

fn bad(msg: impl Into<String>) -> Response {
    ApiError::bad_request(msg).into_response()
}

fn session(root: &std::path::Path, id: &str) -> Result<Arc<DebugSession>, Response> {
    XdebugManager::global()
        .session(root, Some(id))
        .map_err(|e| ApiError::not_found(e).into_response())
}

pub async fn status(State(state): State<AppState>, Query(q): Query<DirectoryQuery>) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    Ok(Json(XdebugManager::global().status(&root)))
}

#[derive(Deserialize)]
pub struct ListenBody {
    pub enabled: bool,
}

pub async fn listen(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<ListenBody>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let m = XdebugManager::global();
    if body.enabled {
        m.listen(&root).await.map(Json).map_err(bad)
    } else {
        m.unlisten(&root);
        Ok(Json(m.status(&root)))
    }
}

/// Start a debugged HTTP request or CLI command (returns at once; the
/// outcome follows as `xdebug.run` events and `lastRun` in the status).
pub async fn run(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(spec): Json<bebok_core::xdebug::run::RunSpec>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let handle = XdebugManager::global()
        .run(&root, spec)
        .await
        .map_err(bad)?;
    Ok(Json(handle.snapshot()))
}

pub async fn list_breakpoints(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    Ok(Json(json!(XdebugManager::global().breakpoints(&root))))
}

#[derive(Deserialize)]
pub struct BreakpointBody {
    pub file: String,
    pub line: u32,
    #[serde(default)]
    pub condition: Option<String>,
}

pub async fn add_breakpoint(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<BreakpointBody>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    XdebugManager::global()
        .add_breakpoint(&root, &body.file, body.line, body.condition)
        .map(|b| Json(json!(b)))
        .map_err(bad)
}

pub async fn toggle_breakpoint(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<BreakpointBody>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    XdebugManager::global()
        .toggle_breakpoint(&root, &body.file, body.line)
        .map(|b| Json(json!({ "breakpoint": b })))
        .map_err(bad)
}

#[derive(Deserialize)]
pub struct PatchBreakpointBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub condition: Option<String>,
}

pub async fn patch_breakpoint(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Path(id): Path<String>,
    Json(body): Json<PatchBreakpointBody>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    XdebugManager::global()
        .update_breakpoint(&root, &id, body.enabled, body.condition)
        .map(|b| Json(json!(b)))
        .map_err(|e| ApiError::not_found(e).into_response())
}

pub async fn delete_breakpoint(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Path(id): Path<String>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let removed = XdebugManager::global().remove_breakpoint(&root, &id);
    Ok(Json(json!({ "removed": removed })))
}

pub async fn clear_breakpoints(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    XdebugManager::global().clear_breakpoints(&root);
    Ok(Json(json!({ "ok": true })))
}

pub async fn clear_sessions(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let m = XdebugManager::global();
    m.clear_ended(&root);
    Ok(Json(m.status(&root)))
}

#[derive(Deserialize)]
pub struct InspectQuery {
    pub directory: String,
    #[serde(default)]
    pub depth: Option<u32>,
    #[serde(default)]
    pub context: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
}

pub async fn stack(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<InspectQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let s = session(&root, &id)?;
    s.stack().await.map(|f| Json(json!(f))).map_err(bad)
}

pub async fn contexts(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<InspectQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let s = session(&root, &id)?;
    s.context_names(q.depth.unwrap_or(0))
        .await
        .map(|c| Json(json!(c)))
        .map_err(bad)
}

pub async fn variables(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<InspectQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let s = session(&root, &id)?;
    s.context(q.depth.unwrap_or(0), q.context.unwrap_or(0))
        .await
        .map(|v| Json(json!(v)))
        .map_err(bad)
}

pub async fn property(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<InspectQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let s = session(&root, &id)?;
    let name = q
        .name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| bad("name is required"))?;
    s.property(
        name,
        q.depth.unwrap_or(0),
        q.context.unwrap_or(0),
        q.page.unwrap_or(0),
    )
    .await
    .map(|p| Json(json!(p)))
    .map_err(bad)
}

#[derive(Deserialize)]
pub struct EvalBody {
    pub expression: String,
}

pub async fn eval(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<EvalBody>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let s = session(&root, &id)?;
    if body.expression.trim().is_empty() {
        return Err(bad("expression is required"));
    }
    match s.eval(&body.expression).await {
        Ok(p) => Ok(Json(json!({ "ok": true, "result": p }))),
        // An eval error is a normal answer for the Evaluate box.
        Err(e) => Ok(Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn action(
    State(state): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    Query(q): Query<DirectoryQuery>,
) -> ApiResult {
    let root = root_of(&state, &q.directory).await?;
    let s = session(&root, &id)?;
    match action.as_str() {
        "run" | "step_into" | "step_over" | "step_out" => s.resume(&action).map_err(bad)?,
        "stop" => s.stop().await,
        "detach" => s.detach().await,
        other => return Err(bad(format!("unknown action {other}"))),
    }
    Ok(Json(json!({ "ok": true, "session": s.info() })))
}
