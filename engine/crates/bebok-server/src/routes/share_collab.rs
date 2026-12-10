//! Host collaboration routes of a shared session (session sharing cz. 2):
//!
//! - `GET /session/{id}/locks`, `POST /session/{id}/locks` `{path, reason?}`,
//!   `DELETE /session/{id}/locks` `{path, force?}` — the project's file locks;
//!   the host may `force` someone else's lock away
//! - `GET /session/{id}/share/chat?after=`, `POST /session/{id}/share/chat`
//!   `{text, to_model?}`
//! - `GET /session/{id}/share/presence`
//! - `GET /session/{id}/share/conflicts` — conflicts addressed to the host;
//!   they are answered through `POST /session/{id}/question/{requestID}`
//!
//! Every route answers 404 while `share.guest_policy.enabled` is off.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use uuid::Uuid;

use bebok_core::agent::{Audience, pending_conflicts};
use bebok_core::config::ShareConfig;
use bebok_core::share::{Party, collab};
use bebok_core::store::SessionState;

use crate::error::err_response;
use crate::share_guest_api::{AfterQuery, ChatBody, LockBody, off, tool_answer};
use crate::state::AppState;

/// The session plus the live `share` config, or 404 with collaboration off.
async fn host_ctx(
    state: &AppState,
    id: Uuid,
) -> Result<(std::sync::Arc<SessionState>, ShareConfig), Response> {
    let session = state
        .store
        .open_session(id)
        .await
        .map_err(|e| err_response(&e))?;
    let cfg = session.share_config();
    if !collab::enabled(&cfg) {
        return Err(off());
    }
    Ok((session, cfg))
}

/// `GET /session/{id}/locks` -> `{ locks }`.
pub async fn list_locks(State(state): State<AppState>, Path(id): Path<Uuid>) -> Response {
    match host_ctx(&state, id).await {
        Ok((session, _)) => Json(json!({
            "locks": bebok_core::share::locks::for_directory(session.directory()).list(),
        }))
        .into_response(),
        Err(r) => r,
    }
}

/// `POST /session/{id}/locks` `{path, reason?}`.
pub async fn take_lock(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<LockBody>,
) -> Response {
    match host_ctx(&state, id).await {
        Ok((session, _)) => tool_answer(collab::file_lock(
            &state.store.bus(),
            &session,
            &Party::Host,
            &json!({ "path": body.path, "reason": body.reason }),
        )),
        Err(r) => r,
    }
}

/// `DELETE /session/{id}/locks` `{path, force?}`.
pub async fn drop_lock(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<LockBody>,
) -> Response {
    match host_ctx(&state, id).await {
        Ok((session, _)) => tool_answer(collab::file_unlock(
            &state.store.bus(),
            &session,
            &Party::Host,
            &json!({ "path": body.path }),
            body.force,
        )),
        Err(r) => r,
    }
}

/// `GET /session/{id}/share/chat?after=` -> `{ messages }`.
pub async fn chat_list(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(q): Query<AfterQuery>,
) -> Response {
    match host_ctx(&state, id).await {
        Ok((_, cfg)) if !cfg.guest_policy.chat.enabled => off(),
        Ok((session, _)) => Json(json!({
            "messages": bebok_core::share::chat::list(&session.id().to_string(), q.after.as_deref()),
        }))
        .into_response(),
        Err(r) => r,
    }
}

/// `POST /session/{id}/share/chat` `{text, to_model?}`.
pub async fn chat_post(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ChatBody>,
) -> Response {
    match host_ctx(&state, id).await {
        Ok((_, cfg)) if !cfg.guest_policy.chat.enabled => off(),
        Ok((session, cfg)) => tool_answer(collab::post_chat(
            &state.store.bus(),
            &session,
            &Party::Host,
            &body.text,
            body.to_model
                .unwrap_or(cfg.guest_policy.chat.to_model_default),
            false,
        )),
        Err(r) => r,
    }
}

/// `GET /session/{id}/share/presence`.
pub async fn presence(State(state): State<AppState>, Path(id): Path<Uuid>) -> Response {
    match host_ctx(&state, id).await {
        Ok((session, _)) => Json(collab::presence(&session)).into_response(),
        Err(r) => r,
    }
}

/// `GET /session/{id}/share/conflicts` -> `{ questions }`.
pub async fn conflicts(State(state): State<AppState>, Path(id): Path<Uuid>) -> Response {
    match host_ctx(&state, id).await {
        Ok((session, _)) => Json(json!({
            "questions": pending_conflicts(&session.id().to_string(), &Audience::Host),
        }))
        .into_response(),
        Err(r) => r,
    }
}
