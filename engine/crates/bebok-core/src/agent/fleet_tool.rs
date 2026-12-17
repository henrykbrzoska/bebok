use std::sync::{Arc, Weak};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use bebok_tools::{Tool, ToolCtx, ToolOutput};

use super::delegation::{ChildSpec, delegation_depth, prepare_child, run_child};
use super::images::{AgentImageInput, validate_agent_images};
use super::task_tool::MAX_TASK_DEPTH;
use crate::provider::child_provider_with_catalog;
use crate::store::InstanceStore;

/// The `fleet` tool. One instance is registered per directory `Instance`.
pub struct FleetTool {
    store: Weak<InstanceStore>,
    max_depth: usize,
}

impl FleetTool {
    pub fn new(store: Weak<InstanceStore>) -> Self {
        Self {
            store,
            max_depth: MAX_TASK_DEPTH,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
struct FleetTask {
    prompt: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    member: Option<String>,
    #[serde(default)]
    images: Option<Vec<AgentImageInput>>,
}

#[derive(Debug, Deserialize)]
struct FleetArgs {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    names: Option<Vec<String>>,
    #[serde(default)]
    agents: Option<Vec<String>>,
    #[serde(default)]
    tasks: Option<Vec<FleetTask>>,
    #[serde(default)]
    images: Option<Vec<AgentImageInput>>,
}

struct CleanTask {
    prompt: String,
    agent: Option<String>,
    name: Option<String>,
    member: Option<String>,
    images: Vec<AgentImageInput>,
}

fn clean_tasks(raw: Option<Vec<FleetTask>>) -> Vec<CleanTask> {
    raw.unwrap_or_default()
        .into_iter()
        .filter_map(|t| {
            let prompt = t.prompt.trim().to_string();
            if prompt.is_empty() {
                return None;
            }
            let opt = |v: Option<String>| {
                let s = v.unwrap_or_default().trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            };
            Some(CleanTask {
                prompt,
                agent: opt(t.agent),
                name: opt(t.name),
                member: opt(t.member),
                images: t.images.unwrap_or_default(),
            })
        })
        .collect()
}

fn model_key(m: &str) -> String {
    let s = m.trim();
    let s = s.strip_prefix('~').unwrap_or(s);
    let s = if s.len() >= 6 && s[s.len() - 6..].eq_ignore_ascii_case(":batch") {
        &s[..s.len() - 6]
    } else {
        s
    };
    s.trim().to_ascii_lowercase()
}

fn resolve_hetero_members(
    configured: &[crate::config::FleetMember],
    tasks: &[CleanTask],
) -> Result<Vec<(crate::config::FleetMember, String, Vec<AgentImageInput>)>, String> {
    let mut out = Vec::with_capacity(tasks.len());
    let mut cursor: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut used_models: std::collections::HashSet<String> = std::collections::HashSet::new();
    for t in tasks {
        let matched = t
            .member
            .as_ref()
            .and_then(|m| configured.iter().find(|c| &c.name == m));
        if let Some(want) = t.member.as_ref()
            && matched.is_none()
        {
            let valid: Vec<&str> = configured.iter().map(|m| m.name.as_str()).collect();
            return Err(format!(
                "fleet: unknown member(s) {} (configured: {})",
                want,
                valid.join(", ")
            ));
        }
        let matched = matched.or_else(|| {
            t.name
                .as_ref()
                .and_then(|n| configured.iter().find(|c| &c.name == n))
        });
        let agent = t
            .agent
            .clone()
            .or_else(|| {
                matched
                    .map(|m| m.agent.trim().to_string())
                    .filter(|a| !a.is_empty())
            })
            .unwrap_or_else(|| "code".to_string());
        let matched = matched.and_then(|m| {
            let key = model_key(&m.model);
            if !key.is_empty() && used_models.contains(&key) {
                configured
                    .iter()
                    .find(|c| {
                        c.agent.trim().eq_ignore_ascii_case(&agent)
                            && c.name != m.name
                            && !model_key(&c.model).is_empty()
                            && !used_models.contains(&model_key(&c.model))
                    })
                    .or(Some(m))
            } else {
                Some(m)
            }
        });
        let dealt = if matched.is_none() {
            let pool: Vec<&crate::config::FleetMember> = configured
                .iter()
                .filter(|c| c.agent.trim().eq_ignore_ascii_case(&agent))
                .collect();
            if pool.is_empty() {
                None
            } else {
                let next = cursor.entry(agent.to_lowercase()).or_insert(0);
                let start = *next % pool.len();
                *next += 1;
                let pick = (0..pool.len())
                    .map(|i| pool[(start + i) % pool.len()])
                    .find(|c| {
                        let k = model_key(&c.model);
                        k.is_empty() || !used_models.contains(&k)
                    })
                    .unwrap_or(pool[start]);
                Some(pick)
            }
        } else {
            None
        };
        let member_ref = matched.or(dealt);
        let display = t
            .member
            .clone()
            .or_else(|| t.name.clone())
            .or_else(|| member_ref.map(|m| m.name.clone()))
            .unwrap_or_else(|| agent.clone());
        let model = member_ref.map(|m| m.model.clone()).unwrap_or_default();
        let key = model_key(&model);
        if !key.is_empty() {
            used_models.insert(key);
        }
        out.push((
            crate::config::FleetMember {
                name: display,
                agent,
                model,
            },
            t.prompt.clone(),
            t.images.clone(),
        ));
    }
    Ok(out)
}

fn resolve_fleet_models(
    cfg: &crate::config::ResolvedConfig,
    parent_model: &str,
    members: &[crate::config::FleetMember],
    mut pick: impl FnMut(&str, &[String]) -> Option<String>,
) -> Vec<String> {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(members.len());
    for member in members {
        let agent_name = {
            let a = member.agent.trim();
            if a.is_empty() { "code" } else { a }
        };
        let requested = member.model.trim();
        let model = if requested.is_empty() {
            let chosen = crate::agent::resolve_subagent_model(
                cfg,
                parent_model,
                agent_name,
                |_| String::new(),
                None,
            );
            let candidates = crate::agent::model_policy::subagent_model_candidates(
                cfg, &chosen, agent_name, None,
            );
            fleet_pick_unused(&candidates, &used)
                .or_else(|| pick(agent_name, &candidates))
                .unwrap_or(chosen)
        } else if requested.eq_ignore_ascii_case(crate::agent::model_policy::HEAVY) {
            crate::agent::resolve_subagent_model(
                cfg,
                parent_model,
                agent_name,
                |_| String::new(),
                Some(requested),
            )
        } else if cfg.is_model_available_or_in_fleet(requested) {
            let key = model_key(requested);
            if used.contains(&key) {
                let candidates = crate::agent::model_policy::subagent_model_candidates(
                    cfg,
                    requested,
                    agent_name,
                    Some(requested),
                );
                match fleet_pick_unused(&candidates, &used) {
                    Some(alt) => {
                        tracing::warn!(
                            "fleet member '{}' model '{}' already used by a sibling in this call; using '{}' instead",
                            member.name,
                            requested,
                            alt
                        );
                        alt
                    }
                    None => requested.to_string(),
                }
            } else {
                requested.to_string()
            }
        } else {
            tracing::warn!(
                "fleet member '{}' model '{}' not in providers[].models or fleet roster; picking another fleet model for '{}'",
                member.name,
                requested,
                agent_name
            );
            let chosen = crate::agent::resolve_subagent_model(
                cfg,
                parent_model,
                agent_name,
                |_| String::new(),
                None,
            );
            let candidates = crate::agent::model_policy::subagent_model_candidates(
                cfg,
                &chosen,
                agent_name,
                Some(requested),
            );
            fleet_pick_unused(&candidates, &used)
                .or_else(|| pick(agent_name, &candidates))
                .unwrap_or(chosen)
        };
        let key = model_key(&model);
        if !key.is_empty() {
            used.insert(key);
        }
        out.push(model);
    }
    out
}

fn fleet_pick_unused(
    candidates: &[String],
    used: &std::collections::HashSet<String>,
) -> Option<String> {
    candidates
        .iter()
        .find(|c| !used.contains(&model_key(c)))
        .cloned()
}

fn clean_names(raw: Option<Vec<String>>) -> Vec<String> {
    raw.unwrap_or_default()
        .into_iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

fn clean_agents(raw: Option<Vec<String>>) -> Vec<String> {
    raw.unwrap_or_default()
        .into_iter()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
        .collect()
}

fn select_members(
    configured: &[crate::config::FleetMember],
    wanted_names: &[String],
    wanted_agents: &[String],
) -> Result<Vec<crate::config::FleetMember>, String> {
    if wanted_names.is_empty() && wanted_agents.is_empty() {
        return Ok(configured.to_vec());
    }
    if !wanted_names.is_empty() {
        let mut unknown = Vec::new();
        for w in wanted_names {
            if !configured.iter().any(|m| &m.name == w) {
                unknown.push(w.clone());
            }
        }
        if !unknown.is_empty() {
            let valid: Vec<&str> = configured.iter().map(|m| m.name.as_str()).collect();
            return Err(format!(
                "fleet: unknown member(s) {} (configured: {})",
                unknown.join(", "),
                valid.join(", ")
            ));
        }
    }
    let filtered: Vec<crate::config::FleetMember> = configured
        .iter()
        .filter(|m| {
            (wanted_names.is_empty() || wanted_names.contains(&m.name))
                && (wanted_agents.is_empty()
                    || wanted_agents.contains(&m.agent.trim().to_lowercase()))
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        let configured_list: Vec<String> = configured
            .iter()
            .map(|m| format!("{}({})", m.name, m.agent))
            .collect();
        let agents_match_any = wanted_agents.is_empty()
            || configured
                .iter()
                .any(|m| wanted_agents.contains(&m.agent.trim().to_lowercase()));
        if !wanted_agents.is_empty() && !agents_match_any {
            let mut available: Vec<String> = configured
                .iter()
                .map(|m| m.agent.trim().to_lowercase())
                .filter(|a| !a.is_empty())
                .collect();
            available.sort();
            available.dedup();
            return Err(format!(
                "fleet: no members with agent(s) {} (available agents: {}; members: {})",
                wanted_agents.join(", "),
                if available.is_empty() {
                    "(none)".to_string()
                } else {
                    available.join(", ")
                },
                configured_list.join(", ")
            ));
        }
        return Err(format!(
            "fleet: no members match filters (names=[{}] agents=[{}]; configured: {})",
            wanted_names.join(", "),
            wanted_agents.join(", "),
            configured_list.join(", ")
        ));
    }
    Ok(filtered)
}

struct MemberResult {
    name: String,
    agent: String,
    child_session_id: String,
    ok: bool,
    text: String,
}

#[async_trait]
impl Tool for FleetTool {
    fn name(&self) -> &str {
        "fleet"
    }

    fn description(&self) -> &str {
        "Run one prompt across the configured parallel-fleet members concurrently; each member \
         works in an isolated context and returns only its final answer, combined into per-member \
         sections. Prefer `fleet` over solo `task` calls when the fleet is available (enabled \
         with configured members, as shown in the delegation policy's `Fleet:` line); when the \
         policy says the fleet is NOT available, delegate with `task` calls instead. Members are fixed and \
         user-named — this tool cannot create members or target \
         arbitrary presets or counts. The members configured in this project are listed in the \
         `Fleet:` line of your delegation policy: copy labels from there for `names`, or filter \
         by `agents`. Optional `names` selects by exact member name; optional `agents` selects by \
         agent preset type, case-insensitive (e.g. {\"agents\":[\"ask\"]} runs \
         only ask members); both intersect (AND). An unknown label is an error \
         (`fleet: unknown member(s)`), so never invent one. WARNING: omitting both filters runs \
         EVERY configured member — never do that when the user asked for a specific type or \
         count. \
         If the filtered selection is bigger than the count the user asked for, do NOT broadcast \
         to all of them: use heterogeneous `tasks` with exactly N entries (one per task), \
         dealing each onto a different member/model. Heterogeneous mode: pass `tasks` with per-task \
         prompts for independent tasks, e.g. {\"tasks\": [{\"prompt\": \"research auth\", \
         \"agent\": \"ask\"}, {\"prompt\": \"research db\", \"agent\": \"ask\"}]} — each entry \
         is {prompt (required), agent?, name?, member?, images?} and runs concurrently in its own \
         isolated session; `task.member` must match a configured member name. \
         `task.name` is only the display label of the result section — it does NOT select \
         a member (a `name` equal to a member name is honoured as that member, but prefer \
         an explicit `member`). For N independent tasks of the same type pass N `tasks` \
         entries with that `agent` (no `member`): the engine deals them round-robin onto \
         different members/models, so siblings never share one model when another is \
         configured. A task \
         with `agent` but no `member` is dealt the next roster member of that agent \
         (round-robin: three `ask` tasks run as ask-1, ask-2, ask-1). Use fleet whenever \
         the fleet is configured as \
         described above; otherwise prefer `task` calls. Returns member names; report which ran."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "A complete, standalone instruction broadcast to every selected fleet member (they cannot see this conversation)."
                },
                "names": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Exact configured member names to run (only names the user actually used, never agent types). Empty/omitted = no restriction."
                },
                "agents": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Agent preset types to run, case-insensitive (e.g. [\"ask\"] runs only ask members). Prefer this over `names` when the user asked for a type or a count of a type. Intersects with `names`. Empty/omitted = no restriction (with no `names` either, runs all members)."
                },
                "images": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "media_type": { "type": "string" },
                            "data": { "type": "string" },
                            "name": { "type": "string" }
                        },
                        "required": ["media_type", "data"]
                    },
                    "description": "Optional image attachments broadcast to every selected member (raw base64, max 5, max 5 MB each). Ignored in heterogeneous mode (use per-task images)."
                },
                "tasks": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "prompt": { "type": "string", "description": "Standalone instruction for this task (required, non-empty)." },
                            "agent": { "type": "string", "description": "Agent preset override for this task (e.g. \"ask\")." },
                            "name": { "type": "string", "description": "Display-name override for this task's output section." },
                            "member": { "type": "string", "description": "Configured fleet member name this task targets (must match)." },
                            "images": { "type": "array", "description": "Optional image attachments for this task (raw base64, max 5, max 5 MB each)." }
                        },
                        "required": ["prompt"]
                    },
                    "description": "Heterogeneous mode: per-task prompts run concurrently, each in its own isolated session (e.g. {\"tasks\": [{\"prompt\": \"research auth\", \"agent\": \"ask\"}, {\"prompt\": \"research db\", \"agent\": \"ask\"}]}). When present with at least one non-empty prompt, `tasks` wins over broadcast `prompt`/`names`/`agents`."
                }
            },
            "required": ["prompt"]
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        let args: FleetArgs = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::new(format!("fleet: invalid arguments: {e}"), "fleet"),
        };
        let hetero_tasks = clean_tasks(args.tasks);
        let hetero_mode = !hetero_tasks.is_empty();
        let prompt = args.prompt.trim().to_string();
        if !hetero_mode && prompt.is_empty() {
            return ToolOutput::new("fleet: `prompt` must not be empty", "fleet");
        }

        let Some(store) = self.store.upgrade() else {
            return ToolOutput::new("fleet: engine store is gone", "fleet");
        };
        if delegation_depth(&store, parse_uuid(&ctx.session_id)).await >= self.max_depth {
            return ToolOutput::new(
                format!(
                    "fleet: maximum delegation depth ({}) reached; complete the work directly",
                    self.max_depth
                ),
                "fleet",
            );
        }

        let directory = ctx.root.to_string_lossy().to_string();
        let instance = match store.get_or_create_instance(&directory).await {
            Ok(i) => i,
            Err(e) => return ToolOutput::new(format!("fleet: cannot open instance: {e}"), "fleet"),
        };
        let cfg = instance.config_snapshot();

        if !cfg.is_fleet_enabled() {
            return ToolOutput::new(
                "fleet: fleet is not enabled (set `fleet.enabled` and configure `fleet.members`)",
                "fleet",
            );
        }
        let configured = cfg.fleet_members();
        if configured.is_empty() {
            return ToolOutput::new(
                "fleet: fleet is enabled but no members are configured",
                "fleet",
            );
        }

        let wanted_names = clean_names(args.names);
        let wanted_agents = clean_agents(args.agents);
        let (work, event_props): (
            Vec<(
                crate::config::FleetMember,
                String,
                Vec<crate::session::Part>,
            )>,
            Value,
        ) = if hetero_mode {
            let resolved = match resolve_hetero_members(configured, &hetero_tasks) {
                Ok(w) => w,
                Err(msg) => return ToolOutput::new(msg, "fleet"),
            };
            let count = resolved.len();
            let mut work_items = Vec::with_capacity(count);
            for (m, p, imgs) in resolved {
                let parts = match validate_agent_images(imgs) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::new(format!("fleet: {e}"), "fleet"),
                };
                work_items.push((m, p, parts));
            }
            let task_names: Vec<String> =
                work_items.iter().map(|(m, _, _)| m.name.clone()).collect();
            let props = json!({
                "mode": "heterogeneous",
                "members": task_names.clone(),
                "tasks": task_names,
                "count": count,
            });
            (work_items, props)
        } else {
            let selected: Vec<crate::config::FleetMember> =
                match select_members(configured, &wanted_names, &wanted_agents) {
                    Ok(s) => s,
                    Err(msg) => return ToolOutput::new(msg, "fleet"),
                };
            if selected.is_empty() {
                return ToolOutput::new("fleet: no members selected", "fleet");
            }
            let props = json!({
                "members": selected.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
                "count": selected.len(),
                "names": wanted_names,
                "agents": wanted_agents,
            });
            let broadcast_parts = match validate_agent_images(args.images.unwrap_or_default()) {
                Ok(p) => p,
                Err(e) => return ToolOutput::new(format!("fleet: {e}"), "fleet"),
            };
            let items = selected
                .into_iter()
                .map(|m| (m, prompt.clone(), broadcast_parts.clone()))
                .collect();
            (items, props)
        };
        if work.is_empty() {
            return ToolOutput::new("fleet: no members selected", "fleet");
        }

        let parent = match store.open_session(parse_uuid(&ctx.session_id)).await {
            Ok(p) => p,
            Err(_) => {
                return ToolOutput::new("fleet: parent session not found", "fleet");
            }
        };

        let bus = store.bus();
        bus.publish(
            crate::event::Event::new("fleet.started", &directory, &ctx.session_id)
                .with_properties(event_props),
        );

        let parent_model = crate::store::parent_model_for_delegation(
            &parent.meta_snapshot().await,
            &instance,
            &cfg,
        );
        let members_only: Vec<crate::config::FleetMember> =
            work.iter().map(|(m, _, _)| m.clone()).collect();
        let effective_models =
            resolve_fleet_models(&cfg, &parent_model, &members_only, |agent, cands| {
                parent.pick_subagent_model(agent, cands)
            });

        let futures: Vec<_> = work
            .iter()
            .zip(effective_models.iter())
            .map(|((member, task_prompt, images), model)| {
                run_member(
                    &store,
                    &instance,
                    &parent,
                    &cfg,
                    member,
                    model,
                    task_prompt,
                    images.clone(),
                    &ctx,
                )
            })
            .collect();
        let results: Vec<MemberResult> = futures::future::join_all(futures).await;
        render_results(&results)
    }
}

fn render_results(results: &[MemberResult]) -> ToolOutput {
    let succeeded = results.iter().filter(|r| r.ok).count();
    if succeeded == 0 {
        let details: Vec<String> = results
            .iter()
            .map(|r| format!("{}: {}", r.name, r.text))
            .collect();
        return ToolOutput::new(
            format!(
                "fleet: all {} member(s) failed:\n{}",
                results.len(),
                details.join("\n")
            ),
            "fleet",
        );
    }

    let mut sections = Vec::with_capacity(results.len());
    let mut structured = Vec::with_capacity(results.len());
    for r in results {
        let header = if r.ok {
            format!("# {} ({})", r.name, r.agent)
        } else {
            format!("# {} ({}) [failed]", r.name, r.agent)
        };
        sections.push(format!("{header}:\n{}", r.text));
        structured.push(json!({
            "name": r.name,
            "agent": r.agent,
            "childSessionID": r.child_session_id,
            "ok": r.ok,
        }));
    }
    let mut out = ToolOutput::new(sections.join("\n\n---\n\n"), "fleet");
    out.structured = Some(json!({ "members": structured }));
    out
}

#[allow(clippy::too_many_arguments)]
async fn run_member(
    store: &Arc<InstanceStore>,
    instance: &Arc<crate::store::Instance>,
    parent: &Arc<crate::store::SessionState>,
    cfg: &crate::config::ResolvedConfig,
    member: &crate::config::FleetMember,
    model: &str,
    prompt: &str,
    images: Vec<crate::session::Part>,
    ctx: &ToolCtx,
) -> MemberResult {
    let member_name = member.name.trim();
    let display = if member_name.is_empty() {
        member.agent.clone()
    } else {
        member_name.to_string()
    };

    let agent_name = member.agent.trim();
    let agent_name = if agent_name.is_empty() {
        "code"
    } else {
        agent_name
    };
    let mut agent = instance.resolve_agent(agent_name);

    let model = model.to_string();

    assemble_prompt(instance, &mut agent, cfg);

    let provider = match child_provider_with_catalog(
        cfg,
        &model,
        &instance.root,
        Some(&agent.name),
        Some(&instance.agents.read().unwrap()),
    ) {
        Ok(p) => p,
        Err(e) => {
            return MemberResult {
                name: display,
                agent: agent_name.to_string(),
                child_session_id: String::new(),
                ok: false,
                text: format!("cannot build provider for '{model}': {e}"),
            };
        }
    };

    let name = parent
        .allocate_child_name(
            if member_name.is_empty() {
                None
            } else {
                Some(member_name)
            },
            &agent.name,
        )
        .await;

    let spec = ChildSpec {
        store: store.clone(),
        instance: instance.clone(),
        parent: parent.clone(),
        agent,
        agent_name: agent_name.to_string(),
        model,
        provider,
        name: name.clone(),
        prompt: prompt.to_string(),
        images,
        parent_abort: ctx.abort.clone(),
        parent_session_id: ctx.session_id.clone(),
        directory: parent.directory().to_string(),
        max_concurrent: cfg.delegation.effective_max_concurrent(),
        background: false,
        origin: "fleet",
        sampling: super::task_tool::resolve_subagent_sampling(cfg, agent_name, None),
    };
    let prepared = match prepare_child(spec).await {
        Ok(p) => p,
        Err(e) => {
            return MemberResult {
                name,
                agent: agent_name.to_string(),
                child_session_id: String::new(),
                ok: false,
                text: e,
            };
        }
    };
    let outcome = run_child(prepared).await;
    let child_session_id = outcome.child_session_id.clone();
    match outcome.status.as_str() {
        "aborted" => MemberResult {
            name,
            agent: agent_name.to_string(),
            child_session_id,
            ok: false,
            text: "[aborted] sub-task was cancelled".to_string(),
        },
        "error" => MemberResult {
            name,
            agent: agent_name.to_string(),
            child_session_id,
            ok: false,
            text: format!("subtask failed: {}", outcome.error.unwrap_or_default()),
        },
        _ if outcome.text.trim().is_empty() => MemberResult {
            name,
            agent: agent_name.to_string(),
            child_session_id,
            ok: false,
            text: "sub-agent produced no output".to_string(),
        },
        _ => MemberResult {
            name,
            agent: agent_name.to_string(),
            child_session_id,
            ok: true,
            text: outcome.text,
        },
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
    use super::*;
    use crate::config::FleetMember;

    fn members() -> Vec<FleetMember> {
        vec![
            FleetMember {
                name: "1".into(),
                agent: "ask".into(),
                model: String::new(),
            },
            FleetMember {
                name: "2".into(),
                agent: "ask".into(),
                model: String::new(),
            },
            FleetMember {
                name: "3".into(),
                agent: "code".into(),
                model: String::new(),
            },
            FleetMember {
                name: "4".into(),
                agent: "code".into(),
                model: String::new(),
            },
        ]
    }

    fn names(v: &[FleetMember]) -> Vec<String> {
        v.iter().map(|m| m.name.clone()).collect()
    }

    #[test]
    fn both_filters_intersect() {
        let n = clean_names(Some(vec!["1".into(), "3".into()]));
        let a = clean_agents(Some(vec!["ask".into()]));
        let out = select_members(&members(), &n, &a).unwrap();
        assert_eq!(names(&out), vec!["1"]);
    }

    #[test]
    fn unknown_names_hard_error() {
        let n = clean_names(Some(vec!["nope".into()]));
        let err = select_members(&members(), &n, &[]).unwrap_err();
        assert!(err.contains("unknown member(s)"), "{err}");
    }

    #[test]
    fn hetero_deserialize_and_resolve() {
        let args: FleetArgs = serde_json::from_value(json!({
            "prompt": "",
            "tasks": [
                {"prompt": "research auth", "agent": "ask"},
                {"prompt": "research db", "agent": "ask", "name": " db-task "}
            ],
        }))
        .unwrap();
        let cleaned = clean_tasks(args.tasks);
        assert_eq!(cleaned.len(), 2);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].0.agent, "ask");
        assert_eq!(resolved[0].0.name, "1");
        assert_eq!(resolved[0].1, "research auth");
        assert_eq!(resolved[1].0.agent, "ask");
        assert_eq!(resolved[1].0.name, "db-task");
        assert_eq!(resolved[1].1, "research db");
    }

    #[test]
    fn hetero_member_match_uses_config_agent_and_name() {
        let raw = Some(vec![FleetTask {
            prompt: " do thing ".into(),
            agent: None,
            name: None,
            member: Some("3".into()),
            images: None,
        }]);
        let cleaned = clean_tasks(raw);
        assert_eq!(cleaned.len(), 1);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        assert_eq!(resolved[0].0.name, "3");
        assert_eq!(resolved[0].0.agent, "code");
        assert_eq!(resolved[0].1, "do thing");
    }

    #[test]
    fn hetero_member_match_carries_over_the_configured_model() {
        let configured = vec![FleetMember {
            name: "gpu".into(),
            agent: "code".into(),
            model: "openai/gpt-5.4".into(),
        }];
        let raw = Some(vec![FleetTask {
            prompt: "do thing".into(),
            agent: None,
            name: None,
            member: Some("gpu".into()),
            images: None,
        }]);
        let cleaned = clean_tasks(raw);
        let resolved = resolve_hetero_members(&configured, &cleaned).unwrap();
        assert_eq!(resolved[0].0.name, "gpu");
        assert_eq!(resolved[0].0.agent, "code");
        assert_eq!(resolved[0].0.model, "openai/gpt-5.4");
    }

    #[test]
    fn hetero_task_agent_overrides_member_agent() {
        let raw = Some(vec![FleetTask {
            prompt: "x".into(),
            agent: Some("ask".into()),
            name: None,
            member: Some("3".into()),
            images: None,
        }]);
        let cleaned = clean_tasks(raw);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        assert_eq!(resolved[0].0.agent, "ask");
        assert_eq!(resolved[0].0.name, "3");
    }

    #[test]
    fn hetero_empty_prompts_fall_back_to_broadcast() {
        let raw = Some(vec![
            FleetTask {
                prompt: "   ".into(),
                agent: Some("ask".into()),
                name: None,
                member: None,
                images: None,
            },
            FleetTask {
                prompt: String::new(),
                agent: None,
                name: None,
                member: None,
                images: None,
            },
        ]);
        let cleaned = clean_tasks(raw);
        assert!(cleaned.is_empty());
        assert!(clean_tasks(None).is_empty());
        assert!(clean_tasks(Some(vec![])).is_empty());
    }

    #[test]
    fn hetero_unknown_member_error_lists_valid() {
        let raw = Some(vec![FleetTask {
            prompt: "x".into(),
            agent: None,
            name: None,
            member: Some("nope".into()),
            images: None,
        }]);
        let cleaned = clean_tasks(raw);
        assert_eq!(cleaned.len(), 1);
        let err = resolve_hetero_members(&members(), &cleaned).unwrap_err();
        assert!(err.contains("unknown member(s) nope"), "{err}");
        assert!(err.contains("1, 2, 3, 4"), "{err}");
    }

    #[test]
    fn hetero_round_robin_spreads_tasks_across_agent_roster() {
        let raw = Some(vec![
            FleetTask {
                prompt: "a1".into(),
                agent: Some("ask".into()),
                name: None,
                member: None,
                images: None,
            },
            FleetTask {
                prompt: "a2".into(),
                agent: Some("ask".into()),
                name: None,
                member: None,
                images: None,
            },
            FleetTask {
                prompt: "a3".into(),
                agent: Some("ask".into()),
                name: None,
                member: None,
                images: None,
            },
            FleetTask {
                prompt: "c1".into(),
                agent: Some("code".into()),
                name: None,
                member: None,
                images: None,
            },
            FleetTask {
                prompt: "c2".into(),
                agent: Some("code".into()),
                name: None,
                member: None,
                images: None,
            },
            FleetTask {
                prompt: "c3".into(),
                agent: Some("code".into()),
                name: None,
                member: None,
                images: None,
            },
        ]);
        let cleaned = clean_tasks(raw);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        let names: Vec<&str> = resolved.iter().map(|(m, _, _)| m.name.as_str()).collect();
        assert_eq!(names, vec!["1", "2", "1", "3", "4", "3"]);
        assert_eq!(resolved[0].0.model, String::new());
        let raw = Some(vec![
            FleetTask {
                prompt: "x".into(),
                agent: Some("ask".into()),
                name: None,
                member: Some("2".into()),
                images: None,
            },
            FleetTask {
                prompt: "y".into(),
                agent: Some("ask".into()),
                name: None,
                member: None,
                images: None,
            },
        ]);
        let cleaned = clean_tasks(raw);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        assert_eq!(resolved[0].0.name, "2");
        assert_eq!(resolved[1].0.name, "1");
    }

    fn cfg_with(members: Vec<FleetMember>) -> crate::config::ResolvedConfig {
        use bebok_llm::ProviderSpec;
        let spec = |name: &str, models: &[&str]| ProviderSpec {
            name: name.to_string(),
            kind: bebok_llm::ProviderKind::Openai,
            models: models.iter().map(|m| m.to_string()).collect(),
            ..Default::default()
        };
        let mut cfg = crate::config::ResolvedConfig {
            model: "openai/o3".to_string(),
            providers: vec![
                spec("openai", &["o3", "o4"]),
                spec("deepseek", &["deepseek-flash"]),
                spec("x", &["parent"]),
            ],
            ..Default::default()
        };
        cfg.fleet.enabled = true;
        cfg.fleet.members = members;
        cfg
    }

    fn member(name: &str, agent: &str, model: &str) -> FleetMember {
        FleetMember {
            name: name.into(),
            agent: agent.into(),
            model: model.into(),
        }
    }

    #[test]
    fn fleet_models_unavailable_member_model_does_not_collapse_to_first() {
        let cfg = cfg_with(vec![
            member("code-1", "code", "openai/o3"),
            member("code-2", "code", "deepseek/deepseek-v4-flash"),
            member("code-3", "code", "openai/o4"),
        ]);
        let work = vec![
            member("code-1", "code", "openai/o3"),
            member("code-2", "code", "deepseek/deepseek-v4-flash"),
        ];
        let models = resolve_fleet_models(&cfg, "x/parent", &work, |_, c| c.first().cloned());
        assert_eq!(models[0], "openai/o3");
        assert_ne!(
            models[1], models[0],
            "siblings must not share a model: {models:?}"
        );
        assert_eq!(models[1], "deepseek/deepseek-v4-flash");
    }

    #[test]
    fn fleet_models_model_outside_roster_and_providers_falls_back_without_collapse() {
        let cfg = cfg_with(vec![
            member("code-1", "code", "openai/o3"),
            member("code-3", "code", "openai/o4"),
        ]);
        let work = vec![
            member("code-1", "code", "openai/o3"),
            member("code-2", "code", "deepseek/deepseek-v4-flash"),
        ];
        let models = resolve_fleet_models(&cfg, "x/parent", &work, |_, c| c.first().cloned());
        assert_eq!(models[0], "openai/o3");
        assert_ne!(
            models[1], models[0],
            "siblings must not share a model: {models:?}"
        );
        assert_eq!(models[1], "openai/o4");
    }

    #[test]
    fn fleet_models_duplicate_explicit_model_is_deduped() {
        let cfg = cfg_with(vec![
            member("code-1", "code", "openai/o3"),
            member("code-2", "code", "openai/o3"),
            member("code-3", "code", "openai/o4"),
        ]);
        let work = vec![
            member("code-1", "code", "openai/o3"),
            member("code-2", "code", "openai/o3"),
        ];
        let models = resolve_fleet_models(&cfg, "x/parent", &work, |_, c| c.first().cloned());
        assert_eq!(models, vec!["openai/o3", "openai/o4"]);
    }

    #[test]
    fn fleet_models_rostered_model_missing_from_providers_is_kept() {
        let cfg = cfg_with(vec![member("code-9", "code", "deepseek/deepseek-v4-flash")]);
        assert!(!cfg.is_model_available("deepseek/deepseek-v4-flash"));
        assert!(cfg.is_model_available_or_in_fleet("deepseek/deepseek-v4-flash"));
        let work = vec![member("code-9", "code", "deepseek/deepseek-v4-flash")];
        let models = resolve_fleet_models(&cfg, "x/parent", &work, |_, c| c.first().cloned());
        assert_eq!(models, vec!["deepseek/deepseek-v4-flash"]);
    }

    #[test]
    fn hetero_name_matching_member_counts_as_member() {
        let raw = Some(vec![FleetTask {
            prompt: "x".into(),
            agent: None,
            name: Some("3".into()),
            member: None,
            images: None,
        }]);
        let cleaned = clean_tasks(raw);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        assert_eq!(resolved[0].0.name, "3");
        assert_eq!(resolved[0].0.agent, "code");
    }

    #[test]
    fn hetero_repeated_explicit_member_deals_onwards_to_other_model() {
        let configured = vec![
            member("code-1", "code", "openai/o3"),
            member("code-2", "code", "openai/o4"),
        ];
        let raw = Some(vec![
            FleetTask {
                prompt: "a".into(),
                agent: None,
                name: None,
                member: Some("code-1".into()),
                images: None,
            },
            FleetTask {
                prompt: "b".into(),
                agent: None,
                name: None,
                member: Some("code-1".into()),
                images: None,
            },
        ]);
        let cleaned = clean_tasks(raw);
        let resolved = resolve_hetero_members(&configured, &cleaned).unwrap();
        assert_eq!(resolved[0].0.model, "openai/o3");
        assert_eq!(resolved[1].0.model, "openai/o4");
        assert_ne!(resolved[0].0.model, resolved[1].0.model);
    }

    #[test]
    fn hetero_images_preserved_through_clean_and_resolve() {
        let raw = Some(vec![FleetTask {
            prompt: "look".into(),
            agent: None,
            name: None,
            member: None,
            images: Some(vec![crate::agent::images::AgentImageInput {
                media_type: "image/png".into(),
                data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=".into(),
                name: None,
            }]),
        }]);
        let cleaned = clean_tasks(raw);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].images.len(), 1);
        let resolved = resolve_hetero_members(&members(), &cleaned).unwrap();
        assert_eq!(resolved[0].2.len(), 1);
        let parts = crate::agent::images::validate_agent_images(resolved[0].2.clone()).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(matches!(parts[0], crate::session::Part::Image { .. }));
    }
}
