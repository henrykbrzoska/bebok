use axum::Json;
use axum::extract::Path;
use axum::response::IntoResponse;
use serde::Deserialize;

use bebok_tools::SshRegistry;

use crate::error::ApiError;

/// `GET /ssh` -> every open SSH session.
pub async fn list_ssh() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "sessions": SshRegistry::global().list() }))
}

#[derive(Debug, Deserialize)]
pub struct AnswerBody {
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub cancel: bool,
}

/// `POST /ssh/prompt/{requestID}` -> deliver (or cancel) a password prompt.
pub async fn answer_prompt(
    Path(request_id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let answer = if body.cancel {
        None
    } else {
        match body.answer.as_deref() {
            Some(value) if !value.is_empty() => Some(value.to_string()),
            _ => {
                return Err(
                    ApiError::bad_request("a password is required (or set cancel: true)")
                        .into_response(),
                );
            }
        }
    };
    let delivered = SshRegistry::global().answer_prompt(&request_id, answer);
    if !delivered {
        return Err(
            ApiError::not_found(format!("no pending SSH prompt {request_id}")).into_response(),
        );
    }
    Ok(Json(serde_json::json!({
        "requestID": request_id,
        "delivered": true,
        "cancelled": body.cancel,
    })))
}

/// `POST /ssh/{id}/close` -> close an open session.
pub async fn close_ssh(
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    if SshRegistry::global().close(&id) {
        Ok(Json(serde_json::json!({ "closed": id })))
    } else {
        Err(ApiError::not_found(format!("no open SSH session {id}")).into_response())
    }
}
