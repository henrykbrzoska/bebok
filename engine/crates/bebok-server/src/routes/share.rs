//! Session-sharing host routes (PR1 host cz.2).
//!
//! - `POST /session/{id}/share` body `{ ttl_minutes?, require_approval? }`
//!   -> `{ invite_id, invite_token, url, qr_svg_placeholder, expires_at }`
//! - `GET  /session/{id}/share` -> `{ invites, guests, tunnel: { state, url } }`
//! - `DELETE /share/{invite_id}` -> revoke an invite
//! - `GET /share/{invite}/qr.svg` -> QR code (SVG) of the join URL
//! - `POST /share/join/{req}/decide` body `{ approve }` -> approve/reject a
//!   pending join request (the guest waits at most 120 s, then gets 403)
//! - `DELETE /share/guest/{id}` -> drop a guest (its turn lease is released)
//! - `PATCH /share/guest/{id}` body `{ role?, nick? }` -> change role
//!   (`viewer` | `collaborator`) and/or nickname
//! - `GET /share/probe?directory=` -> `{ enabled, found, tokenSource,
//!   tunnelState, publicUrl?, tunnelMessage?, version }`
//!
//! All routes sit behind the engine capability token (`require_token` layer
//! in `routes/mod.rs`). Sharing itself is gated on `share.enabled`
//! (global-only); a disabled engine answers 403.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use uuid::Uuid;

use bebok_core::share::Role;

use crate::error::ApiError;
use crate::state::AppState;

/// `POST /session/{id}/share` body.
#[derive(Debug, Default, Deserialize)]
pub struct CreateShareBody {
    #[serde(default)]
    pub ttl_minutes: Option<u32>,
    #[serde(default)]
    pub require_approval: Option<bool>,
}

/// `POST /share/join/{req}/decide` body.
#[derive(Debug, Deserialize)]
pub struct DecideBody {
    #[serde(default)]
    pub approve: bool,
}

/// `PATCH /share/guest/{id}` body.
#[derive(Debug, Default, Deserialize)]
pub struct PatchGuestBody {
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default)]
    pub role: Option<Role>,
}

fn share_manager(_state: &AppState) -> Result<&'static bebok_core::ShareManager, Response> {
    Ok(bebok_core::ShareManager::global())
}

/// Wire name of a role (`viewer` | `collaborator`), as in the JSON API.
pub fn role_name(role: Role) -> &'static str {
    match role {
        Role::Viewer => "viewer",
        Role::Collaborator => "collaborator",
    }
}

fn require_enabled(cfg: &bebok_core::config::ResolvedConfig) -> Result<(), Response> {
    if cfg.share.enabled {
        Ok(())
    } else {
        Err(ApiError::forbidden("session sharing is disabled (share.enabled)").into_response())
    }
}

/// `POST /session/{id}/share` — create a guest invite for a session.
pub async fn create_share(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    body: Option<Json<CreateShareBody>>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let session = state
        .store
        .open_session(id)
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    let cfg = session.config_snapshot();
    require_enabled(&cfg)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let ttl = body
        .ttl_minutes
        .unwrap_or(cfg.share.default_ttl_minutes)
        .clamp(5, 1440);
    let expires_at = chrono::Utc::now() + chrono::Duration::minutes(ttl as i64);
    let invite = manager.registry.create_invite(
        &id.to_string(),
        session.directory(),
        Role::Collaborator,
        expires_at,
        cfg.share.max_guests.max(1),
        body.require_approval.unwrap_or(false),
    );
    let token = bebok_core::share::resolve_token(Some(cfg.share.ngrok_authtoken.clone()));
    let status = manager.start_if_needed(token).await;
    let base = status.url.unwrap_or_default();
    let url = join_url(&base, &invite.id, &invite.token);
    Ok(Json(serde_json::json!({
        "invite_id": invite.id,
        "invite_token": invite.token,
        "url": url,
        "qr_svg_placeholder": true,
        "expires_at": invite.expires_at.to_rfc3339(),
    })))
}

/// `GET /session/{id}/share` — invites + guests + tunnel state.
pub async fn share_status(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let session = state
        .store
        .open_session(id)
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    let cfg = session.config_snapshot();
    require_enabled(&cfg)?;
    let (invites, guests) = manager.registry.session_view(&id.to_string());
    let pending = manager.registry.pending_joins(&id.to_string());
    let tunnel = manager
        .tunnel_status()
        .await
        .unwrap_or(bebok_core::share::TunnelStatus {
            state: bebok_core::share::TunnelState::Closed,
            url: None,
            error: None,
        });
    let base = tunnel.url.clone().unwrap_or_default();
    Ok(Json(serde_json::json!({
        "invites": invites.iter().map(|i| serde_json::json!({
            "invite_id": i.id,
            "url": join_url(&base, &i.id, &i.token),
            "session_id": i.session_id,
            "role": i.role,
            "expires_at": i.expires_at.to_rfc3339(),
            "max_guests": i.max_guests,
            "require_approval": i.require_approval,
        })).collect::<Vec<_>>(),
        "guests": guests.iter().map(|g| serde_json::json!({
            "guest_id": g.id,
            "nick": g.nick,
            "invite_id": g.invite_id,
            "role": g.role,
            "joined_at": g.joined_at.to_rfc3339(),
        })).collect::<Vec<_>>(),
        "pending_joins": pending,
        "tunnel": tunnel,
    })))
}

/// `DELETE /share/{invite_id}` — revoke an invite and every guest it admitted.
pub async fn revoke_invite(
    State(state): State<AppState>,
    Path(invite_id): Path<String>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let invite = manager
        .registry
        .find_invite(&invite_id)
        .ok_or_else(|| ApiError::not_found("invite not found").into_response())?;
    let dropped = manager
        .registry
        .revoke_invite(&invite_id)
        .ok_or_else(|| ApiError::not_found("invite not found").into_response())?;
    for guest in &dropped {
        state
            .store
            .bus()
            .publish(bebok_core::event::Event::share_guest_left(
                &invite.directory,
                &invite.session_id,
                &guest.id,
            ));
    }
    manager.stop_if_empty().await;
    Ok(Json(
        serde_json::json!({ "ok": true, "guests_dropped": dropped.len() }),
    ))
}

/// `GET /share/{invite}/qr.svg` — QR code (SVG) of the join URL.
pub async fn invite_qr(
    State(state): State<AppState>,
    Path(invite): Path<String>,
) -> Result<Response, Response> {
    use qrcode::QrCode;
    use qrcode::render::svg;
    let manager = share_manager(&state)?;
    let found = manager.registry.find_invite(&invite);
    let Some(found) = found else {
        return Err(ApiError::not_found("invite not found").into_response());
    };
    let tunnel = manager.tunnel_status().await;
    let base = tunnel.and_then(|t| t.url).unwrap_or_default();
    let url = join_url(&base, &found.id, &found.token);
    let code = QrCode::new(url.as_bytes())
        .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    let svg = code.render::<svg::Color>().min_dimensions(200, 200).build();
    Ok((
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
        svg,
    )
        .into_response())
}

/// `POST /share/join/{req}/decide` — approve or reject a pending join. The
/// waiting guest receives the decision (403 on reject). Unknown or already
/// decided requests (including ones that timed out) answer 404.
pub async fn decide_join(
    State(state): State<AppState>,
    Path(req): Path<String>,
    Json(body): Json<DecideBody>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let decided = manager
        .registry
        .decide_join(&req, body.approve)
        .ok_or_else(|| {
            ApiError::not_found("join request not found or already decided").into_response()
        })?;
    let outcome = if body.approve { "approved" } else { "rejected" };
    state
        .store
        .bus()
        .publish(bebok_core::event::Event::share_join_resolved(
            &decided.directory,
            &decided.session_id,
            &req,
            outcome,
        ));
    Ok(Json(serde_json::json!({
        "ok": true,
        "outcome": outcome,
        "request": req,
        "delivered": decided.delivered,
    })))
}

/// `DELETE /share/guest/{id}` — drop a guest. Its turn lease (if any) is
/// cancelled; the lease owner releases the session turn.
pub async fn drop_guest(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let guest = manager
        .registry
        .find_guest(&id)
        .ok_or_else(|| ApiError::not_found("guest not found").into_response())?;
    let invite = manager.registry.find_invite(&guest.invite_id);
    if manager.registry.revoke_guest(&id).is_none() {
        return Err(ApiError::not_found("guest not found").into_response());
    }
    if let Some(invite) = invite {
        state
            .store
            .bus()
            .publish(bebok_core::event::Event::share_guest_left(
                &invite.directory,
                &invite.session_id,
                &id,
            ));
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// `PATCH /share/guest/{id}` — change a guest's role and/or nickname. Setting
/// `role: "viewer"` cancels the guest's running turn lease.
pub async fn patch_guest(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<PatchGuestBody>>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();
    if body.nick.is_none() && body.role.is_none() {
        return Err(ApiError::bad_request("expected a role and/or nick").into_response());
    }
    let existing = manager
        .registry
        .find_guest(&id)
        .ok_or_else(|| ApiError::not_found("guest not found").into_response())?;
    let invite = manager
        .registry
        .find_invite(&existing.invite_id)
        .ok_or_else(|| ApiError::not_found("invite not found").into_response())?;
    let mut guest = existing;
    if let Some(nick) = body.nick.as_deref() {
        guest = manager
            .registry
            .set_guest_nick(&id, nick)
            .map_err(|e| ApiError::bad_request(e.to_string()).into_response())?
            .ok_or_else(|| ApiError::not_found("guest not found").into_response())?;
    }
    if let Some(role) = body.role {
        guest = manager
            .registry
            .set_guest_role(&id, role)
            .ok_or_else(|| ApiError::not_found("guest not found").into_response())?;
        if role == Role::Viewer {
            manager.registry.cancel_guest_leases(&id);
        }
    }
    state
        .store
        .bus()
        .publish(bebok_core::event::Event::share_guest_updated(
            &invite.directory,
            &invite.session_id,
            &guest.id,
            &guest.nick,
            role_name(guest.role),
        ));
    Ok(Json(serde_json::json!({
        "ok": true,
        "guest_id": guest.id,
        "nick": guest.nick,
        "role": guest.role,
    })))
}

/// `GET /share/probe` query: `?directory=` selects the instance whose
/// resolved config is read (optional so a bare probe still answers).
#[derive(Debug, Default, Deserialize)]
pub struct ProbeQuery {
    #[serde(default)]
    pub directory: Option<String>,
}

/// `GET /share/probe` — is sharing usable here: `share.enabled`, where the
/// ngrok authtoken comes from (`config` | `env` | none), and the current
/// tunnel state/URL. The token itself is never returned.
pub async fn probe(
    State(state): State<AppState>,
    Query(q): Query<ProbeQuery>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = share_manager(&state)?;
    let share_cfg = match q.directory.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(dir) => state
            .store
            .get_or_create_instance(dir)
            .await
            .map_err(|e| crate::error::err_response(&e))?
            .config_snapshot()
            .share
            .clone(),
        None => bebok_core::config::ShareConfig::default(),
    };
    let token_source = if !share_cfg.ngrok_authtoken.trim().is_empty() {
        Some("config")
    } else if bebok_core::share::resolve_token(None).is_some() {
        Some("env")
    } else {
        None
    };
    let tunnel = manager.tunnel_status().await;
    let (tunnel_state, url, message) = match (&tunnel, token_source) {
        (Some(t), _) => (
            serde_json::to_value(t.state).unwrap_or(serde_json::Value::Null),
            t.url.clone(),
            t.error.clone(),
        ),
        (None, None) => (
            serde_json::json!("unavailable"),
            None,
            Some("ngrok authtoken is not configured".to_string()),
        ),
        (None, Some(_)) => (serde_json::json!("off"), None, None),
    };
    Ok(Json(serde_json::json!({
        "enabled": share_cfg.enabled,
        "found": token_source.is_some(),
        "tokenSource": token_source,
        "tunnelState": tunnel_state,
        "publicUrl": url,
        "tunnelMessage": message,
        "version": format!("ngrok-rust {}", env!("CARGO_PKG_VERSION")),
    })))
}

/// Public join link: `<tunnel>/j/<invite_id>#<invite_token>`. The secret token
/// rides in the URL fragment, which browsers never send to the server, so it
/// stays out of the tunnel's and the engine's access logs; the landing page
/// (and a guest's Bebok, `POST /share/remote/join`) reads it from there.
pub fn join_url(base: &str, invite_id: &str, invite_token: &str) -> String {
    format!(
        "{}/j/{invite_id}#{invite_token}",
        base.trim_end_matches('/')
    )
}
