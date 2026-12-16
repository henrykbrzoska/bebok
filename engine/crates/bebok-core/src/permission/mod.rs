//! Permission engine (SPEC §3.6, milestone M2).

pub mod engine;
pub mod matcher;
pub mod rule;
pub mod store;

pub use engine::{
    CachedDecision, CompiledLayer, DecisionKey, Evaluation, PermissionAnswer, PermissionEngine,
    ResolveOutcome, Verdict, browser_auto_allowed, is_mutating, tool_rule,
};
pub use matcher::{call_arg_text, call_string};
pub use rule::{Action, Rule, parse_rules};
pub use store::{persist_project_rule, persist_project_rule_at, read_rules_at, read_rules_scope};
