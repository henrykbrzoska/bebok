use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use bebok_core::agent::{FLEET_AGENT, FleetContext};
use bebok_core::config::provider_from_model;
use bebok_core::store::SessionState;
use bebok_llm::ProviderKind;

use crate::error::ApiError;
use crate::state::AppState;

/// Why the fleet is (not) usable. First failing check wins, in the order the
/// variants are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FleetReason {
    Ok,
    Subagent,
    NotOrchestrator,
    Cli,
    Disabled,
    NoMembers,
    ToolDisabled,
    ToolMissing,
}

#[derive(Debug, Clone, Serialize)]
pub struct FleetMemberStatus {
    pub name: String,
    pub agent: String,
    pub model: String,
    #[serde(rename = "modelListed")]
    pub model_listed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FleetStatus {
    pub available: bool,
    pub reason: FleetReason,
    pub agent: String,
    pub enabled: bool,
    #[serde(rename = "toolRegistered")]
    pub tool_registered: bool,
    pub members: Vec<FleetMemberStatus>,
    #[serde(rename = "maxConcurrent")]
    pub max_concurrent: usize,
    #[serde(rename = "slotsHeld")]
    pub slots_held: usize,
    pub live: usize,
    pub stale: usize,
    #[serde(rename = "parentRunning")]
    pub parent_running: bool,
    #[serde(rename = "canRevive")]
    pub can_revive: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReviveBody {
    #[serde(default, rename = "switchAgent")]
    pub switch_agent: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FleetRevive {
    #[serde(rename = "toolsRestored")]
    pub tools_restored: bool,
    #[serde(rename = "staleChildren")]
    pub stale_children: usize,
    #[serde(rename = "slotsFreed")]
    pub slots_freed: usize,
    #[serde(rename = "agentSwitched")]
    pub agent_switched: bool,
    pub status: FleetStatus,
}

async fn stale_children(
    store: &bebok_core::InstanceStore,
    session: &SessionState,
) -> (Vec<bebok_core::store::ChildTask>, usize) {
    let mut stale = Vec::new();
    let mut running = 0usize;
    for task in session.child_tasks_snapshot().await {
        let alive = match Uuid::parse_str(&task.child_session_id) {
            Ok(child_id) => match store.open_session(child_id).await {
                Ok(child) => child.is_running(),
                Err(_) => false,
            },
            Err(_) => false,
        };
        if alive {
            running += 1;
        } else {
            stale.push(task);
        }
    }
    (stale, running)
}

async fn compute_status(state: &AppState, id: Uuid) -> Result<FleetStatus, ApiError> {
    let session = state.store.open_session(id).await?;
    let instance = state
        .store
        .get_or_create_instance(session.directory())
        .await?;
    let cfg = instance.config_snapshot();
    let meta = session.meta_snapshot().await;

    let tool_registered = instance.tools.get("fleet").is_some();
    let tool_disabled = instance.tools.is_disabled("fleet");
    let ctx = FleetContext::from_config_and_tools(&cfg, &meta.agent, false, tool_registered);
    let model = bebok_core::store::effective_model(&meta, &instance, &cfg);
    let is_cli = matches!(
        cfg.provider_spec(&provider_from_model(&model))
            .map(|spec| spec.kind),
        Some(ProviderKind::Cli)
    );

    let reason = if meta.subagent {
        FleetReason::Subagent
    } else if meta.agent != FLEET_AGENT {
        FleetReason::NotOrchestrator
    } else if is_cli {
        FleetReason::Cli
    } else if !ctx.enabled {
        FleetReason::Disabled
    } else if ctx.members.is_empty() {
        FleetReason::NoMembers
    } else if tool_disabled {
        FleetReason::ToolDisabled
    } else if !ctx.tool_available {
        FleetReason::ToolMissing
    } else {
        FleetReason::Ok
    };

    let parent_running = session.is_running();
    let live = session.child_tasks_snapshot().await.len();
    let stale = if parent_running {
        0
    } else {
        stale_children(&state.store, &session).await.0.len()
    };
    let slots_held = session.child_slots().running();
    let leaked_slots = !parent_running && slots_held > live.saturating_sub(stale);
    let can_revive = !meta.subagent
        && (stale > 0
            || leaked_slots
            || (reason == FleetReason::ToolMissing && state.store.supports_delegation())
            || (reason == FleetReason::NotOrchestrator && !parent_running));

    let members = ctx
        .members
        .iter()
        .map(|m| {
            let model = m.model.trim();
            FleetMemberStatus {
                name: m.name.clone(),
                agent: m.agent.clone(),
                model: m.model.clone(),
                model_listed: model.is_empty()
                    || model.eq_ignore_ascii_case("heavy")
                    || cfg.is_model_available(model),
            }
        })
        .collect();

    Ok(FleetStatus {
        available: reason == FleetReason::Ok,
        reason,
        agent: meta.agent.clone(),
        enabled: ctx.enabled,
        tool_registered,
        members,
        max_concurrent: cfg.delegation.effective_max_concurrent(),
        slots_held,
        live,
        stale,
        parent_running,
        can_revive,
    })
}

/// `GET /session/{id}/fleet` -> [`FleetStatus`].
pub async fn fleet_status(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<FleetStatus>, ApiError> {
    Ok(Json(compute_status(&state, id).await?))
}

/// `POST /session/{id}/fleet/revive` -> [`FleetRevive`].
pub async fn revive_fleet(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    body: Option<Json<ReviveBody>>,
) -> Result<Json<FleetRevive>, ApiError> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let session = state.store.open_session(id).await?;
    if session.meta_snapshot().await.subagent {
        return Err(ApiError::bad_request(
            "a sub-agent session cannot use the fleet",
        ));
    }

    let instance = state.store.reload_instance(session.directory()).await?;
    let tools_restored = state.store.ensure_delegation_tools(&instance);

    let mut stale_count = 0;
    let mut slots_freed = 0;
    if !session.is_running() {
        let (stale, running) = stale_children(&state.store, &session).await;
        stale_count = stale.len();
        for task in &stale {
            session.abort_child_task(&task.task_id).await;
            session.unregister_child_task(&task.task_id).await;
            if let Ok(child_id) = Uuid::parse_str(&task.child_session_id)
                && let Ok(child) = state.store.open_session(child_id).await
                && child.meta_snapshot().await.task_status.is_none()
            {
                child
                    .set_task_status("aborted", Some("cleaned up by fleet revive"))
                    .await;
            }
        }
        let before = session.child_slots().reconcile(running);
        slots_freed = before.saturating_sub(running);
    }

    let mut agent_switched = false;
    if body.switch_agent && !session.is_running() {
        let current = session.meta_snapshot().await.agent;
        if current != FLEET_AGENT {
            session.set_agent(FLEET_AGENT).await;
            agent_switched = true;
            state.store.bus().publish(
                bebok_core::event::Event::new(
                    "session.updated",
                    session.directory(),
                    &id.to_string(),
                )
                .with_properties(serde_json::json!({
                    "running": session.is_running(),
                    "agent": FLEET_AGENT,
                })),
            );
        }
    }

    let status = compute_status(&state, id).await?;
    let report = FleetRevive {
        tools_restored,
        stale_children: stale_count,
        slots_freed,
        agent_switched,
        status,
    };
    state.store.bus().publish(
        bebok_core::event::Event::new("fleet.revived", session.directory(), &id.to_string())
            .with_properties(serde_json::to_value(&report).unwrap_or_default()),
    );
    Ok(Json(report))
}
