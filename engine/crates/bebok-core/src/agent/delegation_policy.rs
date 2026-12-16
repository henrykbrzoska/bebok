use crate::config::{DelegationConfig, ResolvedConfig};

/// The only preset that carries the `fleet` tool: `agent/request.rs` withholds
/// the fan-out tool from every other agent (and from every sub-agent). The
pub const FLEET_AGENT: &str = "orchestrator";

/// How many member rows the `Fleet:` line lists before it summarises the rest.
pub const MAX_FLEET_ROSTER: usize = 20;

/// One configured fleet member as the prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetMemberInfo {
    pub name: String,
    pub agent: String,
    pub model: String,
}

/// The fleet as it exists *right now* for the agent the prompt is built for,
/// plus whether THIS prompt asked for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetContext {
    pub tool_available: bool,
    pub is_orchestrator: bool,
    pub enabled: bool,
    pub members: Vec<FleetMemberInfo>,
    pub requested: bool,
}

impl FleetContext {
    pub fn from_config(cfg: &ResolvedConfig, agent_name: &str, fleet_requested: bool) -> Self {
        Self::from_config_and_tools(cfg, agent_name, fleet_requested, true)
    }

    pub fn from_config_and_tools(
        cfg: &ResolvedConfig,
        agent_name: &str,
        fleet_requested: bool,
        registry_has_fleet: bool,
    ) -> Self {
        Self {
            tool_available: agent_name == FLEET_AGENT && registry_has_fleet,
            is_orchestrator: agent_name == FLEET_AGENT,
            enabled: cfg.is_fleet_enabled(),
            members: cfg
                .fleet_members()
                .iter()
                .map(|m| FleetMemberInfo {
                    name: m.name.clone(),
                    agent: m.agent.clone(),
                    model: m.model.clone(),
                })
                .collect(),
            requested: fleet_requested,
        }
    }

    pub fn is_usable(&self) -> bool {
        self.tool_available && self.enabled && !self.members.is_empty()
    }

    pub fn is_active(&self) -> bool {
        self.is_usable()
    }

    fn note(&self) -> String {
        let registry_gap = self.is_orchestrator && self.enabled && !self.members.is_empty();
        if !(self.tool_available || registry_gap) {
            return String::new();
        }
        if !self.is_usable() {
            let why = if !self.tool_available {
                if self.enabled && !self.members.is_empty() {
                    "the `fleet` tool is not registered in this session's tool list \
                     (external harness or unshared store) — the roster below is what the \
                     config declares, but a `fleet` call would fail; work the subtasks \
                     yourself or via `task` calls instead"
                } else {
                    "this agent does not carry the `fleet` tool"
                }
            } else if !self.enabled {
                "`fleet.enabled` is false"
            } else {
                "`fleet.members` is empty"
            };
            return format!(
                "Fleet: NOT available in this project ({why}), so a `fleet` call \
                 would only return an error. Fall back to sequential or parallel `task` calls \
                 with `background: true` - never skip the work because the fleet is missing.\n"
            );
        }
        let mut note = format!(
            "Fleet: enabled here with {} configured member(s). `fleet` runs ONLY these labelled \
             members (it cannot create members, presets or counts), and this roster is \
             authoritative - it is this project's current config:\n",
            self.members.len()
        );
        for m in self.members.iter().take(MAX_FLEET_ROSTER) {
            let mut line = format!("- `{}`", m.name);
            if !m.agent.is_empty() {
                line.push_str(&format!(" - agent `{}`", m.agent));
            }
            if !m.model.is_empty() {
                line.push_str(&format!(", model `{}`", m.model));
            }
            note.push_str(&line);
            note.push('\n');
        }
        if self.members.len() > MAX_FLEET_ROSTER {
            note.push_str(&format!(
                "- ... and {} more member(s), same rules\n",
                self.members.len() - MAX_FLEET_ROSTER
            ));
        }
        note.push_str(
            "Copy labels from this list into `names` (a label outside it fails with `fleet: \
             unknown member(s)`); `agents` selects by agent type; `names` + `agents` intersect \
             (AND). Broadcast `prompt` sends one instruction to every selected member, \
             heterogeneous `tasks` runs different prompts concurrently - each in its own \
             isolated session. With both filters omitted EVERY one of the members above runs.\n",
        );
        note.push_str(
            "The fleet is available for this project, so prefer `fleet` for independent \
             parallel subtasks and use heterogeneous `tasks` when the \
             subtasks differ. Only fall back to `task` calls when the subtasks are sequential \
             (B needs A's output), when the fleet is unavailable, or when \
             no configured member fits the work.\n\
             For N independent tasks of the same type pass N heterogeneous `tasks` entries \
             with that `agent` (no `member` needed): the engine deals them round-robin onto \
             different members/models, so siblings never share one model when another is \
             configured — do NOT trim an oversized broadcast selection with solo `task` calls. \
             `name` is only a task's display label; `member` is the field that selects a \
             roster member (a `name` equal to a member name is honoured as that member, but \
             prefer an explicit `member`).\n",
        );
        note
    }
}

/// Short delegation note for the orchestrator: the fleet roster, the spawn
/// rule (members from the fleet list only), the concurrency cap, and the
pub fn delegation_policy_note(cfg: &DelegationConfig, fleet: &FleetContext) -> Option<String> {
    if !fleet.tool_available {
        let registry_gap = fleet.is_orchestrator && fleet.enabled && !fleet.members.is_empty();
        if !registry_gap {
            return None;
        }
    }
    let max = cfg.effective_max_concurrent();
    Some(format!(
        "## Delegation (fleet only, max {max} parallel)\n\
         You are the MAIN THREAD: you own the conversation with the user, and you supervise \
         sub-agents that do the hands-on work.\n\
         - Spawn work ONLY through `fleet`, choosing members by `names` from the roster \
         below. A name outside the roster fails — never invent member names, never pick a \
         preset or model directly.\n\
         - At most {max} sub-agents run at once; extra ones queue automatically.\n\
         - Supervise with `task_status` (what each child is doing), `task_wait` (collect \
         results; never end your turn with children still running), `task_cancel` \
         (stop a child that loops or wanders, then re-delegate with a tighter brief) and \
         `task_report` (read what a child actually did — work log, changed files, last output — \
         especially after a cancel, since an aborted child reports no text).\n\
         {supervision}\
         {fleet_line}",
        supervision = supervision_note(),
        fleet_line = fleet.note(),
    ))
}

fn supervision_note() -> String {
    "- Supervision cadence: keep children on-task with a bounded `task_wait` (60-150s) -> \
     `task_status` -> act loop; never block forever on one wait.\n\
     - Watch the flags: `task_status` marks a live child as looping (same tool/args again \
     and again) or wandering (tool calls drifting outside its brief); judge by agent type — \
     a `code` child repeating the same edit is looping, an `ask` child touching files is \
     wandering.\n\
     - Call it to order: `task_cancel` the flagged child with reason `looping` or \
     `wandering`, then `task_report` on that child to read its work log, changed files and \
     last output, then immediately re-task the same part with a tighter brief (narrower \
     file ownership, explicit stop condition) that builds on the partial work instead of \
     repeating it.\n\
     - Escalate: if the re-tasked child is flagged again, do not spawn a third time — \
     finish that part yourself.\n"
        .to_string()
}

/// Short note appended to every sub-agent's prompt so it behaves like a
/// worker: complete its own brief, respect the ownership boundaries it was
pub fn subagent_note() -> &'static str {
    "## Sub-agent (you are NOT the main thread)\n\
     This conversation is one delegated part of a larger task: a coordinating agent spawned you, \
     the user is not talking to you directly, and you have no delegation tools (`task`, `fleet`, \
     `task_status`, `task_wait`, `task_cancel` and `task_report` are absent from your tool list by \
     design). Do exactly the brief you were given, stay within the files/areas it assigns to you, \
     do not delegate further (do the work directly, including any workspace inspection you need), \
     and finish with a concise report that starts with `Status: PASS`, `Status: PASS WITH NOTES` or \
     `Status: FAIL`, then: what you changed (files), how you verified it (commands you actually \
     ran and their result — never claim a build or test you did not run), and anything the \
     coordinating agent still needs to do. With FAIL say what does not work and what you tried; \
     do not describe unfinished work as done."
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> DelegationConfig {
        DelegationConfig {
            max_concurrent: 3,
            ..DelegationConfig::default()
        }
    }

    fn fleet(members: &[(&str, &str, &str)]) -> FleetContext {
        fleet_requested(members, true)
    }

    fn fleet_requested(members: &[(&str, &str, &str)], requested: bool) -> FleetContext {
        FleetContext {
            tool_available: true,
            is_orchestrator: true,
            enabled: true,
            members: members
                .iter()
                .map(|(name, agent, model)| FleetMemberInfo {
                    name: (*name).to_string(),
                    agent: (*agent).to_string(),
                    model: (*model).to_string(),
                })
                .collect(),
            requested,
        }
    }

    fn note_with(cfg: &DelegationConfig, fleet: &FleetContext) -> String {
        let mut fleet = fleet.clone();
        fleet.tool_available = true;
        delegation_policy_note(cfg, &fleet).expect("orchestrator fleet note is always Some")
    }

    #[test]
    fn fleet_roster_is_injected_and_authoritative() {
        let note = note_with(
            &cfg(),
            &fleet(&[
                ("ask-openai-gpt-4.1-nano", "ask", "openai/gpt-4.1-nano"),
                (
                    "code-deepseek-v4-flash",
                    "code",
                    "deepseek/deepseek-v4-flash",
                ),
            ]),
        );
        assert!(
            note.contains("enabled here with 2 configured member(s)"),
            "{note}"
        );
        assert!(
            note.contains("- `ask-openai-gpt-4.1-nano` - agent `ask`, model `openai/gpt-4.1-nano`"),
            "{note}"
        );
        assert!(note.contains("- `code-deepseek-v4-flash`"), "{note}");
        assert!(note.contains("unknown member(s)"), "{note}");
        assert!(
            note.contains("EVERY one of the members above runs"),
            "{note}"
        );
        assert!(note.contains("prefer `fleet` for independent"), "{note}");
        assert!(note.contains("heterogeneous `tasks`"), "{note}");
    }

    #[test]
    fn fleet_context_comes_from_the_resolved_config() {
        let mut conf = ResolvedConfig::default();
        conf.fleet.enabled = true;
        conf.fleet.members.push(crate::config::FleetMember {
            name: "ask-openai-gpt-4.1-nano".into(),
            agent: "ask".into(),
            model: "openai/gpt-4.1-nano".into(),
        });

        let solo = FleetContext::from_config(&conf, "orchestrator", false);
        assert!(solo.tool_available);
        assert!(solo.is_usable());
        assert!(solo.is_active());
        assert!(note_with(&cfg(), &solo).contains("prefer `fleet` for independent"));

        let orchestrator = FleetContext::from_config(&conf, "orchestrator", true);
        assert!(orchestrator.tool_available);
        assert!(orchestrator.is_usable());
        assert!(orchestrator.is_active());
        assert_eq!(orchestrator.members.len(), 1);
        assert_eq!(orchestrator.members[0].name, "ask-openai-gpt-4.1-nano");

        let code = FleetContext::from_config(&conf, "code", true);
        assert!(!code.tool_available);
        assert!(!code.is_usable());
        assert!(!code.is_active());
        assert!(delegation_policy_note(&cfg(), &code).is_none());

        let mut empty = ResolvedConfig::default();
        empty.fleet.enabled = true;
        let ctx = FleetContext::from_config(&empty, "orchestrator", true);
        assert!(!ctx.is_usable());
        assert!(!ctx.is_active());
        assert!(note_with(&cfg(), &ctx).contains("NOT available"));
    }

    #[test]
    fn missing_registry_tool_reports_the_real_reason() {
        let mut conf = ResolvedConfig::default();
        conf.fleet.enabled = true;
        conf.fleet.members.push(crate::config::FleetMember {
            name: "ask-a".into(),
            agent: "ask".into(),
            model: "openai/gpt-4.1-nano".into(),
        });
        let ctx = FleetContext::from_config_and_tools(&conf, "orchestrator", false, false);
        assert!(!ctx.tool_available);
        assert!(!ctx.is_usable());
        assert!(!ctx.is_active());
        let note = delegation_policy_note(&cfg(), &ctx).expect("orchestrator note is always Some");
        assert!(note.contains("NOT available"), "{note}");
        assert!(note.contains("not registered"), "{note}");
        let ok = FleetContext::from_config_and_tools(&conf, "orchestrator", false, true);
        assert!(ok.is_usable());
        assert!(note_with(&cfg(), &ok).contains("prefer `fleet` for independent"));
    }

    #[test]
    fn subagent_note_forbids_further_delegation() {
        let n = subagent_note();
        assert!(n.contains("## Sub-agent"), "{n}");
        assert!(n.to_lowercase().contains("sub-agent"), "{n}");
        assert!(n.contains("NOT the main thread"), "{n}");
        assert!(n.contains("no delegation tools"), "{n}");
        assert!(n.contains("do not delegate further"), "{n}");
        assert!(n.contains("report"));
    }
}
