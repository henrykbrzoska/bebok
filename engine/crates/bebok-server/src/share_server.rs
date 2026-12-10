//! Guest router (PR1 host cz.2): a separate listener that serves shared
//! sessions to guests over the ngrok tunnel.
//!
//! - `GET /j/{invite}` — landing page ([`LANDING_HTML`], `assets/join.html`)
//! - `GET /s/api/invite/{invite}` — invite metadata (no token)
//! - `POST /s/api/join` `{ invite, nick }` — redeem an invite; with
//!   `require_approval` it waits up to [`JOIN_DECISION_TIMEOUT`] for the host
//! - `POST /s/api/leave` — the guest drops itself (frees its `max_guests` slot)
//! - `GET /s/api/session` — session metadata (guest-authenticated)
//! - `GET /s/api/messages` — transcript (guest-authenticated)
//! - `GET /s/api/event` — session-filtered SSE (guest-authenticated)
//! - `POST /s/api/turn/begin` — claim the host session's turn slot -> `{ lease_id }`
//! - `POST /s/api/turn/{lease}/message` `{ text }` — the guest's prompt (user message)
//! - `POST /s/api/turn/{lease}/parts` `{ text }` — streamed chunk of the working reply
//! - `POST /s/api/turn/{lease}/end` `{ text? }` — finish the reply, release the turn
//! - `POST /s/api/turn/{lease}/abort` — drop the reply, release the turn
//! - `POST /s/api/mcp` `{ lease, name, arguments }` — guest tool call (GuestGate)
//!
//! Guest auth: `Authorization: Bearer <guest token>` issued by `/s/api/join`.
//! The router deliberately has NO engine capability-token layer — guests are
//! outside the trust boundary. Only the routes above exist, so `/pty`, `/fs`
//! and every other engine route answer 404 here.
//!
//! A turn lease is the guest's claim on the host session's single turn slot
//! (`SessionState::try_begin_turn`). The guest's own LLM produces the reply;
//! the host stores the transcript. Every lease has a watcher task that
//! releases the slot when the lease is cancelled (revoke, role downgrade,
//! idle timeout) — exactly one path wins [`release_lease`].

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::Value;

use bebok_core::agent::exec::ToolOutcome;
use bebok_core::agent::gate::{GateCtx, resolve_permission_with};
use bebok_core::event::{Event, EventBus};
use bebok_core::session::{Message, MessageAuthor};
use bebok_core::share::{
    Guest, Invite, Lease, Party, Role, ShareError, ShareManager, ShareRegistry,
};
use bebok_core::store::SessionState;

use crate::error::ApiError;
use crate::state::AppState;

/// Landing page with the `bebok://join` button and the `bebok-join:` code.
const LANDING_HTML: &str = include_str!("../assets/join.html");

/// How long a `require_approval` join waits for the host's decision.
pub const JOIN_DECISION_TIMEOUT: Duration = Duration::from_secs(120);
/// A lease with no guest activity for this long is cancelled (guest vanished).
pub const LEASE_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How often a lease watcher checks for idleness.
const LEASE_WATCH_TICK: Duration = Duration::from_secs(30);

/// Tools a guest may call when `share.guest_tools` is empty (the default).
pub const DEFAULT_GUEST_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "code_index_search",
    "code_ast",
    "diff",
    "stat",
    "edit_file",
    "write_file",
    "append_file",
];

/// Argument keys whose values are file content, not paths: skipped by the
/// forbidden-path scan so writing a `.env` mention into a file is allowed.
const CONTENT_KEYS: &[&str] = &[
    "content",
    "text",
    "old_string",
    "new_string",
    "old_text",
    "new_text",
    "data",
    "body",
];

/// `POST /s/api/join` body.
#[derive(Debug, Deserialize)]
pub struct JoinBody {
    #[serde(default)]
    pub invite: String,
    #[serde(default)]
    pub nick: String,
}

/// `{ text }` body of the turn message / parts / end routes.
#[derive(Debug, Default, Deserialize)]
pub struct TextBody {
    #[serde(default)]
    pub text: String,
}

/// `POST /s/api/mcp` body.
#[derive(Debug, Deserialize)]
pub struct McpBody {
    #[serde(default)]
    pub lease: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

fn manager(_state: &AppState) -> Result<&'static ShareManager, Response> {
    Ok(ShareManager::global())
}

fn guest_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?
        .trim()
        .to_string()
        .into()
}

fn require_guest(state: &AppState, headers: &HeaderMap) -> Result<Guest, Response> {
    let manager = manager(state)?;
    let token = guest_token(headers)
        .ok_or_else(|| ApiError::unauthorized("missing guest token").into_response())?;
    manager
        .registry
        .validate_guest_token(&token)
        .ok_or_else(|| ApiError::unauthorized("invalid guest token").into_response())
}

fn guest_invite(state: &AppState, guest: &Guest) -> Result<Invite, Response> {
    let manager = manager(state)?;
    manager
        .registry
        .find_invite(&guest.invite_id)
        .ok_or_else(|| ApiError::not_found("invite not found").into_response())
}

/// The authenticated guest, their invite and the host session they share.
pub(crate) struct GuestCtx {
    pub(crate) guest: Guest,
    pub(crate) invite: Invite,
    pub(crate) session: Arc<SessionState>,
}

pub(crate) async fn guest_ctx(state: &AppState, headers: &HeaderMap) -> Result<GuestCtx, Response> {
    let guest = require_guest(state, headers)?;
    let invite = guest_invite(state, &guest)?;
    let session_id: uuid::Uuid = invite
        .session_id
        .parse()
        .map_err(|_| ApiError::not_found("session not found").into_response())?;
    let session = state
        .store
        .open_session(session_id)
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    Ok(GuestCtx {
        guest,
        invite,
        session,
    })
}

/// Map a registry error to its HTTP answer.
fn share_error(e: ShareError) -> Response {
    match e {
        ShareError::InviteNotFound => ApiError::not_found(e.to_string()).into_response(),
        ShareError::InviteExpired | ShareError::GuestLimit(_) => {
            ApiError::forbidden(e.to_string()).into_response()
        }
        ShareError::InvalidNick => ApiError::bad_request(e.to_string()).into_response(),
    }
}

/// Build the guest router (no capability-token layer on purpose).
pub fn build_share_router(state: AppState) -> Router {
    Router::new()
        .route("/j/{invite}", get(landing))
        .route("/s/api/invite/{invite}", get(invite_info))
        .route("/s/api/join", post(join))
        .route("/s/api/leave", post(guest_leave))
        .route("/s/api/session", get(guest_session))
        .route("/s/api/messages", get(guest_messages))
        .route("/s/api/event", get(guest_event))
        .route("/s/api/turn/begin", post(turn_begin))
        .route("/s/api/turn/{lease}/message", post(turn_message))
        .route("/s/api/turn/{lease}/parts", post(turn_parts))
        .route("/s/api/turn/{lease}/end", post(turn_end))
        .route("/s/api/turn/{lease}/abort", post(turn_abort))
        .route("/s/api/mcp", post(guest_mcp))
        .merge(crate::share_guest_api::routes())
        .with_state(state)
}

// ---- pure rules (unit-tested) -------------------------------------------

/// Why a guest tool call was refused before it reached the host's gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestDenial {
    /// The tool is not in `share.guest_tools`.
    NotInAllowlist,
    /// An argument names a protected path (`.bebok`, `.git`, `.env*`, secret).
    ForbiddenPath(String),
}

/// The tool list in force: `share.guest_tools`, or the defaults when empty.
pub fn effective_guest_tools(configured: &[String]) -> Vec<String> {
    let trimmed: Vec<String> = configured
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if trimmed.is_empty() {
        DEFAULT_GUEST_TOOLS.iter().map(|t| t.to_string()).collect()
    } else {
        trimmed
    }
}

/// True for one path component a guest must never touch (shared with the
/// collaboration tools in `bebok-core`).
pub use bebok_core::share::collab::is_forbidden_component;

/// First forbidden path found among the string arguments, if any. Content
/// keys ([`CONTENT_KEYS`]) are not scanned.
pub fn forbidden_path_in(args: &Value) -> Option<String> {
    match args {
        Value::String(s) => s
            .split(['/', '\\'])
            .any(is_forbidden_component)
            .then(|| s.clone()),
        Value::Array(items) => items.iter().find_map(forbidden_path_in),
        Value::Object(map) => map
            .iter()
            .filter(|(k, _)| {
                !CONTENT_KEYS
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(k.as_str()))
            })
            .find_map(|(_, v)| forbidden_path_in(v)),
        _ => None,
    }
}

/// GuestGate, the static part: the name must be on the allowlist (checked
/// before anything is called), and no argument may name a protected path.
/// The host's permission rules and change tracking run afterwards.
pub fn check_guest_tool(allowed: &[String], name: &str, args: &Value) -> Result<(), GuestDenial> {
    if !allowed.iter().any(|t| t == name) {
        return Err(GuestDenial::NotInAllowlist);
    }
    match forbidden_path_in(args) {
        Some(path) => Err(GuestDenial::ForbiddenPath(path)),
        None => Ok(()),
    }
}

/// Session filter for the guest SSE stream: only events of the shared session.
pub fn event_for_session(ev: &Event, session_id: &str) -> bool {
    ev.session_id == session_id
}

/// What a guest's SSE stream carries: the shared session's events, plus file
/// lock changes of the same project (locks are per directory, so a lock taken
/// in another session of the project matters too).
pub fn guest_sees(ev: &Event, session_id: &str, directory: &str) -> bool {
    event_for_session(ev, session_id)
        || (ev.kind == "share.lock.changed" && same_directory(&ev.directory, directory))
}

fn same_directory(a: &str, b: &str) -> bool {
    let norm = |d: &str| {
        let d = d.replace('\\', "/");
        let d = d.trim_end_matches('/').to_string();
        if cfg!(windows) { d.to_lowercase() } else { d }
    };
    norm(a) == norm(b)
}

pub(crate) fn guest_party(guest: &Guest) -> Party {
    Party::guest(&guest.id, &guest.nick)
}

// ---- lease bookkeeping ---------------------------------------------------

/// Release a lease: remove it from the registry, cancel its token and free
/// the host session's turn slot. Exactly one caller wins (the registry
/// removal); the others get `false` and do nothing.
fn release_lease(
    registry: &ShareRegistry,
    session: &SessionState,
    bus: &EventBus,
    lease_id: &str,
    outcome: &str,
) -> bool {
    let Some(lease) = registry.remove_lease(lease_id) else {
        return false;
    };
    lease.cancel.cancel();
    session.end_turn();
    if session.collab_enabled() {
        bebok_core::share::collab::release_turn_locks(bus, session.directory(), &lease.session_id);
        bus.publish(Event::share_presence(
            session.directory(),
            &lease.session_id,
            "turn.ended",
            Some(&lease.guest_id),
            Some(&lease.nick),
        ));
    }
    bus.publish(Event::share_turn(
        "share.turn.ended",
        session.directory(),
        &lease.session_id,
        &lease.id,
        &lease.guest_id,
        &lease.nick,
        Some(outcome),
    ));
    true
}

/// Watch one lease: when its token is cancelled (revoke, downgrade, abort,
/// end, idle timeout) release the turn. Idle leases are cancelled here too.
fn spawn_lease_watch(
    registry: Arc<ShareRegistry>,
    session: Arc<SessionState>,
    bus: EventBus,
    lease: Lease,
) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = lease.cancel.cancelled() => break,
                _ = tokio::time::sleep(LEASE_WATCH_TICK) => {
                    registry.cancel_idle_leases(LEASE_IDLE_TIMEOUT);
                }
            }
        }
        release_lease(&registry, &session, &bus, &lease.id, "cancelled");
    });
}

/// The lease `lease_id` if it belongs to this guest and this session.
fn lease_of(ctx: &GuestCtx, state: &AppState, lease_id: &str) -> Result<Lease, Response> {
    let registry = &manager(state)?.registry;
    registry
        .guest_lease(lease_id, &ctx.guest.id)
        .filter(|l| l.session_id == ctx.invite.session_id)
        .ok_or_else(|| ApiError::conflict("no active turn lease with this id").into_response())
}

/// The working assistant message of a lease, created on first use. The
/// message is written by the guest's LLM, so it carries the guest's author.
async fn ensure_assistant(
    ctx: &GuestCtx,
    state: &AppState,
    lease: &Lease,
) -> Result<usize, Response> {
    if let Some(idx) = lease.assistant_idx {
        return Ok(idx);
    }
    let agent = ctx.session.meta_snapshot().await.agent;
    let mut message = Message::assistant_with(&agent, "");
    message.meta.model = None;
    message.meta.author = Some(MessageAuthor::guest(&ctx.guest.nick));
    let idx = ctx.session.append_message(message).await;
    manager(state)?.registry.set_lease_assistant(&lease.id, idx);
    emit_message(state, ctx, "message.updated", idx).await;
    Ok(idx)
}

async fn emit_message(state: &AppState, ctx: &GuestCtx, kind: &str, idx: usize) {
    bebok_core::agent::observe::emit_part(&state.store.bus(), &ctx.session, kind, idx).await;
}

// ---- landing, invite, join ----------------------------------------------

/// `GET /j/{invite}` — landing page.
pub async fn landing(Path(invite): Path<String>) -> Html<String> {
    // The id lands in HTML and a JS string literal: keep only id characters
    // so a crafted path cannot inject markup or script.
    let invite = sanitize_invite_id(&invite);
    Html(LANDING_HTML.replace("{{INVITE}}", &invite))
}

/// Invite ids are UUIDs; anything else is reduced to `[A-Za-z0-9-]` (max 64).
fn sanitize_invite_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect()
}

/// `GET /s/api/invite/{invite}` — public invite metadata (no token).
pub async fn invite_info(
    State(state): State<AppState>,
    Path(invite): Path<String>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = manager(&state)?;
    let found = manager
        .registry
        .find_invite(&invite)
        .ok_or_else(|| ApiError::not_found("invite not found").into_response())?;
    Ok(Json(serde_json::json!({
        "invite_id": found.id,
        "session_id": found.session_id,
        "role": found.role,
        "expires_at": found.expires_at.to_rfc3339(),
        "require_approval": found.require_approval,
    })))
}

/// `POST /s/api/join` — redeem an invite, get a guest token. With
/// `require_approval` the request waits for the host (`share.join.asked`);
/// reject, timeout or revoke answers 403.
pub async fn join(
    State(state): State<AppState>,
    Json(body): Json<JoinBody>,
) -> Result<Json<serde_json::Value>, Response> {
    let manager = manager(&state)?;
    let invite = manager
        .registry
        .find_invite_by_token(&body.invite)
        .ok_or_else(|| ApiError::not_found("invite not found").into_response())?;
    let bus = state.store.bus();
    if invite.require_approval {
        let (req, rx) = manager
            .registry
            .ask_join(&body.invite, &body.nick)
            .map_err(share_error)?;
        bus.publish(Event::share_join_asked(
            &invite.directory,
            &invite.session_id,
            &req.id,
            &invite.id,
            &req.nick,
        ));
        let outcome = match tokio::time::timeout(JOIN_DECISION_TIMEOUT, rx).await {
            Ok(Ok(true)) => "approved",
            Ok(Ok(false)) => "rejected",
            // The sender was dropped: the invite was revoked while waiting.
            Ok(Err(_)) => "cancelled",
            Err(_) => {
                manager.registry.cancel_join(&req.id);
                "timeout"
            }
        };
        if outcome != "approved" {
            // A host decision already published `share.join.resolved` from
            // the decide route; timeout and cancel are published here.
            if outcome == "timeout" || outcome == "cancelled" {
                bus.publish(Event::share_join_resolved(
                    &invite.directory,
                    &invite.session_id,
                    &req.id,
                    outcome,
                ));
            }
            let why = match outcome {
                "rejected" => "the host rejected this join request",
                "timeout" => "the host did not answer the join request in time",
                _ => "the join request was cancelled",
            };
            return Err(ApiError::forbidden(why).into_response());
        }
    }
    let guest = manager
        .registry
        .add_guest(&body.invite, &body.nick)
        .map_err(share_error)?;
    bus.publish(Event::share_guest_joined(
        &invite.directory,
        &invite.session_id,
        &guest.id,
        &guest.nick,
        &invite.id,
    ));
    if collab_on(&state, &invite.directory).await {
        bus.publish(Event::share_presence(
            &invite.directory,
            &invite.session_id,
            "joined",
            Some(&guest.id),
            Some(&guest.nick),
        ));
    }
    Ok(Json(serde_json::json!({
        "guest_id": guest.id,
        "token": guest.token,
        "nick": guest.nick,
        "role": guest.role,
    })))
}

/// `POST /s/api/leave` — the guest leaves: it is removed from the registry
/// (its leases are cancelled and its `max_guests` slot is freed) and the host
/// gets `share.guest.left`. Without this a guest who left stayed admitted
/// until the invite expired and was counted again on revoke.
pub async fn guest_leave(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Response> {
    let guest = require_guest(&state, &headers)?;
    let manager = manager(&state)?;
    let invite = manager.registry.find_invite(&guest.invite_id);
    let removed = manager.registry.revoke_guest(&guest.id).is_some();
    if removed && let Some(invite) = invite {
        let collab = collab_on(&state, &invite.directory).await;
        announce_guest_left(&state.store.bus(), &invite, &guest, collab);
    }
    Ok(Json(serde_json::json!({ "ok": removed })))
}

/// The session sharing cz. 2 master switch for the project `directory`.
async fn collab_on(state: &AppState, directory: &str) -> bool {
    match state.store.get_or_create_instance(directory).await {
        Ok(instance) => instance.collab_enabled(),
        Err(_) => false,
    }
}

/// A guest is gone (left, dropped, revoked): tell the session
/// (`share.guest.left`); with collaboration on (`collab`) also free its
/// locks and publish `share.presence`.
pub fn announce_guest_left(bus: &EventBus, invite: &Invite, guest: &Guest, collab: bool) {
    if collab {
        bebok_core::share::collab::release_party_locks(
            bus,
            &invite.directory,
            &invite.session_id,
            &guest_party(guest),
        );
    }
    bus.publish(Event::share_guest_left(
        &invite.directory,
        &invite.session_id,
        &guest.id,
    ));
    if collab {
        bus.publish(Event::share_presence(
            &invite.directory,
            &invite.session_id,
            "left",
            Some(&guest.id),
            Some(&guest.nick),
        ));
    }
}

// ---- read-only guest views ----------------------------------------------

/// `GET /s/api/session` — session metadata for a guest.
pub async fn guest_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    let meta = ctx.session.meta_snapshot().await;
    // Collaboration off: only `{enabled: false}`, nothing about the feature.
    let share = ctx.session.share_config();
    let policy = if bebok_core::share::collab::enabled(&share) {
        serde_json::to_value(&share.guest_policy).unwrap_or_default()
    } else {
        serde_json::json!({ "enabled": false })
    };
    let project = std::path::Path::new(ctx.session.directory())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A collaborator sharing this machine (or a mount of it) runs its CLI
    // agent in the host's tree, so it needs the full path; viewers only see
    // the folder name. Collaborators also get the tool allowlist in force,
    // so their agent knows which host tools it may call.
    let directory = (ctx.guest.role == Role::Collaborator).then(|| ctx.session.directory());
    let guest_tools =
        (ctx.guest.role == Role::Collaborator).then(|| effective_guest_tools(&share.guest_tools));
    Ok(Json(serde_json::json!({
        "session_id": ctx.invite.session_id,
        "agent": meta.agent,
        "title": meta.title,
        "project": project,
        "directory": directory,
        "guest_tools": guest_tools,
        "nick": ctx.guest.nick,
        "role": ctx.guest.role,
        "running": ctx.session.is_running(),
        "policy": policy,
    })))
}

/// `GET /s/api/messages` — transcript for a guest.
pub async fn guest_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    let messages = ctx.session.messages_snapshot().await;
    Ok(Json(serde_json::json!({ "messages": messages })))
}

/// `GET /s/api/event` — filtered SSE for a guest (session-scoped events).
pub async fn guest_event(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Response> {
    use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
    use futures::stream;
    let guest = require_guest(&state, &headers)?;
    let invite = guest_invite(&state, &guest)?;
    let scope = (invite.session_id.clone(), invite.directory.clone());
    let rx = state.store.bus().subscribe();
    let stream = stream::unfold((rx, scope), |(mut rx, scope)| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if !guest_sees(&ev, &scope.0, &scope.1) {
                        continue;
                    }
                    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
                    return Some((
                        Ok::<_, std::convert::Infallible>(SseEvent::default().data(data)),
                        (rx, scope),
                    ));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// ---- turn leases ----------------------------------------------------------

/// Viewers cannot run a turn or any guest tool.
fn require_collaborator(guest: &Guest) -> Result<(), Response> {
    if guest.role == Role::Collaborator {
        Ok(())
    } else {
        Err(ApiError::forbidden("viewers cannot run guest turns").into_response())
    }
}

/// `POST /s/api/turn/begin` — claim the host session's turn slot.
/// Busy session -> 409. Viewer -> 403.
pub async fn turn_begin(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    require_collaborator(&ctx.guest)?;
    if !ctx.session.try_begin_turn() {
        return Err(ApiError::conflict("the session is busy with another turn").into_response());
    }
    let manager = manager(&state)?;
    let lease = manager
        .registry
        .insert_lease(&ctx.invite.session_id, &ctx.guest);
    // A revoke may have raced with the claim; undo it if so.
    if manager.registry.find_guest(&ctx.guest.id).is_none() {
        release_lease(
            &manager.registry,
            &ctx.session,
            &state.store.bus(),
            &lease.id,
            "cancelled",
        );
        return Err(ApiError::forbidden("guest access was revoked").into_response());
    }
    let bus = state.store.bus();
    if ctx.session.collab_enabled() {
        bus.publish(Event::share_presence(
            &ctx.invite.directory,
            &ctx.invite.session_id,
            "turn.started",
            Some(&ctx.guest.id),
            Some(&ctx.guest.nick),
        ));
    }
    bus.publish(Event::share_turn(
        "share.turn.started",
        &ctx.invite.directory,
        &ctx.invite.session_id,
        &lease.id,
        &ctx.guest.id,
        &ctx.guest.nick,
        None,
    ));
    spawn_lease_watch(
        manager.registry.clone(),
        ctx.session.clone(),
        bus,
        lease.clone(),
    );
    Ok(Json(serde_json::json!({
        "lease_id": lease.id,
        "session_id": ctx.invite.session_id,
    })))
}

/// `POST /s/api/turn/{lease}/message` — the guest's prompt, as a user message.
pub async fn turn_message(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<TextBody>,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    require_collaborator(&ctx.guest)?;
    lease_of(&ctx, &state, &lease_id)?;
    let text = body.text.trim();
    if text.is_empty() {
        return Err(ApiError::bad_request("message text must not be empty").into_response());
    }
    let mut message = Message::user(text);
    message.meta.author = Some(MessageAuthor::guest(&ctx.guest.nick));
    let idx = ctx.session.append_message(message).await;
    emit_message(&state, &ctx, "message.updated", idx).await;
    Ok(Json(
        serde_json::json!({ "ok": true, "message_index": idx }),
    ))
}

/// `POST /s/api/turn/{lease}/parts` — one streamed chunk of the reply.
pub async fn turn_parts(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<TextBody>,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    require_collaborator(&ctx.guest)?;
    let lease = lease_of(&ctx, &state, &lease_id)?;
    let idx = ensure_assistant(&ctx, &state, &lease).await?;
    if !body.text.is_empty() {
        ctx.session
            .append_to_part(idx, |m| m.append_text(&body.text))
            .await;
        emit_message(&state, &ctx, "message.part.updated", idx).await;
    }
    Ok(Json(
        serde_json::json!({ "ok": true, "message_index": idx }),
    ))
}

/// Shared end/abort tail: append an optional last chunk, persist the reply,
/// then release the lease and the turn slot.
async fn finish_turn(
    state: &AppState,
    ctx: &GuestCtx,
    lease_id: &str,
    text: &str,
    outcome: &str,
) -> Result<Json<serde_json::Value>, Response> {
    let lease = lease_of(ctx, state, lease_id)?;
    let mut message_index = lease.assistant_idx;
    if !text.is_empty() {
        message_index = Some(ensure_assistant(ctx, state, &lease).await?);
        if let Some(idx) = message_index {
            ctx.session
                .append_to_part(idx, |m| m.append_text(text))
                .await;
        }
    }
    if let Some(idx) = message_index {
        ctx.session.persist_message_at(idx).await;
        emit_message(state, ctx, "message.updated", idx).await;
    }
    let manager = manager(state)?;
    release_lease(
        &manager.registry,
        &ctx.session,
        &state.store.bus(),
        lease_id,
        outcome,
    );
    Ok(Json(serde_json::json!({
        "ok": true,
        "outcome": outcome,
        "message_index": message_index,
    })))
}

/// `POST /s/api/turn/{lease}/end` — finish the reply, release the turn.
pub async fn turn_end(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<TextBody>>,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    require_collaborator(&ctx.guest)?;
    let text = body.map(|Json(b)| b.text).unwrap_or_default();
    finish_turn(&state, &ctx, &lease_id, &text, "completed").await
}

/// `POST /s/api/turn/{lease}/abort` — keep what was streamed, release the turn.
pub async fn turn_abort(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    finish_turn(&state, &ctx, &lease_id, "", "aborted").await
}

// ---- GuestGate: guest tool calls -------------------------------------------

/// `POST /s/api/mcp` — run one tool for the guest inside their lease.
///
/// Order: allowlist and forbidden paths (403) before anything is called ->
/// tool must exist (404) -> viewers may not write (403) -> lease (409) ->
/// host permission rules with YOLO ignored, asking the host with the guest's
/// nickname as the label -> change tracking with the guest as author -> run.
pub async fn guest_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<McpBody>,
) -> Result<Json<Value>, Response> {
    let ctx = guest_ctx(&state, &headers).await?;
    let share_cfg = ctx.session.share_config();
    let collab = bebok_core::share::collab::enabled(&share_cfg);
    // Collaboration tools (locks, negotiation, chat note) are not file tools:
    // they run on the guest's behalf in `bebok-core`, inside its lease. With
    // collaboration off they fall through to the allowlist and are refused
    // like any unknown tool.
    if collab && bebok_core::share::collab::is_share_tool(&body.name) {
        if !bebok_core::share::collab::tool_is_read_only(&body.name) {
            require_collaborator(&ctx.guest)?;
        }
        let lease = lease_of(&ctx, &state, &body.lease)?;
        let output = bebok_core::share::collab::run_share_tool(
            &state.store,
            &ctx.session,
            guest_party(&ctx.guest),
            &body.name,
            body.arguments.clone(),
            lease.cancel.clone(),
        )
        .await;
        return Ok(Json(serde_json::json!({
            "content": [{ "type": "text", "text": output.text }],
            "isError": false,
        })));
    }
    let allowed = effective_guest_tools(&share_cfg.guest_tools);
    if let Err(denial) = check_guest_tool(&allowed, &body.name, &body.arguments) {
        let msg = match denial {
            GuestDenial::NotInAllowlist => format!("tool {} is not shared with guests", body.name),
            GuestDenial::ForbiddenPath(p) => format!("path {p} is protected and not shared"),
        };
        return Err(ApiError::forbidden(msg).into_response());
    }
    let inst = state
        .store
        .get_or_create_instance(ctx.session.directory())
        .await
        .map_err(|e| crate::error::err_response(&e))?;
    let tool = inst.tools.get(&body.name).ok_or_else(|| {
        ApiError::not_found("tool is not available in this project").into_response()
    })?;
    if ctx.guest.role == Role::Viewer && !tool.is_read_only_for(&body.arguments) {
        return Err(ApiError::forbidden("viewers cannot change files").into_response());
    }
    let lease = lease_of(&ctx, &state, &body.lease)?;
    let idx = ensure_assistant(&ctx, &state, &lease).await?;

    let bus = state.store.bus();
    let call_id = format!("guest-{}", uuid::Uuid::new_v4());
    let label = format!("guest {}", ctx.guest.nick);
    let gate = GateCtx {
        state: &ctx.session,
        bus: &bus,
        permission: &inst.permission,
        agent_layer: None,
        tools: &inst.tools,
        abort: &lease.cancel,
        agent_name: &label,
        assistant_idx: idx,
    };
    match resolve_permission_with(&gate, &call_id, &body.name, &body.arguments, true).await {
        ToolOutcome::Run => {}
        ToolOutcome::Denied(reason) => {
            return Err(ApiError::forbidden(format!("{}: {reason}", body.name)).into_response());
        }
        ToolOutcome::Aborted => {
            return Err(ApiError::conflict("the turn was cancelled").into_response());
        }
    }

    // File locks + stale-read check: the same gate the host's turns pass.
    let party = guest_party(&ctx.guest);
    if collab
        && let Err(refusal) = bebok_core::share::collab::before_tool(
            &bus,
            &share_cfg,
            ctx.session.directory(),
            &ctx.invite.session_id,
            &party,
            &body.name,
            &body.arguments,
        )
    {
        return Ok(Json(serde_json::json!({
            "content": [{ "type": "text", "text": refusal.to_string() }],
            "isError": true,
        })));
    }

    if bebok_core::change_tracking::is_tracked_tool(&body.name)
        && let Some(path) = body.arguments.get("path").and_then(Value::as_str)
    {
        let tracker = bebok_core::change_tracking::Tracker::new(
            ctx.session.directory(),
            ctx.session.disk_dir(),
        );
        let path = path.to_string();
        // `guest:<nick>`, the same label `share_negotiate` writes.
        let author = party.change_author();
        let snapshot = tokio::task::spawn_blocking(move || {
            tracker.snapshot_before_write_by(&path, author.as_deref())
        })
        .await;
        match snapshot {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!("share: change tracking for {}: {e}", body.name),
            Err(e) => tracing::warn!("share: change tracking task failed: {e}"),
        }
    }

    let output = tool
        .execute(
            bebok_tools::ToolCtx {
                root: ctx.session.directory().into(),
                session_id: ctx.session.id().to_string(),
                abort: lease.cancel.clone(),
            },
            body.arguments.clone(),
        )
        .await;
    if collab {
        bebok_core::share::collab::after_tool(
            &share_cfg,
            ctx.session.directory(),
            &party,
            &body.name,
            &body.arguments,
            !output.text.trim_start().starts_with("error:"),
        );
    }
    Ok(Json(serde_json::json!({
        "content": [{
            "type": "text",
            "text": bebok_core::util::scrub_secrets(&output.text),
        }],
        "isError": false,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use serde_json::json;

    fn defaults() -> Vec<String> {
        effective_guest_tools(&[])
    }

    #[tokio::test]
    async fn landing_strips_markup_from_the_invite_id() {
        let Html(page) = landing(Path("abc\"</script><script>alert(1)//".to_string())).await;
        assert!(!page.contains("<script>alert"));
        assert!(page.contains("const INVITE = \"abcscriptscriptalert1\";"));
        let id = "8c167d71-c57d-438a-b65a-25f46fa54b92";
        let Html(page) = landing(Path(id.to_string())).await;
        assert!(page.contains(&format!("const INVITE = \"{id}\";")));
    }

    #[test]
    fn unlisted_tool_is_refused_before_any_call() {
        assert_eq!(
            check_guest_tool(&defaults(), "bash", &json!({"command": "ls"})),
            Err(GuestDenial::NotInAllowlist)
        );
        assert_eq!(
            check_guest_tool(&defaults(), "ssh", &json!({})),
            Err(GuestDenial::NotInAllowlist)
        );
    }

    #[test]
    fn configured_list_replaces_defaults() {
        let list = effective_guest_tools(&["read_file".into(), "  ".into()]);
        assert_eq!(list, vec!["read_file".to_string()]);
        assert!(check_guest_tool(&list, "grep", &json!({})).is_err());
    }

    #[test]
    fn env_and_protected_paths_are_hard_blocked() {
        for path in [
            ".env",
            "config/.env.local",
            "app/prod.env",
            ".bebok/bebok.db",
            "sub/.git/config",
            ".GIT/HEAD",
            "keys/secrets.json",
            "../.bebok/x",
        ] {
            let args = json!({ "path": path });
            assert!(
                matches!(
                    check_guest_tool(&defaults(), "read_file", &args),
                    Err(GuestDenial::ForbiddenPath(_))
                ),
                "{path} should be blocked"
            );
        }
    }

    #[test]
    fn glob_patterns_naming_protected_files_are_blocked() {
        let args = json!({ "pattern": "**/.env*" });
        assert!(matches!(
            check_guest_tool(&defaults(), "glob", &args),
            Err(GuestDenial::ForbiddenPath(_))
        ));
        let args = json!({ "pattern": "**/*.env" });
        assert!(check_guest_tool(&defaults(), "glob", &args).is_err());
    }

    #[test]
    fn ordinary_paths_and_content_are_allowed() {
        assert!(
            check_guest_tool(&defaults(), "read_file", &json!({"path": "src/main.rs"})).is_ok()
        );
        assert!(
            check_guest_tool(&defaults(), "read_file", &json!({"path": ".github/ci.yml"})).is_ok()
        );
        // Content is data, not a path: a note about .env inside a written file is fine.
        let args = json!({ "path": "notes.md", "content": "copy the .env template" });
        assert!(check_guest_tool(&defaults(), "write_file", &args).is_ok());
    }

    #[test]
    fn sse_filter_drops_foreign_sessions() {
        let mine = Event::new("message.updated", "/p", "s1");
        let other = Event::new("message.updated", "/p", "s2");
        assert!(event_for_session(&mine, "s1"));
        assert!(!event_for_session(&other, "s1"));
    }

    #[test]
    fn viewer_is_not_a_collaborator() {
        let guest = Guest {
            id: "g".into(),
            nick: "Ala".into(),
            token: "t".into(),
            invite_id: "i".into(),
            joined_at: chrono::Utc::now(),
            role: Role::Viewer,
        };
        assert!(require_collaborator(&guest).is_err());
    }

    #[tokio::test]
    async fn guest_router_has_no_engine_routes() {
        use tower::ServiceExt;
        let base =
            std::env::temp_dir().join(format!("bebok-share-router-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let state = AppState {
            store: bebok_core::InstanceStore::with_data_dir(base.join("data")),
            #[cfg(not(target_os = "android"))]
            ptys: Arc::new(bebok_pty::PtyManager::new()),
            debug: Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
            llm_trace: Arc::new(bebok_core::LlmTrace::new(2)),
            remote_extensions: Arc::new(tokio::sync::Mutex::new(Default::default())),
            command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: Arc::new(bebok_core::BatchStore::new()),
        };
        let app = build_share_router(state);
        for (method, uri) in [
            ("GET", "/pty"),
            ("GET", "/fs/list?path=."),
            ("GET", "/session"),
            ("POST", "/config"),
        ] {
            let req = axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        }
    }
}
