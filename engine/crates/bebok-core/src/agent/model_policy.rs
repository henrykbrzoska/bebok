use crate::config::ResolvedConfig;

/// The `task` `model` argument value that means "use the parent's model".
pub const HEAVY: &str = "heavy";

/// The model a sub-agent gets. `cfg` is the full resolved config — it is
/// used to check `is_model_available` so only models present in
pub fn resolve_subagent_model(
    cfg: &ResolvedConfig,
    parent_model: &str,
    child_agent: &str,
    model_for_child: impl Fn(&str) -> String,
    requested: Option<&str>,
) -> String {
    let is_available = |m: &str| cfg.is_model_available(m);
    let fleet_enabled = cfg.is_fleet_enabled() && !cfg.fleet_members().is_empty();
    let in_fleet = |m: &str| !fleet_enabled || cfg.is_model_in_fleet(m);
    let fleet_list = || {
        cfg.fleet_members()
            .iter()
            .map(|m| m.model.clone())
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let fallback = || {
        if fleet_enabled {
            let by_agent = cfg
                .fleet_members()
                .iter()
                .filter(|m| m.agent.trim().eq_ignore_ascii_case(child_agent))
                .find(|m| !m.model.trim().is_empty());
            let first = by_agent.or_else(|| {
                cfg.fleet_members()
                    .iter()
                    .find(|m| !m.model.trim().is_empty())
            });
            if let Some(first) = first {
                let fm = first.model.trim().to_string();
                if is_available(&fm) {
                    return fm;
                }
            }
            tracing::warn!(
                "resolve_subagent_model: fleet enabled but no usable fleet model; falling back to '{}'",
                cfg.model
            );
            return cfg.model.clone();
        }
        if is_available(parent_model) {
            parent_model.trim().to_string()
        } else if !parent_model.trim().is_empty() {
            tracing::warn!(
                "resolve_subagent_model: parent model '{}' not in config; falling back to '{}'",
                parent_model.trim(),
                cfg.model
            );
            cfg.model.clone()
        } else {
            cfg.model.clone()
        }
    };

    let requested = requested.map(str::trim).filter(|m| !m.is_empty());
    if let Some(r) = requested {
        if r.eq_ignore_ascii_case(HEAVY) {
            return fallback();
        }
        if !is_available(r) {
            tracing::warn!(
                "resolve_subagent_model: ignoring model '{r}' for sub-agent '{child_agent}': not in providers[].models; using config/parent instead"
            );
        } else if !in_fleet(r) {
            tracing::warn!(
                "resolve_subagent_model: ignoring model '{r}' for sub-agent '{child_agent}': not in fleet roster [{}]; using fleet/config instead",
                fleet_list()
            );
        } else {
            let configured = model_for_child(child_agent);
            let configured_trim = configured.trim();
            if !configured_trim.is_empty() {
                if !is_available(configured_trim) {
                    tracing::warn!(
                        "resolve_subagent_model: models.{child_agent}='{}' not in providers[].models; using requested '{r}' instead",
                        configured_trim
                    );
                    return r.to_string();
                }
                if !in_fleet(configured_trim) {
                    tracing::warn!(
                        "resolve_subagent_model: models.{child_agent}='{}' not in fleet roster [{}]; using requested '{r}' instead",
                        configured_trim,
                        fleet_list()
                    );
                    return r.to_string();
                }
                if configured_trim != r.trim() {
                    tracing::warn!(
                        "resolve_subagent_model: per-call model '{r}' overridden by models.{child_agent}='{}'",
                        configured_trim
                    );
                }
                return configured_trim.to_string();
            }
            return r.to_string();
        }
    }
    let configured = model_for_child(child_agent);
    let configured_trim = configured.trim();
    if configured_trim.is_empty() {
        return fallback();
    }
    if !is_available(configured_trim) {
        tracing::warn!(
            "resolve_subagent_model: models.{child_agent}='{}' not in providers[].models; falling back",
            configured_trim
        );
        return fallback();
    }
    if !in_fleet(configured_trim) {
        tracing::warn!(
            "resolve_subagent_model: models.{child_agent}='{}' not in fleet roster [{}]; falling back",
            configured_trim,
            fleet_list()
        );
        return fallback();
    }
    configured_trim.to_string()
}

/// Models a `child_agent` sub-agent may run on, in preference order, so
/// sibling children can be spread over different models instead of all
pub fn subagent_model_candidates(
    cfg: &ResolvedConfig,
    chosen: &str,
    child_agent: &str,
    requested: Option<&str>,
) -> Vec<String> {
    let chosen = chosen.trim();
    let requested = requested.map(str::trim).filter(|m| !m.is_empty());
    if requested.is_some_and(|r| r.eq_ignore_ascii_case(HEAVY)) {
        return vec![chosen.to_string()];
    }
    let fleet_enabled = cfg.is_fleet_enabled() && !cfg.fleet_members().is_empty();
    let usable = |m: &str| {
        if fleet_enabled {
            cfg.is_model_in_fleet(m)
        } else {
            cfg.is_model_available(m)
        }
    };

    let mut raw: Vec<String> = Vec::new();
    raw.push(chosen.to_string());
    raw.extend(requested.map(str::to_string));
    if fleet_enabled {
        let members = cfg.fleet_members();
        let same = members
            .iter()
            .filter(|m| m.agent.trim().eq_ignore_ascii_case(child_agent));
        let other = members
            .iter()
            .filter(|m| !m.agent.trim().eq_ignore_ascii_case(child_agent));
        raw.extend(same.chain(other).map(|m| m.model.trim().to_string()));
    } else {
        raw.push(cfg.model_for(child_agent));
        if let Some(map) = cfg.models.as_object() {
            raw.extend(map.values().filter_map(|v| v.as_str()).map(str::to_string));
        }
        raw.push(cfg.model.clone());
    }

    let mut out: Vec<String> = Vec::new();
    for m in raw {
        let m = m.trim();
        if m.is_empty() || !usable(m) || out.iter().any(|o| o.eq_ignore_ascii_case(m)) {
            continue;
        }
        out.push(m.to_string());
    }
    if out.is_empty() {
        out.push(chosen.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ResolvedConfig;
    use bebok_llm::ProviderSpec;

    fn test_cfg(
        providers: Vec<ProviderSpec>,
        models: serde_json::Value,
        global_model: &str,
    ) -> ResolvedConfig {
        ResolvedConfig {
            model: global_model.to_string(),
            models,
            providers,
            ..Default::default()
        }
    }

    fn providers_with(models_by_provider: &[(&str, &[&str])]) -> Vec<ProviderSpec> {
        models_by_provider
            .iter()
            .map(|(name, models)| ProviderSpec {
                name: name.to_string(),
                kind: bebok_llm::ProviderKind::Openai,
                models: models.iter().map(|m| m.to_string()).collect(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn resolve_honours_fallback_chain_and_heavy() {
        let cfg = test_cfg(
            providers_with(&[
                ("x", &["cp", "parent"]),
                ("openai", &["o3"]),
                ("anthropic", &["claude-opus-5"]),
            ]),
            serde_json::json!({"ask": "x/cp"}),
            "x/parent",
        );
        let inherit = |agent: &str| match agent {
            "ask" => "x/cp".to_string(),
            _ => String::new(),
        };
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "ask", inherit, None),
            "x/cp"
        );
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "code", |_| String::new(), None),
            "x/parent"
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "anthropic/claude-opus-5",
                "code",
                |_| String::new(),
                Some("heavy")
            ),
            "anthropic/claude-opus-5"
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "anthropic/claude-opus-5",
                "code",
                |_| String::new(),
                Some("openai/o3")
            ),
            "openai/o3"
        );
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "ask", inherit, Some("openai/o3")),
            "x/cp"
        );
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "ask", inherit, Some("  ")),
            "x/cp"
        );
    }

    #[test]
    fn unavailable_model_is_ignored() {
        let cfg = test_cfg(
            providers_with(&[("openai", &["o3"]), ("x", &["parent"])]),
            serde_json::json!({}),
            "x/parent",
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "x/parent",
                "code",
                |_| String::new(),
                Some("openrouter/xiaomi/mimo-v2.6-flash")
            ),
            "x/parent"
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "x/parent",
                "code",
                |_| String::new(),
                Some("xiaomi/mimo")
            ),
            "x/parent"
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "x/parent",
                "code",
                |_| String::new(),
                Some("unknown/model-x")
            ),
            "x/parent"
        );
    }

    #[test]
    fn parent_not_available_falls_back_to_global() {
        let cfg = test_cfg(
            providers_with(&[("openai", &["o3"])]),
            serde_json::json!({}),
            "openai/o3",
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "xiaomi/mimo-v2.6-flash",
                "code",
                |_| String::new(),
                None
            ),
            "openai/o3"
        );
    }

    #[test]
    fn fleet_roster_gates_subagent_model() {
        let mut cfg = test_cfg(
            providers_with(&[("openai", &["o3", "o4"]), ("x", &["parent"])]),
            serde_json::json!({}),
            "x/parent",
        );
        cfg.fleet.enabled = true;
        cfg.fleet.members = vec![crate::config::FleetMember {
            name: "code-a".into(),
            agent: "code".into(),
            model: "openai/o3".into(),
        }];
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "x/parent",
                "code",
                |_| String::new(),
                Some("openai/o4")
            ),
            "openai/o3"
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "x/parent",
                "code",
                |_| String::new(),
                Some("openai/o3")
            ),
            "openai/o3"
        );
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "code", |_| String::new(), None),
            "openai/o3"
        );
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "code", |_| "openai/o4".into(), None),
            "openai/o3"
        );
    }

    #[test]
    fn fleet_fallback_prefers_matching_agent() {
        let mut cfg = test_cfg(
            providers_with(&[
                ("openai", &["o3"]),
                ("askprov", &["ask-model"]),
                ("x", &["parent"]),
            ]),
            serde_json::json!({}),
            "x/parent",
        );
        cfg.fleet.enabled = true;
        cfg.fleet.members = vec![
            crate::config::FleetMember {
                name: "code-1".into(),
                agent: "code".into(),
                model: "openai/o3".into(),
            },
            crate::config::FleetMember {
                name: "ask-1".into(),
                agent: "ask".into(),
                model: "askprov/ask-model".into(),
            },
        ];
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "ask", |_| "missing/gone".into(), None),
            "askprov/ask-model"
        );
        cfg.fleet.members.remove(1);
        assert_eq!(
            resolve_subagent_model(&cfg, "x/parent", "ask", |_| "missing/gone".into(), None),
            "openai/o3"
        );
    }

    #[test]
    fn candidates_prefer_chosen_then_same_agent_members() {
        let mut cfg = test_cfg(
            providers_with(&[("a", &["m1", "m2", "m3"]), ("x", &["parent"])]),
            serde_json::json!({}),
            "x/parent",
        );
        cfg.fleet.enabled = true;
        let member = |name: &str, agent: &str, model: &str| crate::config::FleetMember {
            name: name.into(),
            agent: agent.into(),
            model: model.into(),
        };
        cfg.fleet.members = vec![
            member("code-1", "code", "a/m3"),
            member("ask-1", "ask", "a/m1"),
            member("ask-2", "ask", "a/m2"),
            member("ask-3", "ask", "a/m1"),
        ];
        assert_eq!(
            subagent_model_candidates(&cfg, "a/m1", "ask", None),
            vec!["a/m1", "a/m2", "a/m3"]
        );
        assert_eq!(
            subagent_model_candidates(&cfg, "x/parent", "ask", Some("heavy")),
            vec!["x/parent"]
        );
    }

    #[test]
    fn fleet_disabled_allows_any_available_model() {
        let cfg = test_cfg(
            providers_with(&[("openai", &["o3", "o4"]), ("x", &["parent"])]),
            serde_json::json!({}),
            "x/parent",
        );
        assert_eq!(
            resolve_subagent_model(
                &cfg,
                "x/parent",
                "code",
                |_| String::new(),
                Some("openai/o4")
            ),
            "openai/o4"
        );
    }
}
