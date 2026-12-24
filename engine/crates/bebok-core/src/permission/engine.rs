use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use globset::{GlobSet, GlobSetBuilder};
use serde_json::Value;

use super::matcher::{build_glob, call_string};
use super::rule::{Action, Rule};
use super::store::{persist_project_rule_at, read_rules_at};
use crate::config::store::{self as config_store, GLOBAL_SCOPE, project_scope};
use crate::error::Result;

/// The verdict of evaluating a call before any user interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Ask,
    Deny,
}

/// Result of evaluating one tool call against every rule layer.
#[derive(Debug, Clone)]
pub struct Evaluation {
    pub verdict: Verdict,
    pub pattern: String,
    pub suggested_rule: String,
    /// `true` when a rule (agent / project / global) or YOLO resolved the
    /// call; `false` when the verdict is the engine's built-in default.
    pub explicit: bool,
}

/// An [`Evaluation`] together with the rule name that produced it.
#[derive(Debug, Clone)]
pub struct AliasedEvaluation {
    pub evaluation: Evaluation,
    /// The effective tool name: the canonical name, or the legacy alias when
    /// one of its rules explicitly matched. Cache keys, asks, hooks and the
    /// suggested rule all use this name.
    pub name: String,
    pub used_legacy: bool,
}

/// Answer a user gives for one `permission.asked` request.
#[derive(Debug, Clone, Copy)]
pub struct PermissionAnswer {
    pub allow: bool,
    pub always: bool,
}

/// A per-session cached decision for one `(tool, pattern)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachedDecision {
    Allow,
    Deny,
}

/// A unique key for the per-session decision cache.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DecisionKey(pub String, pub String);

/// Result of resolving a pending permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveOutcome {
    Resolved,
    NotFound,
}

/// One rule layer (agent / project / global) compiled into a globset.
#[derive(Debug, Clone)]
pub struct CompiledLayer {
    patterns: Vec<String>,
    actions: Vec<Action>,
    set: GlobSet,
}

impl CompiledLayer {
    pub fn compile(rules: &[Rule]) -> Self {
        let mut builder = GlobSetBuilder::new();
        let mut patterns = Vec::new();
        let mut actions = Vec::new();
        for rule in rules {
            match build_glob(&rule.pattern) {
                Ok(glob) => {
                    builder.add(glob);
                    patterns.push(rule.pattern.clone());
                    actions.push(rule.action);
                }
                Err(e) => tracing::warn!("{e}; skipping rule {:?}", rule.pattern),
            }
        }
        let set = builder.build().unwrap_or_else(|e| {
            tracing::warn!("permission glob compile error: {e}");
            GlobSetBuilder::new().build().expect("empty globset builds")
        });
        Self {
            patterns,
            actions,
            set,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    pub(crate) fn first_match(&self, call: &str) -> Option<(String, Action)> {
        let idx = self.set.matches(call).into_iter().next()?;
        Some((self.patterns[idx].clone(), self.actions[idx]))
    }

    fn first_deny(&self, call: &str) -> Option<String> {
        self.set
            .matches(call)
            .into_iter()
            .find(|&idx| self.actions[idx] == Action::Deny)
            .map(|idx| self.patterns[idx].clone())
    }
}

#[derive(Debug, Clone)]
struct Layer {
    rules: Vec<Rule>,
    compiled: CompiledLayer,
}

impl Layer {
    fn new(rules: Vec<Rule>) -> Self {
        let compiled = CompiledLayer::compile(&rules);
        Self { rules, compiled }
    }

    fn upsert(&mut self, rule: Rule) {
        match self.rules.iter_mut().find(|r| r.pattern == rule.pattern) {
            Some(existing) => existing.action = rule.action,
            None => self.rules.push(rule),
        }
        self.compiled = CompiledLayer::compile(&self.rules);
    }
}

/// Per-instance permission engine.
pub struct PermissionEngine {
    root: PathBuf,
    db: PathBuf,
    project: RwLock<Layer>,
    global: RwLock<Layer>,
    yolo: AtomicBool,
    browser_auto: AtomicBool,
    root_is_global: AtomicBool,
}

impl PermissionEngine {
    pub fn load(root: &Path) -> Self {
        Self::load_at(&config_store::bebok_db_path(), root)
    }

    pub fn load_at(db_path: &Path, root: &Path) -> Self {
        let project_rules = read_rules_at(db_path, &project_scope(root));
        let global_rules = read_rules_at(db_path, GLOBAL_SCOPE);
        Self {
            root: root.to_path_buf(),
            db: db_path.to_path_buf(),
            project: RwLock::new(Layer::new(project_rules)),
            global: RwLock::new(Layer::new(global_rules)),
            yolo: AtomicBool::new(false),
            browser_auto: AtomicBool::new(false),
            root_is_global: AtomicBool::new(false),
        }
    }

    pub fn config_db_path(&self) -> &Path {
        &self.db
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn set_yolo(&self, enabled: bool) {
        if self.root_is_global.load(Ordering::Relaxed) {
            return;
        }
        self.yolo.store(enabled, Ordering::Relaxed);
    }

    pub fn set_global_mode(&self) {
        self.root_is_global.store(true, Ordering::Relaxed);
        self.yolo.store(false, Ordering::Relaxed);
    }

    pub fn yolo(&self) -> bool {
        self.yolo.load(Ordering::Relaxed)
    }

    pub fn set_browser_auto(&self, enabled: bool) {
        self.browser_auto.store(enabled, Ordering::Relaxed);
    }

    pub fn browser_auto(&self) -> bool {
        self.browser_auto.load(Ordering::Relaxed)
    }

    pub fn reload(&self) {
        let project_rules = read_rules_at(&self.db, &project_scope(&self.root));
        let global_rules = read_rules_at(&self.db, GLOBAL_SCOPE);
        *self.project.write().unwrap() = Layer::new(project_rules);
        *self.global.write().unwrap() = Layer::new(global_rules);
    }

    pub fn evaluate(
        &self,
        agent: Option<&CompiledLayer>,
        tool: &str,
        args: &Value,
        read_only: bool,
    ) -> Evaluation {
        if self.yolo.load(Ordering::Relaxed) && !self.root_is_global.load(Ordering::Relaxed) {
            return Evaluation {
                verdict: Verdict::Allow,
                suggested_rule: tool_rule(tool),
                pattern: call_string(tool, args),
                explicit: true,
            };
        }
        self.evaluate_ignoring_yolo(agent, tool, args, read_only)
    }

    pub fn evaluate_ignoring_yolo(
        &self,
        agent: Option<&CompiledLayer>,
        tool: &str,
        args: &Value,
        read_only: bool,
    ) -> Evaluation {
        let call = call_string(tool, args);
        if let Some(layer) = agent
            && let Some((pattern, action)) = layer.first_match(&call)
        {
            if action == Action::Allow {
                for configured in [&self.project, &self.global] {
                    if let Some(denied_pattern) =
                        configured.read().unwrap().compiled.first_deny(&call)
                    {
                        return Evaluation {
                            verdict: Verdict::Deny,
                            suggested_rule: denied_pattern.clone(),
                            pattern: denied_pattern,
                            explicit: true,
                        };
                    }
                }
            }
            return Evaluation {
                verdict: verdict(action),
                suggested_rule: pattern.clone(),
                pattern,
                explicit: true,
            };
        }
        if let Some((pattern, action)) = self.project.read().unwrap().compiled.first_match(&call) {
            return Evaluation {
                verdict: verdict(action),
                suggested_rule: pattern.clone(),
                pattern,
                explicit: true,
            };
        }
        if let Some((pattern, action)) = self.global.read().unwrap().compiled.first_match(&call) {
            return Evaluation {
                verdict: verdict(action),
                suggested_rule: pattern.clone(),
                pattern,
                explicit: true,
            };
        }
        let verdict = if self.browser_auto.load(Ordering::Relaxed) && browser_auto_allowed(tool) {
            Verdict::Allow
        } else if is_mutating(tool, read_only) {
            Verdict::Ask
        } else {
            Verdict::Allow
        };
        Evaluation {
            verdict,
            suggested_rule: tool_rule(tool),
            pattern: call,
            explicit: false,
        }
    }

    /// Alias-aware evaluation for one call known under a canonical name and,
    /// optionally, a legacy rule name (`cli:<raw>` for CLI-native tools).
    ///
    /// Precedence (both names are evaluated with the same normalised `args`):
    ///
    /// 1. A canonical `Deny` (explicit rule) wins.
    /// 2. An explicit legacy `Deny` wins over any canonical `Allow`/`Ask` —
    ///    including an agent-layer allow and a YOLO allow — so existing
    ///    `cli:*` deny rules are never relaxed by the namespace migration.
    ///    The legacy deny check always ignores YOLO (YOLO would otherwise
    ///    short-circuit it to `Allow` without consulting rules).
    /// 3. Any other explicit canonical verdict (rule or YOLO) wins.
    /// 4. An explicit legacy `Ask`/`Allow` is a fallback used only when the
    ///    canonical verdict is the engine default.
    /// 5. Otherwise the canonical default (and its canonical suggested rule)
    ///    stands.
    pub fn evaluate_aliased(
        &self,
        agent: Option<&CompiledLayer>,
        canonical: &str,
        legacy: Option<&str>,
        args: &Value,
        read_only: bool,
        ignore_yolo: bool,
    ) -> AliasedEvaluation {
        let canonical_eval = if ignore_yolo {
            self.evaluate_ignoring_yolo(agent, canonical, args, read_only)
        } else {
            self.evaluate(agent, canonical, args, read_only)
        };
        let canonical_result = |evaluation| AliasedEvaluation {
            evaluation,
            name: canonical.to_string(),
            used_legacy: false,
        };
        if canonical_eval.verdict == Verdict::Deny {
            return canonical_result(canonical_eval);
        }
        let Some(legacy) = legacy.filter(|l| !l.is_empty() && *l != canonical) else {
            return canonical_result(canonical_eval);
        };
        // Rules only: YOLO must neither hide a legacy deny nor turn the
        // legacy fallback into an implicit allow.
        let legacy_eval = self.evaluate_ignoring_yolo(agent, legacy, args, read_only);
        let legacy_result = |evaluation| AliasedEvaluation {
            evaluation,
            name: legacy.to_string(),
            used_legacy: true,
        };
        if legacy_eval.explicit && legacy_eval.verdict == Verdict::Deny {
            return legacy_result(legacy_eval);
        }
        if canonical_eval.explicit {
            return canonical_result(canonical_eval);
        }
        if legacy_eval.explicit {
            return legacy_result(legacy_eval);
        }
        canonical_result(canonical_eval)
    }

    pub fn rule_matches(rule: &str, call: &str) -> bool {
        build_glob(rule)
            .ok()
            .map(|g| g.compile_matcher().is_match(call))
            .unwrap_or(false)
    }

    pub fn always_allow(&self, pattern: &str) -> Result<()> {
        let rule = Rule {
            pattern: pattern.to_string(),
            action: Action::Allow,
        };
        persist_project_rule_at(&self.db, &self.root, &rule)?;
        self.project.write().unwrap().upsert(rule);
        Ok(())
    }
}

/// Whether a call should be flagged mutating/dangerous for display (F7-1)
/// and, by the same rule, is *not* eligible for the engine's auto-`Allow`
pub fn is_mutating(tool: &str, read_only: bool) -> bool {
    !read_only || tool == "fetch" || tool.starts_with("browser_")
}

/// The tool-level allow rule "always allow this tool" writes (F9-5):
pub fn tool_rule(tool: &str) -> String {
    format!("{tool}(*)")
}

/// The `browser_*` tools whose default becomes `Allow` under
/// `verify.frontend = auto`: every member of the family except
pub fn browser_auto_allowed(tool: &str) -> bool {
    tool.starts_with("browser_") && tool != "browser_eval"
}

fn verdict(action: Action) -> Verdict {
    match action {
        Action::Allow => Verdict::Allow,
        Action::Ask => Verdict::Ask,
        Action::Deny => Verdict::Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp_dir(name: &str) -> PathBuf {
        let project = std::env::temp_dir()
            .join(format!("bebok-perm-{name}-{}", uuid::Uuid::new_v4()))
            .join("project");
        std::fs::create_dir_all(&project).unwrap();
        project
    }

    fn db_for(dir: &Path) -> PathBuf {
        dir.parent().unwrap().join("bebok.db")
    }

    fn rules(db: &Path, scope: &str, rules: serde_json::Value) {
        config_store::write_delta_at(db, scope, &json!({ "permission": { "rules": rules } }))
            .unwrap();
    }

    fn project_rules(db: &Path, dir: &Path) -> Vec<Rule> {
        super::super::store::read_rules_at(db, &project_scope(dir))
    }

    fn bash(command: &str) -> Value {
        json!({ "command": command })
    }

    #[test]
    fn project_overrides_global() {
        let dir = tmp_dir("precedence");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([{ "pattern": "bash(rm *)", "action": "allow" }]),
        );
        rules(
            &db,
            GLOBAL_SCOPE,
            json!([{ "pattern": "bash(rm *)", "action": "deny" }]),
        );

        let engine = PermissionEngine::load_at(&db, &dir);
        let eval = engine.evaluate(None, "bash", &bash("rm -rf x"), false);
        assert_eq!(
            eval.verdict,
            Verdict::Allow,
            "project rule must override global"
        );

        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn defaults_read_only_allow_mutating_ask() {
        let dir = tmp_dir("defaults");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        let eval = engine.evaluate(None, "read_file", &json!({ "path": "a.txt" }), true);
        assert_eq!(eval.verdict, Verdict::Allow);
        let eval = engine.evaluate(None, "bash", &bash("git status"), false);
        assert_eq!(eval.verdict, Verdict::Ask);
        assert_eq!(eval.pattern, "bash(git status)");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn configured_deny_wins_over_agent_allow() {
        let dir = tmp_dir("agent-deny-precedence");
        let db = db_for(&dir);
        let agent = CompiledLayer::compile(&[Rule {
            pattern: "bash(rm *)".into(),
            action: Action::Allow,
        }]);
        rules(
            &db,
            GLOBAL_SCOPE,
            json!([{ "pattern": "bash(rm *)", "action": "deny" }]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let call = bash("rm -rf x");
        assert_eq!(
            engine.evaluate(Some(&agent), "bash", &call, false).verdict,
            Verdict::Deny
        );

        config_store::write_delta_at(&db, GLOBAL_SCOPE, &json!({ "permission": null })).unwrap();
        rules(
            &db,
            &project_scope(&dir),
            json!([{ "pattern": "bash(rm *)", "action": "deny" }]),
        );
        engine.reload();
        assert_eq!(
            engine.evaluate(Some(&agent), "bash", &call, false).verdict,
            Verdict::Deny
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn fetch_defaults_to_ask_even_for_get_and_head() {
        let dir = tmp_dir("fetch-default");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        for method in ["GET", "HEAD"] {
            let eval = engine.evaluate(
                None,
                "fetch",
                &json!({"url": "http://127.0.0.1:8787/config", "method": method}),
                true,
            );
            assert_eq!(eval.verdict, Verdict::Ask, "{method}");
        }
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn browser_tools_default_to_ask_even_when_read_only() {
        let dir = tmp_dir("browser-default");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        for tool in bebok_tools::browser::TOOL_NAMES {
            for read_only in [true, false] {
                let eval = engine.evaluate(
                    None,
                    tool,
                    &json!({ "url": "http://127.0.0.1:8787/" }),
                    read_only,
                );
                assert_eq!(eval.verdict, Verdict::Ask, "{tool} read_only={read_only}");
            }
        }
        let eval = engine.evaluate(None, "read_file", &json!({}), true);
        assert_eq!(eval.verdict, Verdict::Allow);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn browser_glob_rule_can_allow_the_family() {
        let dir = tmp_dir("browser-rule");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([{ "pattern": "browser_*", "action": "allow" }]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let eval = engine.evaluate(None, "browser_screenshot", &json!({}), true);
        assert_eq!(eval.verdict, Verdict::Allow);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn browser_auto_switch_allows_the_family_except_eval() {
        let dir = tmp_dir("browser-auto");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        assert!(!engine.browser_auto());
        engine.set_browser_auto(true);
        assert!(engine.browser_auto());
        for tool in bebok_tools::browser::TOOL_NAMES {
            for read_only in [true, false] {
                let eval = engine.evaluate(
                    None,
                    tool,
                    &json!({ "url": "http://localhost:4200/" }),
                    read_only,
                );
                let expected = if *tool == "browser_eval" {
                    Verdict::Ask
                } else {
                    Verdict::Allow
                };
                assert_eq!(eval.verdict, expected, "{tool} read_only={read_only}");
            }
        }
        let eval = engine.evaluate(None, "write_file", &json!({ "path": "x" }), false);
        assert_eq!(eval.verdict, Verdict::Ask);
        let eval = engine.evaluate(None, "fetch", &json!({ "url": "http://x/" }), true);
        assert_eq!(eval.verdict, Verdict::Ask);
        engine.set_browser_auto(false);
        let eval = engine.evaluate(None, "browser_open", &json!({ "url": "http://x/" }), false);
        assert_eq!(eval.verdict, Verdict::Ask);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn browser_auto_never_overrides_explicit_rules() {
        let dir = tmp_dir("browser-auto-rules");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([
                { "pattern": "browser_open(*)", "action": "deny" },
                { "pattern": "browser_screenshot*", "action": "ask" },
                { "pattern": "browser_eval*", "action": "allow" }
            ]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        engine.set_browser_auto(true);
        let eval = engine.evaluate(None, "browser_open", &json!({ "url": "http://x/" }), false);
        assert_eq!(eval.verdict, Verdict::Deny);
        assert_eq!(eval.pattern, "browser_open(*)");
        let eval = engine.evaluate(None, "browser_screenshot", &json!({}), true);
        assert_eq!(eval.verdict, Verdict::Ask);
        let eval = engine.evaluate(None, "browser_eval", &json!({ "js": "1" }), false);
        assert_eq!(eval.verdict, Verdict::Allow);
        let eval = engine.evaluate(None, "browser_click", &json!({ "selector": "a" }), false);
        assert_eq!(eval.verdict, Verdict::Allow);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn always_allow_persists_and_recompiles() {
        let dir = tmp_dir("always");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        engine.always_allow("bash(pwd)").unwrap();

        let persisted = project_rules(&db, &dir);
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].pattern, "bash(pwd)");
        assert_eq!(persisted[0].action, Action::Allow);

        let eval = engine.evaluate(None, "bash", &bash("pwd"), false);
        assert_eq!(eval.verdict, Verdict::Allow);

        let engine2 = PermissionEngine::load_at(&db, &dir);
        let eval = engine2.evaluate(None, "bash", &bash("pwd"), false);
        assert_eq!(eval.verdict, Verdict::Allow);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn reload_picks_up_external_config_changes() {
        let dir = tmp_dir("reload");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        let eval = engine.evaluate(None, "bash", &bash("rm -rf x"), false);
        assert_eq!(eval.verdict, Verdict::Ask);

        rules(
            &db,
            &project_scope(&dir),
            json!([{ "pattern": "bash(rm *)", "action": "deny" }]),
        );
        engine.reload();
        let eval = engine.evaluate(None, "bash", &bash("rm -rf x"), false);
        assert_eq!(eval.verdict, Verdict::Deny);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn suggested_rule_is_tool_level_and_sticks_for_other_paths() {
        let dir = tmp_dir("suggested");
        let db = db_for(&dir);
        let engine = PermissionEngine::load_at(&db, &dir);
        let a = engine.evaluate(None, "write_file", &json!({ "path": "src/a.ts" }), false);
        assert_eq!(a.verdict, Verdict::Ask);
        assert_eq!(a.suggested_rule, "write_file(*)");
        engine.always_allow(&a.suggested_rule).unwrap();
        let b = engine.evaluate(None, "write_file", &json!({ "path": "src/b.ts" }), false);
        assert_eq!(b.verdict, Verdict::Allow);
        let c = engine.evaluate(None, "bash", &bash("ls"), false);
        assert_eq!(c.verdict, Verdict::Ask);
        assert_eq!(c.suggested_rule, "bash(*)");

        rules(
            &db,
            &project_scope(&dir),
            json!([
                { "pattern": "write_file(*)", "action": "allow" },
                { "pattern": "bash(git *)", "action": "ask" }
            ]),
        );
        engine.reload();
        let d = engine.evaluate(None, "bash", &bash("git push"), false);
        assert_eq!(d.verdict, Verdict::Ask);
        assert_eq!(d.suggested_rule, "bash(git *)");
        assert!(PermissionEngine::rule_matches(
            "write_file(*)",
            "write_file(x/y.ts)"
        ));
        assert!(!PermissionEngine::rule_matches("write_file(*)", "bash(ls)"));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn evaluation_marks_default_vs_explicit() {
        let dir = tmp_dir("explicit");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([{ "pattern": "bash(git *)", "action": "allow" }]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        assert!(
            engine
                .evaluate(None, "bash", &bash("git status"), false)
                .explicit
        );
        assert!(!engine.evaluate(None, "bash", &bash("ls"), false).explicit);
        assert!(
            !engine
                .evaluate(None, "read_file", &json!({}), true)
                .explicit
        );
        engine.set_yolo(true);
        assert!(engine.evaluate(None, "bash", &bash("ls"), false).explicit);
        assert!(
            !engine
                .evaluate_ignoring_yolo(None, "bash", &bash("ls"), false)
                .explicit
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn aliased_canonical_rule_wins_over_legacy() {
        let dir = tmp_dir("alias-canonical");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([
                { "pattern": "edit_file(*)", "action": "deny" },
                { "pattern": "cli:Edit(*)", "action": "allow" }
            ]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let args = json!({ "path": "a.txt" });
        let a = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, false);
        assert_eq!(a.evaluation.verdict, Verdict::Deny);
        assert_eq!(a.name, "edit_file");
        assert!(!a.used_legacy);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn aliased_legacy_used_only_when_it_explicitly_matches() {
        let dir = tmp_dir("alias-legacy");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([{ "pattern": "cli:Edit(*)", "action": "allow" }]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let args = json!({ "path": "a.txt" });
        let a = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, false);
        assert_eq!(a.evaluation.verdict, Verdict::Allow);
        assert_eq!(a.name, "cli:Edit");
        assert!(a.used_legacy);
        assert_eq!(a.evaluation.pattern, "cli:Edit(*)");

        // No legacy rule for `cli:Write`: canonical default + canonical rule.
        let b = engine.evaluate_aliased(None, "write_file", Some("cli:Write"), &args, false, false);
        assert_eq!(b.evaluation.verdict, Verdict::Ask);
        assert_eq!(b.name, "write_file");
        assert!(!b.used_legacy);
        assert!(!b.evaluation.explicit);
        assert_eq!(b.evaluation.suggested_rule, "write_file(*)");

        // No legacy name at all behaves like `evaluate`.
        let c = engine.evaluate_aliased(None, "edit_file", None, &args, false, false);
        assert_eq!(c.evaluation.verdict, Verdict::Ask);
        assert_eq!(c.name, "edit_file");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn aliased_legacy_deny_beats_canonical_allow() {
        let dir = tmp_dir("alias-legacy-deny");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([
                { "pattern": "edit_file(*)", "action": "allow" },
                { "pattern": "cli:Edit(*)", "action": "deny" }
            ]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let args = json!({ "path": "a.txt" });
        let a = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, false);
        assert_eq!(a.evaluation.verdict, Verdict::Deny);
        assert_eq!(a.name, "cli:Edit");
        assert!(a.used_legacy);
        assert_eq!(a.evaluation.pattern, "cli:Edit(*)");

        // Agent-layer canonical allow does not relax a legacy deny either.
        let agent = CompiledLayer::compile(&[Rule {
            pattern: "edit_file(*)".into(),
            action: Action::Allow,
        }]);
        let b = engine.evaluate_aliased(
            Some(&agent),
            "edit_file",
            Some("cli:Edit"),
            &args,
            false,
            false,
        );
        assert_eq!(b.evaluation.verdict, Verdict::Deny);
        assert!(b.used_legacy);

        // Nor does YOLO, whether honoured or ignored.
        engine.set_yolo(true);
        for ignore_yolo in [false, true] {
            let c = engine.evaluate_aliased(
                None,
                "edit_file",
                Some("cli:Edit"),
                &args,
                false,
                ignore_yolo,
            );
            assert_eq!(
                c.evaluation.verdict,
                Verdict::Deny,
                "ignore_yolo={ignore_yolo}"
            );
            assert!(c.used_legacy);
        }
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn aliased_canonical_deny_beats_legacy_allow_and_explicit_canonical_wins() {
        let dir = tmp_dir("alias-canonical-deny");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([
                { "pattern": "edit_file(*)", "action": "deny" },
                { "pattern": "write_file(*)", "action": "ask" },
                { "pattern": "cli:Edit(*)", "action": "allow" },
                { "pattern": "cli:Write(*)", "action": "allow" }
            ]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let args = json!({ "path": "a.txt" });
        let a = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, false);
        assert_eq!(a.evaluation.verdict, Verdict::Deny);
        assert!(!a.used_legacy);
        assert_eq!(a.evaluation.pattern, "edit_file(*)");

        // Explicit canonical Ask is not relaxed by a legacy Allow.
        let b = engine.evaluate_aliased(None, "write_file", Some("cli:Write"), &args, false, false);
        assert_eq!(b.evaluation.verdict, Verdict::Ask);
        assert!(!b.used_legacy);
        assert_eq!(b.evaluation.pattern, "write_file(*)");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn aliased_legacy_ask_is_fallback_only_and_ignores_yolo() {
        let dir = tmp_dir("alias-legacy-fallback");
        let db = db_for(&dir);
        rules(
            &db,
            &project_scope(&dir),
            json!([
                { "pattern": "read_file(*)", "action": "allow" },
                { "pattern": "cli:Read(*)", "action": "ask" },
                { "pattern": "cli:Edit(*)", "action": "ask" }
            ]),
        );
        let engine = PermissionEngine::load_at(&db, &dir);
        let args = json!({ "path": "a.txt" });
        // Canonical explicit allow beats legacy ask.
        let a = engine.evaluate_aliased(None, "read_file", Some("cli:Read"), &args, true, false);
        assert_eq!(a.evaluation.verdict, Verdict::Allow);
        assert!(!a.used_legacy);
        // Canonical default (Ask for a mutating call) → legacy ask fallback.
        let b = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, false);
        assert_eq!(b.evaluation.verdict, Verdict::Ask);
        assert!(b.used_legacy);
        assert_eq!(b.evaluation.pattern, "cli:Edit(*)");

        // YOLO honoured: canonical YOLO allow is explicit, legacy ask is
        // not consulted. YOLO ignored (share guest): legacy ask fallback.
        engine.set_yolo(true);
        let c = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, false);
        assert_eq!(c.evaluation.verdict, Verdict::Allow);
        assert!(!c.used_legacy);
        let d = engine.evaluate_aliased(None, "edit_file", Some("cli:Edit"), &args, false, true);
        assert_eq!(d.evaluation.verdict, Verdict::Ask);
        assert!(d.used_legacy);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    fn hub_engine(dir: &Path) -> PermissionEngine {
        let eng = PermissionEngine::load_at(&db_for(dir), dir);
        eng.set_global_mode();
        eng
    }

    /// Hub security: mutating tools always ask in global/hub mode, even when
    /// the tool is classified `read_only` (no explicit rules configured).
    #[test]
    fn hub_mode_forces_ask_for_mutating_tools() {
        let dir = tmp_dir("hub-mutating");
        let engine = hub_engine(&dir);

        for (tool, args, ro) in [
            ("write_file", json!({"path": "a.txt"}), false),
            ("edit_file", json!({"path": "a.txt"}), false),
            ("append_file", json!({"path": "a.txt"}), false),
            ("rm", json!({"path": "a.txt"}), false),
            ("bash", json!({"command": "ls"}), false),
            ("mv", json!({"from": "a", "to": "b"}), false),
            ("cp", json!({"from": "a", "to": "b"}), false),
        ] {
            let eval = engine.evaluate(None, tool, &args, ro);
            assert_eq!(eval.verdict, Verdict::Ask, "hub: {tool} must be Ask");
        }

        let eval = engine.evaluate(None, "read_file", &json!({"path": "a.txt"}), true);
        assert_eq!(
            eval.verdict,
            Verdict::Allow,
            "hub: read_file should be Allow"
        );

        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Hub security: YOLO mode is forced off in global/hub instances.
    #[test]
    fn hub_mode_forces_yolo_off() {
        let dir = tmp_dir("hub-yolo");
        let engine = hub_engine(&dir);

        engine.set_yolo(true);
        assert!(!engine.yolo(), "YOLO must stay off in hub mode");

        let eval = engine.evaluate(None, "write_file", &json!({"path": "x.txt"}), false);
        assert_eq!(
            eval.verdict,
            Verdict::Ask,
            "YOLO bypass must not work in hub mode"
        );

        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
