use std::sync::{Arc, Weak};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use bebok_tools::{Tool, ToolCtx, ToolOutput};

use super::delegation::{ChildSpec, delegation_depth, prepare_child, run_child};
use super::images::{AgentImageInput, validate_agent_images};
use crate::config::ResolvedConfig;
use crate::provider::child_provider_with_catalog;
use crate::store::InstanceStore;

/// Maximum sub-agent nesting depth (a sub-agent delegating further counts as
/// depth 2, etc.). Guards against runaway recursive delegation.
pub const MAX_TASK_DEPTH: usize = 3;

/// The `task` tool. One instance is registered per directory `Instance`.
pub struct TaskTool {
    store: Weak<InstanceStore>,
    max_depth: usize,
}

impl TaskTool {
    pub fn new(store: Weak<InstanceStore>) -> Self {
        Self {
            store,
            max_depth: MAX_TASK_DEPTH,
        }
    }
}

#[derive(Debug, Deserialize)]
struct TaskArgs {
    prompt: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    sampling: Option<SamplingArgs>,
    #[serde(default)]
    name: Option<String>,
    images: Option<Vec<AgentImageInput>>,
    #[serde(default)]
    background: bool,
}

#[derive(Debug, Default, Deserialize)]
struct SamplingArgs {
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    top_p: Option<f32>,
    #[serde(default)]
    frequency_penalty: Option<f32>,
    #[serde(default)]
    presence_penalty: Option<f32>,
    #[serde(default)]
    seed: Option<i64>,
    #[serde(default)]
    top_k: Option<u32>,
}

impl SamplingArgs {
    fn is_empty(&self) -> bool {
        self.temperature.is_none()
            && self.top_p.is_none()
            && self.frequency_penalty.is_none()
            && self.presence_penalty.is_none()
            && self.seed.is_none()
            && self.top_k.is_none()
    }

    fn into_sampling(self) -> bebok_llm::Sampling {
        bebok_llm::Sampling {
            temperature: self.temperature,
            top_p: self.top_p,
            frequency_penalty: self.frequency_penalty,
            presence_penalty: self.presence_penalty,
            seed: self.seed,
            top_k: self.top_k,
        }
    }
}

/// Resolve the effective sampling for a sub-agent: hardcoded per-agent
/// default → global `sampling` config → `sampling.<agent>` config →
pub fn resolve_subagent_sampling(
    cfg: &ResolvedConfig,
    agent_name: &str,
    call_override: Option<bebok_llm::Sampling>,
) -> bebok_llm::Sampling {
    let base = cfg.sampling_for(agent_name);
    match call_override {
        Some(o) => base.merge(o),
        None => base,
    }
}

#[async_trait]
impl Tool for TaskTool {
    fn name(&self) -> &str {
        "task"
    }

    fn description(&self) -> &str {
        "Delegate a self-contained subtask to a sub-agent. The sub-agent runs in \
         an isolated context with its own transcript and returns only its final \
         answer. Use for independent subtasks (e.g. research with `ask`, planning \
         with `plan`, or a focused edit with `code`); sequence dependent work \
         yourself. Provide a complete, standalone `prompt` — the sub-agent cannot \
         see this conversation. Optional `images` forwards parent images the \
         sub-agent needs (raw base64, max 5). Set `background: true` to spawn the \
         sub-agent and return at once with its `taskID` (spawn several in one turn \
         for parallel work, then `task_wait` for the results; `task_status` shows \
         live progress, `task_cancel` stops one)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "A complete, standalone instruction for the sub-agent (it cannot see the parent conversation)."
                },
                "agent": {
                    "type": "string",
                    "description": "Agent preset to run (e.g. plan, code, debug, ask). Defaults to code."
                },
                "model": {
                    "type": "string",
                    "description": "Optional model override for the sub-agent: \"heavy\" = your own (parent) model for a demanding part (large refactor, architecture, multi-file debugging). Omit for the configured model (`models.<agent>` when set, else the parent's model)."
                },
                "sampling": {
                    "type": "object",
                    "properties": {
                        "temperature": { "type": "number", "description": "Sampling temperature 0-2. Raise for exploration/architecture, lower (0.1-0.2) for repetitive mechanical work." },
                        "top_p": { "type": "number", "description": "Nucleus sampling 0-1." },
                        "frequency_penalty": { "type": "number", "description": "Frequency penalty -2-2." },
                        "presence_penalty": { "type": "number", "description": "Presence penalty -2-2." },
                        "seed": { "type": "integer", "description": "Deterministic seed." },
                        "top_k": { "type": "integer", "description": "Top-k (Anthropic only)." }
                    },
                    "description": "Optional sampling override for the sub-agent. Unset fields fall back to sampling.<agent> / global sampling config, then the per-agent default."
                },
                "name": {
                    "type": "string",
                    "description": "Short kebab-case name for this subtask (e.g. auth-flow-audit). Engine guarantees uniqueness within the session; if omitted or taken the engine assigns <agent>-<n>."
                },
                "background": {
                    "type": "boolean",
                    "description": "true: return immediately with the taskID and let the sub-agent run in the background (collect with task_wait). false (default): block until it finishes and return its report."
                },
                "images": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "media_type": { "type": "string", "description": "Image MIME type (image/png, image/jpeg, image/webp, image/gif)." },
                            "data": { "type": "string", "description": "Raw base64 payload (data: URL prefix also accepted)." },
                            "name": { "type": "string", "description": "Optional file name." }
                        },
                        "required": ["media_type", "data"]
                    },
                    "description": "Optional image attachments forwarded to the sub-agent (raw base64, max 5, max 5 MB each)."
                }
            },
            "required": ["prompt"]
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        let args: TaskArgs = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::new(format!("task: invalid arguments: {e}"), "task"),
        };
        let prompt = args.prompt.trim().to_string();
        if prompt.is_empty() {
            return ToolOutput::new("task: `prompt` must not be empty", "task");
        }
        let image_parts = match validate_agent_images(args.images.unwrap_or_default()) {
            Ok(p) => p,
            Err(e) => return ToolOutput::new(format!("task: {e}"), "task"),
        };

        let Some(store) = self.store.upgrade() else {
            return ToolOutput::new("task: engine store is gone", "task");
        };

        let parent_uuid = parse_uuid(&ctx.session_id);
        if delegation_depth(&store, parent_uuid).await >= self.max_depth {
            return ToolOutput::new(
                format!(
                    "task: maximum delegation depth ({}) reached; complete the work directly",
                    self.max_depth
                ),
                "task",
            );
        }

        let directory = ctx.root.to_string_lossy().to_string();
        let instance = match store.get_or_create_instance(&directory).await {
            Ok(i) => i,
            Err(e) => return ToolOutput::new(format!("task: cannot open instance: {e}"), "task"),
        };

        let agent_name = args
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .unwrap_or("code")
            .to_string();
        let mut agent = instance.resolve_agent(&agent_name);
        let cfg = instance.config_snapshot();

        let parent = match store.open_session(parent_uuid).await {
            Ok(p) => p,
            Err(_) => {
                return ToolOutput::new("task: parent session not found", "task");
            }
        };

        let parent_model = crate::store::parent_model_for_delegation(
            &parent.meta_snapshot().await,
            &instance,
            &cfg,
        );
        if let Some(dup) = parent.find_live_child_by_prompt(&prompt, &agent_name).await {
            return ToolOutput::new(
                format!(
                    "task: a {} child task already covers this (name `{}` taskID `{}` status `{}`); collect it with `task_wait` instead of spawning a duplicate",
                    dup.agent, dup.name, dup.task_id, dup.status,
                ),
                "task",
            );
        }
        if let Some(req) = args
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !req.eq_ignore_ascii_case(crate::agent::model_policy::HEAVY)
            && cfg.is_fleet_enabled()
            && !cfg.fleet_members().is_empty()
            && cfg.is_model_available(req)
            && !cfg.is_model_in_fleet(req)
        {
            let roster = cfg
                .fleet_members()
                .iter()
                .map(|m| m.model.clone())
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            return ToolOutput::new(
                format!(
                    "task: model '{req}' is not in the fleet roster [{}]; use one of the fleet models or omit `model` (fleet fallback). Fleet members: {}",
                    roster,
                    cfg.fleet_members()
                        .iter()
                        .map(|m| format!("{}({}/{})", m.name, m.agent, m.model))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "task",
            );
        }
        let model = crate::agent::resolve_subagent_model(
            &cfg,
            &parent_model,
            &agent_name,
            |a| cfg.model_for(a),
            args.model.as_deref(),
        );
        let candidates = crate::agent::model_policy::subagent_model_candidates(
            &cfg,
            &model,
            &agent_name,
            args.model.as_deref(),
        );
        let model = parent
            .pick_subagent_model(&agent_name, &candidates)
            .unwrap_or(model);
        let call_sampling = args.sampling.map(|s| {
            if s.is_empty() {
                bebok_llm::Sampling::default()
            } else {
                s.into_sampling()
            }
        });
        let sampling = resolve_subagent_sampling(&cfg, &agent_name, call_sampling);

        assemble_prompt(&instance, &mut agent, &cfg);

        let provider = match child_provider_with_catalog(
            &cfg,
            &model,
            &instance.root,
            Some(&agent_name),
            Some(&instance.agents.read().unwrap()),
        ) {
            Ok(p) => p,
            Err(e) => {
                return ToolOutput::new(
                    format!("task: cannot build provider for '{model}': {e}"),
                    "task",
                );
            }
        };

        let name = parent
            .allocate_child_name(args.name.as_deref(), &agent.name)
            .await;

        let spec = ChildSpec {
            store: store.clone(),
            instance: instance.clone(),
            parent: parent.clone(),
            agent,
            agent_name: agent_name.clone(),
            model: model.clone(),
            provider,
            name: name.clone(),
            prompt,
            images: image_parts,
            parent_abort: ctx.abort.clone(),
            parent_session_id: ctx.session_id.clone(),
            directory,
            max_concurrent: cfg.delegation.effective_max_concurrent(),
            background: args.background,
            origin: "task",
            sampling,
        };

        let prepared = match prepare_child(spec).await {
            Ok(p) => p,
            Err(e) => return ToolOutput::new(format!("task: {e}"), "task"),
        };
        let task_id = prepared.info.task_id.clone();
        let child_session_id = prepared.info.child_session_id.clone();
        let queued = prepared.info.status == "queued";

        if args.background {
            let keep_store: Arc<InstanceStore> = store.clone();
            tokio::spawn(async move {
                let _ = run_child(prepared).await;
                drop(keep_store);
            });
            let status = if queued { "queued" } else { "running" };
            let mut out = ToolOutput::new(
                format!(
                    "task [{agent_name}] '{name}' spawned in the background (taskID={task_id}, \
                     status={status}). Call `task_wait` to collect its result; `task_status` \
                     shows progress."
                ),
                format!("task: {name}"),
            );
            out.structured = Some(json!({
                "taskID": task_id,
                "name": name,
                "agent": agent_name,
                "model": model,
                "childSessionID": child_session_id,
                "background": true,
                "status": status,
            }));
            return out;
        }

        let outcome = run_child(prepared).await;

        if outcome.status == "aborted" {
            return ToolOutput::new(
                format!(
                    "task [{agent_name}] (taskID={task_id}): sub-task was cancelled by the user. \
                     The entire orchestrator turn has been aborted — what would you like to do next?"
                ),
                format!("task: {name}"),
            );
        }
        if outcome.status == "error" {
            return ToolOutput::new(
                format!(
                    "task [{agent_name}] (taskID={task_id}): subtask failed: {}",
                    outcome.error.unwrap_or_default()
                ),
                format!("task: {name}"),
            );
        }

        let structured = json!({
            "taskID": task_id,
            "name": name,
            "agent": agent_name,
            "model": model,
            "childSessionID": child_session_id,
            "tokens": { "input": outcome.input_tokens, "output": outcome.output_tokens },
        });
        if outcome.text.trim().is_empty() {
            let mut out = ToolOutput::new(
                format!("task [{agent_name}] (taskID={task_id}): sub-agent produced no output"),
                format!("task: {name}"),
            );
            out.structured = Some(structured);
            return out;
        }
        let mut out = ToolOutput::new(outcome.text, format!("task: {name}"));
        out.structured = Some(structured);
        out
    }
}

fn parse_uuid(s: &str) -> uuid::Uuid {
    uuid::Uuid::parse_str(s).unwrap_or_else(|_| uuid::Uuid::nil())
}

fn assemble_prompt(
    instance: &crate::store::Instance,
    agent: &mut super::preset::Agent,
    cfg: &crate::config::ResolvedConfig,
) {
    let mut discovered = crate::skills::discover(&instance.root);
    crate::skills::apply_toggles(&mut discovered, Some(&cfg.skills));
    let instructions = crate::skills::assemble_prompt(&discovered);
    if !instructions.is_empty() {
        agent.prompt = format!("{}\n\n{instructions}", agent.prompt);
    }

    agent.prompt = format!("{}\n\n{}", agent.prompt, super::prompt_env::host_os_note());
    if let Some(section) = super::verify_prompt::verification_section(cfg, agent) {
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }
    if let Some(section) = super::computer_prompt::computer_use_section(cfg) {
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }
    if let Some(section) = super::build_test_prompt::build_test_section(cfg) {
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }
    if let Some(section) = super::code_map_prompt::code_map_section(&instance.root, cfg) {
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }
    if let Some(section) = super::code_graph_prompt::code_graph_section(&instance.root, cfg) {
        agent.prompt = format!("{}\n\n{section}", agent.prompt);
    }
    agent.prompt = format!(
        "{}\n\n{}",
        agent.prompt,
        super::delegation_policy::subagent_note()
    );
}

#[cfg(test)]
mod tests {
    use crate::agent::images::{AgentImageInput, fixtures::PNG_1X1, validate_agent_images};

    #[test]
    fn task_images_validated_not_appended_raw() {
        let many: Vec<AgentImageInput> = (0..6)
            .map(|_| AgentImageInput {
                media_type: "image/png".into(),
                data: PNG_1X1.into(),
                name: None,
            })
            .collect();
        let err = validate_agent_images(many).unwrap_err();
        assert!(err.contains("max 5 images"), "{err}");
        let bad = vec![AgentImageInput {
            media_type: "image/tiff".into(),
            data: PNG_1X1.into(),
            name: None,
        }];
        let err = validate_agent_images(bad).unwrap_err();
        assert!(err.contains("unsupported image media_type"), "{err}");
    }
}
