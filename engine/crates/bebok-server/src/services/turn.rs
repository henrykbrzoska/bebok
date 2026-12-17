use std::sync::Arc;

use axum::Json;
use axum::http::StatusCode;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use bebok_core::agent::TurnRunner;
use bebok_core::config::provider_from_model;
use bebok_core::error::CoreError;
use bebok_core::store::SessionState;
use bebok_llm::ProviderKind;

use super::provider_factory::{ProviderCtx, build_provider_for};
use crate::error::ApiError;
use crate::routes::session::PromptBody;
use crate::state::AppState;

struct TurnSlot {
    session: Arc<SessionState>,
    armed: bool,
}

impl TurnSlot {
    fn new(session: Arc<SessionState>) -> Option<Self> {
        if session.try_begin_turn() {
            Some(Self {
                session,
                armed: true,
            })
        } else {
            None
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TurnSlot {
    fn drop(&mut self) {
        if self.armed {
            self.session.end_turn();
        }
    }
}

struct ReleaseOnDrop {
    session: Arc<SessionState>,
    active: bool,
}

impl ReleaseOnDrop {
    fn new(session: Arc<SessionState>) -> Self {
        Self {
            session,
            active: true,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if self.active {
            self.session.end_turn();
        }
    }
}

/// Orchestrate one prompt turn; returns the `202 running` payload.
pub async fn prompt_turn(
    state: &AppState,
    id: Uuid,
    body: PromptBody,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    if body.images.is_empty() && body.files.is_empty() {
        let running = state.store.open_session(id).await.map_err(ApiError::from)?;
        if running.inject_cli_message(&body.message) {
            let idx = running
                .append_user_message(&body.message)
                .await
                .map_err(ApiError::from)?;
            return Ok((
                StatusCode::ACCEPTED,
                Json(serde_json::json!({
                    "sessionID": id.to_string(),
                    "messageIndex": idx,
                    "status": "injected",
                })),
            ));
        }
        if running.push_steer(&body.message) {
            return Ok((
                StatusCode::ACCEPTED,
                Json(serde_json::json!({
                    "sessionID": id.to_string(),
                    "status": "injected",
                })),
            ));
        }
    }
    let image_parts = validate_images(body.images)?;
    let mut attachment_parts = image_parts.clone();
    attachment_parts.extend(
        bebok_core::agent::validate_files_async(body.files)
            .await
            .map_err(|e| ApiError::bad_request(e.to_string()))?,
    );
    let session = state.store.open_session(id).await.map_err(ApiError::from)?;

    let mut slot = TurnSlot::new(session.clone())
        .ok_or_else(|| ApiError::conflict("session busy: a turn is already running"))?;

    let instance = state
        .store
        .get_or_create_instance(session.directory())
        .await
        .map_err(ApiError::from)?;
    let cfg = instance.config_snapshot();
    let meta = session.meta_snapshot().await;

    if let Some(agent) = body.agent.as_deref().filter(|a| !a.trim().is_empty())
        && agent != meta.agent
    {
        session.set_agent(agent).await;
    }
    let effective_agent = body
        .agent
        .as_deref()
        .filter(|a| !a.trim().is_empty())
        .unwrap_or(&meta.agent);

    let mut agent = instance.resolve_agent(effective_agent);
    let prompt_model = body
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    if let Some(m) = prompt_model
        && meta.model.as_deref() != Some(m)
    {
        session.set_model(Some(m)).await;
    }
    let model = prompt_model.map(str::to_string).unwrap_or_else(|| {
        agent
            .model
            .clone()
            .or_else(|| meta.model.clone())
            .unwrap_or_else(|| cfg.model_for(&agent.name))
    });

    if !image_parts.is_empty() && !bebok_core::agent::model_supports_images(&model) {
        return Err(ApiError::bad_request(format!(
            "model '{model}' does not support image input: remove the attachment or switch to a vision-capable model"
        )));
    }

    if bebok_llm::is_batch_model(&model) {
        session
            .append_user_message_with_attachments(&body.message, attachment_parts)
            .await
            .map_err(ApiError::from)?;
        if session.set_title_if_empty(&body.message).await {
            session.touch().await;
        }
        let batch_id = super::batch::submit_batch_job(
            state,
            session.directory(),
            id,
            &model,
            vec![crate::routes::batch::BatchItemRequest {
                messages: vec![serde_json::json!({
                    "role": "user",
                    "content": body.message,
                })],
            }],
        )
        .await?;
        let marker_idx = session
            .append_assistant_text(
                effective_agent,
                &model,
                &format!(
                    "Sent as batch job {batch_id} — track progress and read the result in the Batch panel (batch.completed will arrive when the provider finishes)."
                ),
            )
            .await;
        session.touch().await;
        let bus = state.store.bus();
        bus.publish(
            bebok_core::event::Event::new("message.updated", session.directory(), &id.to_string())
                .with_properties(serde_json::json!({ "index": marker_idx })),
        );
        return Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({
                "sessionID": id.to_string(),
                "status": "batch",
                "batchID": batch_id,
            })),
        ));
    }

    let hook = match cfg
        .provider_spec(&provider_from_model(&model))
        .map(|spec| spec.kind)
    {
        Some(ProviderKind::Cli) => crate::routes::cli_hook::issue_hook_env(&id.to_string()),
        _ => None,
    };
    let hook_token = hook.as_ref().map(|(token, _)| token.clone());
    if let Some(tok) = hook_token.as_deref() {
        bebok_core::TurnTokenStore::global().set_active(tok, true);
    }
    let provider_ctx = match hook {
        Some((_, env)) => ProviderCtx::root(&instance.root).with_hook_env(env),
        None => ProviderCtx::root(&instance.root),
    };
    let cli_sink: bebok_cli_agents::CliSessionSink =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let is_cli = matches!(
        cfg.provider_spec(&provider_from_model(&model))
            .map(|spec| spec.kind),
        Some(ProviderKind::Cli)
    );
    let provider_ctx = if is_cli {
        provider_ctx
            .with_session_sink(cli_sink.clone())
            .with_input_slot(session.cli_input_slot())
            .with_cli_allow_write(agent.cli_allow_write())
            .with_cli_pool_session(id.to_string())
    } else {
        provider_ctx
    };
    let mut provider = build_provider_for(&cfg, &model, &provider_ctx).map_err(ApiError::from)?;

    assemble_prompt(&instance, &mut agent, &cfg, provider.transport());

    let images_attached = !image_parts.is_empty();

    let user_idx = session
        .append_user_message_with_attachments(&body.message, attachment_parts)
        .await
        .map_err(ApiError::from)?;
    if session.set_title_if_empty(&body.message).await {
        session.touch().await;
    }

    let system_hash = bebok_core::provider::system_hash(&agent.prompt);
    if is_cli {
        let messages = session.messages_snapshot().await;
        let hint = bebok_core::provider::cli_resume_hint(
            session.cli_session().await.as_ref(),
            &provider_from_model(&model),
            &model,
            &system_hash,
            &messages,
        );
        if hint.is_some() {
            let resumed_ctx = provider_ctx.clone().with_resume(hint);
            provider = build_provider_for(&cfg, &model, &resumed_ctx).map_err(ApiError::from)?;
        }
    }

    let bus = state.store.bus();
    let abort = CancellationToken::new();
    session.set_abort(abort.clone()).await;

    bus.publish(
        bebok_core::event::Event::new("session.updated", session.directory(), &id.to_string())
            .with_properties(serde_json::json!({ "running": true })),
    );

    slot.disarm();

    let task_state = session.clone();
    let store = state.store.clone();
    tokio::spawn(async move {
        let _guard = task_state.turn.lock().await;

        // Safety net: if run_turn panics the turn slot is still released.
        let mut release = ReleaseOnDrop::new(task_state.clone());
        let provider_name = provider_from_model(&model);
        let turn_model = model.clone();
        let result = TurnRunner::new(
            task_state.clone(),
            agent,
            instance.tools.clone(),
            provider,
            instance.permission.clone(),
            store.bus(),
            abort.clone(),
            model.clone(),
        )
        .run()
        .await;

        if is_cli {
            let report = cli_sink.lock().ok().and_then(|mut slot| slot.take());
            let record = match (&result, abort.is_cancelled(), report) {
                (
                    Ok(()),
                    false,
                    Some(bebok_cli_agents::CliSessionReport {
                        key: Some(key),
                        profile_hash,
                    }),
                ) => Some(bebok_core::session::CliSessionMeta {
                    key,
                    provider: provider_name.clone(),
                    model: turn_model.clone(),
                    system_hash: system_hash.clone(),
                    msg_index: task_state.messages_snapshot().await.len(),
                    profile_hash: profile_hash.unwrap_or_default(),
                }),
                _ => None,
            };
            task_state.set_cli_session(record).await;
        }

        release.disarm();
        task_state.clear_abort().await;
        task_state.end_turn();
        if task_state.collab_enabled() {
            bebok_core::share::collab::release_turn_locks(
                &bus,
                task_state.directory(),
                &id.to_string(),
            );
        }
        if let Some(token) = &hook_token {
            bebok_core::TurnTokenStore::global().set_active(token, false);
            crate::routes::cli_hook::revoke_hook_token(token);
        }
        bus.publish(
            bebok_core::event::Event::new(
                "session.updated",
                task_state.directory(),
                &id.to_string(),
            )
            .with_properties(serde_json::json!({
                "running": false,
                "aborted": abort.is_cancelled(),
            })),
        );

        if let Err(e) = result {
            if abort.is_cancelled() {
                tracing::info!("turn aborted for session {id}: {e}");
            } else {
                tracing::error!("turn failed for session {id}: {e}");
                let surfaced = if images_attached {
                    format!(
                        "{e} — the user message included image attachments; model '{model}' \
                         may not support image input. Retry without the attachment or switch \
                         to a vision-capable model."
                    )
                } else {
                    format!("{e}")
                };
                bus.publish(
                    bebok_core::event::Event::new(
                        "session.updated",
                        task_state.directory(),
                        &id.to_string(),
                    )
                    .with_properties(serde_json::json!({ "error": surfaced })),
                );
            }
        }
        let _ = store;
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "sessionID": id.to_string(),
            "messageIndex": user_idx,
            "status": "running",
        })),
    ))
}

fn assemble_prompt(
    instance: &bebok_core::Instance,
    agent: &mut bebok_core::agent::Agent,
    cfg: &bebok_core::config::ResolvedConfig,
    transport: bebok_llm::Transport,
) {
    let is_cli_without_bebok = matches!(
        transport,
        bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            ..
        }
    );
    let is_cli = transport.is_cli();
    let cli_delegates =
        bebok_core::agent::request::DELEGATING_AGENTS.contains(&agent.name.as_str());
    if is_cli && !cli_delegates {
        agent.prompt = bebok_core::agent::preset::strip_delegation_for_cli(&agent.prompt);
    }

    agent.prompt =
        bebok_core::agent::qualify_tool_refs(&agent.prompt, &instance.tools.names(), transport);

    {
        let mut discovered = bebok_core::skills::discover(&instance.root);
        bebok_core::skills::apply_toggles(&mut discovered, Some(&cfg.skills));
        let instructions = bebok_core::skills::assemble_prompt(&discovered);
        if !instructions.is_empty() {
            agent.prompt = format!("{}\n\n{instructions}", agent.prompt);
        }
    }

    let notes = instance.take_context_notes();
    if !notes.is_empty() {
        let mut block = "Recent environment changes during this conversation:\n".to_string();
        for note in &notes {
            block.push_str(&format!("- {note}\n"));
        }
        agent.prompt = format!("{}\n\n{block}", agent.prompt);
    }

    if !is_cli_without_bebok {
        agent.prompt = format!(
            "{}\n\n{}",
            agent.prompt,
            bebok_core::agent::host_os_note_for_transport(transport)
        );
    }

    if !is_cli_without_bebok
        && let Some(section) =
            bebok_core::agent::verification_section_for_transport(cfg, agent, transport)
    {
        tracing::debug!(
            agent = %agent.name,
            mode = cfg.frontend_verify().as_str(),
            "verification capabilities section added to the system prompt"
        );
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }

    if let Some(section) = bebok_core::agent::computer_use_section(cfg) {
        tracing::debug!(
            max_steps = cfg.computer_use.max_steps,
            "computer use section added to the system prompt"
        );
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }

    if let Some(section) = bebok_core::agent::build_test_section(cfg) {
        tracing::debug!(
            mode = cfg.build_test_mode().as_str(),
            "build & test policy section added to the system prompt"
        );
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }

    if !is_cli_without_bebok
        && let Some(section) =
            bebok_core::agent::code_map_section_for_transport(&instance.root, cfg, transport)
    {
        tracing::debug!("code map section added to the system prompt");
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }

    if !is_cli_without_bebok
        && let Some(section) =
            bebok_core::agent::code_graph_section_for_transport(&instance.root, cfg, transport)
    {
        tracing::debug!("code graph section added to the system prompt");
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }

    if is_cli
        && !transport.bebok_tools()
        && !bebok_core::agent::request::DELEGATING_AGENTS.contains(&agent.name.as_str())
    {
        return;
    }
    let fleet = bebok_core::agent::FleetContext::from_config_and_tools(
        cfg,
        &agent.name,
        false,
        instance.tools.get("fleet").is_some(),
    );
    if let Some(policy) = bebok_core::agent::delegation_policy_note(&cfg.delegation, &fleet) {
        let policy =
            bebok_core::agent::qualify_tool_refs(&policy, &instance.tools.names(), transport);
        let policy = if is_cli_without_bebok
            && bebok_core::agent::request::DELEGATING_AGENTS.contains(&agent.name.as_str())
        {
            format!(
                "{policy}\n\nThe MCP bridge is not mounted for this CLI, so `task`/`fleet` calls go through the hook channel: run `echo '{{\"name\":\"fleet\",\"arguments\":{{...}}}}' | bebok-server cli-hook delegate` (the hook environment provides BEBOK_HOOK_URL/BEBOK_HOOK_TOKEN)."
            )
        } else {
            policy
        };
        agent.prompt = format!("{}\n\n{policy}", agent.prompt);
    }
}

#[allow(dead_code)]
fn _keep_core_error(_: &CoreError) {}

/// Image limits live in `bebok_core::agent::images` (single source of truth,
/// shared with the `task`/`fleet` tools); this module only adapts them to
pub fn validate_images(
    images: Vec<crate::routes::session::ImageInput>,
) -> Result<Vec<bebok_core::session::Part>, ApiError> {
    let adapted = images
        .into_iter()
        .map(|img| bebok_core::agent::images::AgentImageInput {
            media_type: img.media_type,
            data: img.data,
            name: img.name,
        })
        .collect();
    bebok_core::agent::images::validate_agent_images(adapted).map_err(ApiError::bad_request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn assembled_prompt_carries_the_configured_fleet_roster() {
        let base = std::env::temp_dir().join(format!("bebok-fleet-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = bebok_core::InstanceStore::with_data_dir(base.join("data"));
        bebok_core::config::store::write_delta_at(
            &store.config_db_path(),
            bebok_core::config::GLOBAL_SCOPE,
            &serde_json::from_str::<serde_json::Value>(r#"{
                 "delegation": { "mode": "auto" },
                 "fleet": { "enabled": true, "members": [
                     { "name": "ask-openai-gpt-4.1-nano", "agent": "ask", "model": "openai/gpt-4.1-nano" },
                     { "name": "code-openrouter-glm-5.3-flash", "agent": "code", "model": "openrouter/z-ai/glm-5.3-flash" }
                 ]}
               }"#).unwrap(),
        )
        .unwrap();
        let dir = project.to_string_lossy().to_string();
        let instance = store.get_or_create_instance(&dir).await.unwrap();
        let cfg = instance.config_snapshot();

        let mut orchestrator = bebok_core::agent::Agent::orchestrator();
        assemble_prompt(
            &instance,
            &mut orchestrator,
            &cfg,
            bebok_llm::Transport::Http,
        );
        let prompt = orchestrator.prompt.clone();
        assert!(prompt.contains("## Delegation (fleet only,"), "{prompt}");
        assert!(prompt.contains("Fleet: enabled here with"), "{prompt}");
        assert!(
            prompt
                .contains("- `ask-openai-gpt-4.1-nano` - agent `ask`, model `openai/gpt-4.1-nano`"),
            "{prompt}"
        );
        assert!(
            prompt.contains("- `code-openrouter-glm-5.3-flash`"),
            "{prompt}"
        );
        assert!(prompt.contains("ONLY through `fleet`"), "{prompt}");

        let mut solo = bebok_core::agent::Agent::orchestrator();
        assemble_prompt(&instance, &mut solo, &cfg, bebok_llm::Transport::Http);
        assert!(
            solo.prompt.contains("Fleet: enabled here with"),
            "{}",
            solo.prompt
        );
        assert!(
            solo.prompt.contains("ONLY through `fleet`"),
            "{}",
            solo.prompt
        );

        let mut code = bebok_core::agent::Agent::code();
        assemble_prompt(&instance, &mut code, &cfg, bebok_llm::Transport::Http);
        assert!(
            !code.prompt.contains("## Delegation"),
            "code must not get the fleet policy section"
        );

        let cli = bebok_llm::Transport::AgenticCli {
            bebok_tools: true,
            native_tools: true,
            mcp_name_prefix: "mcp__bebok__",
        };
        let mut bridged = bebok_core::agent::Agent::orchestrator();
        assemble_prompt(&instance, &mut bridged, &cfg, cli);
        assert!(bridged.prompt.contains("Fleet: enabled here with"));
        assert!(bridged.prompt.contains("ONLY through `mcp__bebok__fleet`"));
        assert!(
            !bridged
                .prompt
                .contains(bebok_core::agent::preset::CLI_SOLO_NOTE)
        );

        let solo_cli = bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            native_tools: true,
            mcp_name_prefix: "mcp__bebok__",
        };
        let mut alone = bebok_core::agent::Agent::orchestrator();
        assemble_prompt(&instance, &mut alone, &cfg, solo_cli);
        assert!(
            alone.prompt.contains("## Delegation (fleet only,"),
            "{}",
            alone.prompt
        );
        assert!(
            alone.prompt.contains("Fleet: enabled here with"),
            "{}",
            alone.prompt
        );
        assert!(
            alone.prompt.contains("bebok-server cli-hook delegate"),
            "{}",
            alone.prompt
        );

        let mut code_cli = bebok_core::agent::Agent::code();
        assemble_prompt(&instance, &mut code_cli, &cfg, solo_cli);
        assert!(
            !code_cli.prompt.contains("## Delegation"),
            "code must not get the fleet policy section"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn assembled_prompt_section_order() {
        let base = std::env::temp_dir().join(format!("bebok-order-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = bebok_core::InstanceStore::with_data_dir(base.join("data"));
        bebok_core::config::store::write_delta_at(
            &store.config_db_path(),
            &bebok_core::config::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(
                r#"{
                 "verify": { "frontend": "auto", "buildTest": "auto" },
                 "fleet": { "enabled": true, "members": [
                     { "name": "ask-a", "agent": "ask", "model": "openai/gpt-4.1-nano" }
                 ]}
               }"#,
            )
            .unwrap(),
        )
        .unwrap();
        let dir = project.to_string_lossy().to_string();
        let instance = store.get_or_create_instance(&dir).await.unwrap();
        let cfg = instance.config_snapshot();

        let mut orchestrator = bebok_core::agent::Agent::orchestrator();
        assemble_prompt(
            &instance,
            &mut orchestrator,
            &cfg,
            bebok_llm::Transport::Http,
        );
        let prompt = orchestrator.prompt.clone();

        let host = prompt.find("Host OS: ").expect("Host OS note");
        let verification = prompt
            .find("Verification capabilities")
            .expect("verification section");
        let build_test = prompt
            .find("Build & test policy")
            .expect("build & test section");
        let delegation = prompt.find("## Delegation").expect("delegation note");
        assert!(
            host < verification,
            "Host OS must precede Verification capabilities"
        );
        assert!(
            verification < build_test,
            "Verification capabilities must precede Build & test policy"
        );
        assert!(
            build_test < delegation,
            "Build & test policy must precede Delegation"
        );
        assert!(
            !prompt.contains("Code navigation"),
            "Code navigation is appended by apply_request_hook, not assemble_prompt"
        );
        assert_eq!(prompt.matches("Host OS: ").count(), 1, "one Host OS note");
        assert_eq!(
            prompt.matches("Verification capabilities").count(),
            1,
            "one verification section"
        );
        assert_eq!(
            prompt.matches("Build & test policy").count(),
            1,
            "one build & test section"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn assembled_prompt_carries_skills_for_cli_without_bebok_tools() {
        let base = std::env::temp_dir().join(format!("bebok-skills-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        let skill_dir = project.join(".bebok").join("skill").join("demo");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo\n---\nUse the demo workflow: read, then edit.\n",
        )
        .unwrap();
        let store = bebok_core::InstanceStore::with_data_dir(base.join("data"));
        bebok_core::config::store::write_delta_at(
            &store.config_db_path(),
            &bebok_core::config::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{"skills": {"demo": true}}"#).unwrap(),
        )
        .unwrap();
        let dir = project.to_string_lossy().to_string();
        let instance = store.get_or_create_instance(&dir).await.unwrap();
        let cfg = instance.config_snapshot();

        let solo_cli = bebok_llm::Transport::AgenticCli {
            bebok_tools: false,
            native_tools: true,
            mcp_name_prefix: "mcp__bebok__",
        };
        let mut code = bebok_core::agent::Agent::code();
        assemble_prompt(&instance, &mut code, &cfg, solo_cli);
        assert!(
            code.prompt.contains("demo workflow"),
            "enabled skill must reach agent.prompt for CLI without bebok_tools: {}",
            code.prompt
        );

        bebok_core::config::store::write_delta_at(
            &store.config_db_path(),
            &bebok_core::config::project_scope(&project),
            &serde_json::from_str::<serde_json::Value>(r#"{"skills": {"demo": false}}"#).unwrap(),
        )
        .unwrap();
        let instance = store.reload_instance(&dir).await.unwrap();
        let cfg = instance.config_snapshot();
        let mut code = bebok_core::agent::Agent::code();
        assemble_prompt(
            &instance,
            &mut code,
            &cfg,
            bebok_llm::Transport::AgenticCli {
                bebok_tools: false,
                native_tools: true,
                mcp_name_prefix: "mcp__bebok__",
            },
        );
        assert!(
            !code.prompt.contains("demo workflow"),
            "disabled skill must not reach agent.prompt: {}",
            code.prompt
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
