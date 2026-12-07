//! Config layer resolution: defaults -> global -> project.
//!
//! The layers come from the config **database** (`crate::config::store`),
//! never from files: the modules here are pure value merging on top of the
//! `Value` objects read out of `config_kv`. Providers merge by name; `ui`
//! merges (`customCss` overwrites per layer, `customCssFiles` concatenates
//! de-duplicated).

use std::path::Path;

use serde_json::Value;

use bebok_llm::{ProviderSpec, Thinking};

use super::model::{
    AstSearchConfig, CodeGraphConfig, CodeIndexConfig, DelegationConfig, FleetConfig,
    ResolvedConfig, ShareConfig, SshConfig, UiConfig,
};

/// Load and resolve configuration for a project directory from the config
/// database. An empty database resolves to the defaults; there is no file
/// fallback. See [`crate::config::store::load_scoped`].
pub fn load(directory: &Path) -> ResolvedConfig {
    super::store::load(directory)
}

/// Which config scope a layer comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// The `global` scope: every key applies.
    Global,
    /// A `project:<dir>` scope: provider configuration (`providers`,
    /// `api_key`) is global-only and ignored here.
    Project,
}

/// Apply a global config layer on top of the current value.
/// Shorthand for [`apply_layer`] with [`Layer::Global`].
pub fn apply(cfg: &mut ResolvedConfig, v: &Value) {
    apply_layer(cfg, v, Layer::Global);
}

/// Apply a config layer on top of the current value (project wins over
/// global). `providers` and `api_key` are honoured only for [`Layer::Global`].
pub fn apply_layer(cfg: &mut ResolvedConfig, v: &Value, layer: Layer) {
    let global = layer == Layer::Global;
    if let Some(model) = v.get("model").and_then(|x| x.as_str()) {
        cfg.model = model.to_string();
    }
    if let Some(max) = v.get("max_tokens").and_then(|x| x.as_u64()) {
        cfg.max_tokens = max.min(u32::MAX as u64) as u32;
    }
    if let Some(t) = v.get("thinking").and_then(|x| x.as_str()) {
        cfg.thinking = parse_thinking(t);
    }
    if global && let Some(key) = v.get("api_key").and_then(|x| x.as_str()) {
        cfg.api_key = Some(key.to_string());
    }
    if let Some(budget) = v.get("context_budget").and_then(|x| x.as_u64()) {
        cfg.context_budget = budget as usize;
    }
    if let Some(cap) = v.get("tool_output_cap").and_then(|x| x.as_u64()) {
        cfg.tool_output_cap = cap as usize;
    }
    if let Some(yolo) = v.get("yolo").and_then(|x| x.as_bool()) {
        cfg.yolo = yolo;
    }
    // Hub step 4: global allowlist of directories (`allowed_paths`; any layer
    // that carries the key replaces the list, project wins). Malformed values
    // (non-array / non-string entries) are ignored; nothing is enforced yet.
    if let Some(paths) = v.get("allowed_paths").and_then(|x| x.as_array()) {
        cfg.allowed_paths = paths
            .iter()
            .filter_map(|p| p.as_str().map(str::to_string))
            .collect();
    }
    // Per-agent-type model overrides (project layer wins per key).
    if let Some(models) = v.get("models").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.models.as_object_mut() {
            for (k, val) in models {
                existing.insert(k.clone(), val.clone());
            }
        } else {
            cfg.models = v.get("models").cloned().unwrap_or_default();
        }
    }
    // Providers are global-only; they merge by name over the built-ins.
    if global && let Some(providers) = v.get("providers").and_then(|x| x.as_array()) {
        let specs: Vec<ProviderSpec> = providers
            .iter()
            .filter_map(|p| serde_json::from_value(p.clone()).ok())
            .collect();
        merge_providers(&mut cfg.providers, &specs);
    }
    for (key, field) in [
        ("permission", &mut cfg.permission),
        ("mcp", &mut cfg.mcp),
        ("terminal", &mut cfg.terminal),
        ("runtimes", &mut cfg.runtimes),
        ("browser", &mut cfg.browser),
        ("verify", &mut cfg.verify),
        ("xdebug", &mut cfg.xdebug),
    ] {
        if let Some(section) = v.get(key) {
            *field = section.clone();
        }
    }
    // `skills` is a toggle map: a higher layer overrides per skill, so a
    // project's per-skill disables do not wipe the global toggles.
    if let Some(section) = v.get("skills") {
        match (section.as_object(), cfg.skills.as_object_mut()) {
            (Some(incoming), Some(existing)) => {
                for (k, val) in incoming {
                    existing.insert(k.clone(), val.clone());
                }
            }
            _ => cfg.skills = section.clone(),
        }
    }
    // F7-7: tool safety categories merge per key (project wins per tool),
    // so a project can re-categorize one tool without repeating the global map.
    if let Some(map) = v.get("tool_safety").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.tool_safety.as_object_mut() {
            for (k, val) in map {
                existing.insert(k.clone(), val.clone());
            }
        } else {
            cfg.tool_safety = Value::Object(map.clone());
        }
    }
    // Per-tool enable/disable + custom descriptions: merged per tool (project
    // wins per tool) and deep-merged per field, so a project can flip only
    // `enabled` (or only `description`) without repeating the global entry.
    if let Some(map) = v.get("tool_config").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.tool_config.as_object_mut() {
            for (k, val) in map {
                match (existing.get_mut(k), val.as_object()) {
                    (Some(Value::Object(old)), Some(obj)) => {
                        for (fk, fv) in obj {
                            old.insert(fk.clone(), fv.clone());
                        }
                    }
                    // A JSON null removes the whole per-tool entry.
                    _ if val.is_null() => {
                        existing.remove(k);
                    }
                    _ => {
                        existing.insert(k.clone(), val.clone());
                    }
                }
            }
        } else {
            cfg.tool_config = Value::Object(map.clone());
        }
    }
    // UI overrides (client-only custom CSS, plain text, never executed here).
    // Layer order: defaults -> global -> project. `customCss` overwrites per
    // layer (project non-empty wins; an explicit empty string clears);
    // `customCssFiles` concatenates de-duplicated (global + project).
    if let Some(ui) = v.get("ui") {
        apply_ui(&mut cfg.ui, ui);
    }
    // Fleet section: project layer fully replaces global when present.
    if let Some(fleet) = v.get("fleet") {
        cfg.fleet = parse_fleet(fleet);
    }
    // `delegation` carries `max_concurrent` + watchdog knobs
    // (`max_restarts`, `watchdog_secs`); project overrides global.
    if let Some(d) = v.get("delegation") {
        apply_delegation(&mut cfg.delegation, d);
    }
    // Code map: merged per key (project overrides global per-field and
    // per-path), so a project can flip `enabled` or add one override without
    // repeating the whole global section.
    if let Some(cm) = v.get("code_map") {
        apply_code_map(&mut cfg.code_map, cm);
    }
    // Code graph: project overrides global per-field.
    if let Some(cg) = v.get("code_graph") {
        apply_code_graph(&mut cfg.code_graph, cg);
    }
    // Code index: project overrides global per-field.
    if let Some(ci) = v.get("code_index") {
        apply_code_index(&mut cfg.code_index, ci);
    }
    // AST search: project overrides global per-field.
    if let Some(as_cfg) = v.get("ast_search") {
        apply_ast_search(&mut cfg.ast_search, as_cfg);
    }
    // SSH tool: project overrides global per-field.
    if let Some(ssh) = v.get("ssh") {
        apply_ssh(&mut cfg.ssh, ssh);
    }
    // Session sharing: `enabled` + `ngrok_authtoken` are global-only (the
    // tunnel binary is a machine-wide setting); the remaining keys may be
    // overridden per project.
    if let Some(share) = v.get("share") {
        apply_share(&mut cfg.share, share, layer);
    }
    // Sampling overrides merge per key (project wins per key): global
    // fields (`{ "temperature": 0.5 }`) and per-agent sections
    // (`{ "code": { "temperature": 0.2 } }`) alike.
    if let Some(map) = v.get("sampling").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.sampling.as_object_mut() {
            for (k, val) in map {
                match (existing.get_mut(k), val.as_object()) {
                    (Some(Value::Object(old)), Some(obj)) => {
                        for (fk, fv) in obj {
                            old.insert(fk.clone(), fv.clone());
                        }
                    }
                    _ => {
                        existing.insert(k.clone(), val.clone());
                    }
                }
            }
        } else {
            cfg.sampling = Value::Object(map.clone());
        }
    }
}

/// Apply one layer's `code_map` section on top of the current value.
/// Malformed values are ignored key-by-key (a non-bool `enabled` keeps the
/// default); `max_tokens` clamps to `100..=2000`, `max_depth` to `1..=6`;
/// `overrides` merge per path (later layer wins per key).
pub fn apply_code_map(cfg: &mut super::model::CodeMapConfig, v: &Value) {
    if let Some(enabled) = v.get("enabled").and_then(|x| x.as_bool()) {
        cfg.enabled = enabled;
    }
    if let Some(n) = v.get("max_tokens").and_then(|x| x.as_u64()) {
        cfg.max_tokens = (n as usize).clamp(100, 2000);
    }
    if let Some(n) = v.get("max_depth").and_then(|x| x.as_u64()) {
        cfg.max_depth = (n as usize).clamp(1, 6);
    }
    if let Some(map) = v.get("overrides").and_then(|x| x.as_object()) {
        for (k, val) in map {
            if let Some(desc) = val.as_str() {
                cfg.overrides.insert(k.clone(), desc.to_string());
            }
        }
    }
}

/// Apply one layer's `code_graph` section on top of the current value.
/// `enabled` accepts bool only; `ignore_patterns` accepts an array of strings;
/// `max_files` clamps to `100..=50_000`.
pub fn apply_code_graph(cfg: &mut CodeGraphConfig, v: &Value) {
    if let Some(enabled) = v.get("enabled").and_then(|x| x.as_bool()) {
        cfg.enabled = enabled;
    }
    if let Some(patterns) = v.get("ignore_patterns").and_then(|x| x.as_array()) {
        cfg.ignore_patterns = patterns
            .iter()
            .filter_map(|p| p.as_str().map(str::to_string))
            .collect();
    }
    if let Some(n) = v.get("max_files").and_then(|x| x.as_u64()) {
        cfg.max_files = (n as usize).clamp(100, 50_000);
    }
}

/// Apply one layer's `code_index` section on top of the current value.
/// `enabled` accepts bool only (a bare bool, `"code_index": false`, works
/// too); `max_files` clamps to `100..=50_000`.
pub fn apply_code_index(cfg: &mut CodeIndexConfig, v: &Value) {
    let enabled = match v {
        Value::Bool(b) => Some(*b),
        _ => v.get("enabled").and_then(|x| x.as_bool()),
    };
    if let Some(enabled) = enabled {
        cfg.enabled = enabled;
    }
    if let Some(n) = v.get("max_files").and_then(|x| x.as_u64()) {
        cfg.max_files = (n as usize).clamp(100, 50_000);
    }
}

/// Apply one layer's `ast_search` section on top of the current value.
/// `enabled` accepts bool only; `max_files` clamps to `10..=5000`;
/// `languages` accepts an array of strings (file extensions without dot).
pub fn apply_ast_search(cfg: &mut AstSearchConfig, v: &Value) {
    if let Some(enabled) = v.get("enabled").and_then(|x| x.as_bool()) {
        cfg.enabled = enabled;
    }
    if let Some(n) = v.get("max_files").and_then(|x| x.as_u64()) {
        cfg.max_files = (n as usize).clamp(10, 5000);
    }
    if let Some(langs) = v.get("languages").and_then(|x| x.as_array()) {
        let filtered: Vec<String> = langs
            .iter()
            .filter_map(|l| l.as_str().map(str::to_string))
            .filter(|s| !s.is_empty())
            .collect();
        if !filtered.is_empty() {
            cfg.languages = filtered;
        }
    }
}

/// Apply one layer's `ssh` section on top of the current value.
/// `enabled` accepts bool only; a bare bool (`"ssh": false`) works too.
pub fn apply_ssh(cfg: &mut SshConfig, v: &Value) {
    let enabled = match v {
        Value::Bool(b) => Some(*b),
        _ => v.get("enabled").and_then(|x| x.as_bool()),
    };
    if let Some(enabled) = enabled {
        cfg.enabled = enabled;
    }
}

/// Apply one layer's `share` section on top of the current value.
/// `enabled` and `ngrok_authtoken` are honoured only for [`Layer::Global`];
/// `default_ttl_minutes` clamps to `5..=1440`, `max_guests` to `1..=16`;
/// `guest_tools` accepts an array of strings (replaces when present).
pub fn apply_share(cfg: &mut ShareConfig, v: &Value, layer: Layer) {
    let global = layer == Layer::Global;
    if global {
        if let Some(enabled) = v.get("enabled").and_then(|x| x.as_bool()) {
            cfg.enabled = enabled;
        }
        if let Some(tok) = v.get("ngrok_authtoken").and_then(|x| x.as_str()) {
            cfg.ngrok_authtoken = tok.to_string();
        }
        if v.get("cloudflared_path").is_some() {
            tracing::warn!(
                "share.cloudflared_path is deprecated and ignored (tunnel backend is ngrok now)"
            );
        }
    }
    if let Some(n) = v.get("default_ttl_minutes").and_then(|x| x.as_u64()) {
        cfg.default_ttl_minutes = (n as u32).clamp(5, 1440);
    }
    if let Some(n) = v.get("max_guests").and_then(|x| x.as_u64()) {
        cfg.max_guests = (n as u32).clamp(1, 16);
    }
    if let Some(tools) = v.get("guest_tools").and_then(|x| x.as_array()) {
        cfg.guest_tools = tools
            .iter()
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect();
    }
}

/// Apply one layer's `delegation` section on top of the current value.
/// `max_concurrent` (`maxConcurrent`), `max_restarts` (`maxRestarts`) and
/// `watchdog_secs` (`watchdogSecs`) are honoured; the removed legacy keys
/// `mode`, `model_policy`/`modelPolicy` are ignored with a warning.
pub fn apply_delegation(cfg: &mut DelegationConfig, v: &Value) {
    let Some(obj) = v.as_object() else {
        return;
    };
    if obj.contains_key("mode")
        || obj.contains_key("model_policy")
        || obj.contains_key("modelPolicy")
    {
        tracing::warn!(
            "ignoring legacy `delegation.mode`/`delegation.model_policy` keys: sub-agents are now chosen only from the fleet list"
        );
    }
    if let Some(n) = obj
        .get("max_concurrent")
        .or_else(|| obj.get("maxConcurrent"))
        .and_then(|x| x.as_u64())
        && n > 0
    {
        cfg.max_concurrent = (n as usize).min(super::model::MAX_DELEGATION_MAX_CONCURRENT);
    }
    if let Some(n) = obj
        .get("max_restarts")
        .or_else(|| obj.get("maxRestarts"))
        .and_then(|x| x.as_u64())
    {
        cfg.max_restarts = (n as u32).min(10);
    }
    if let Some(n) = obj
        .get("watchdog_secs")
        .or_else(|| obj.get("watchdogSecs"))
        .and_then(|x| x.as_u64())
        && n > 0
    {
        cfg.watchdog_secs = n.clamp(10, 600);
    }
}

fn apply_ui(ui: &mut UiConfig, v: &Value) {
    // Accept both camelCase (`customCss`) and snake_case (`custom_css`) keys.
    let css = v
        .get("customCss")
        .or_else(|| v.get("custom_css"))
        .and_then(|x| x.as_str());
    if let Some(css) = css {
        ui.custom_css = UiConfig::sanitize_css(css);
    }
    let files = v
        .get("customCssFiles")
        .or_else(|| v.get("custom_css_files"))
        .and_then(|x| x.as_array());
    if let Some(files) = files {
        let incoming: Vec<String> = files
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect();
        let sanitized = UiConfig::sanitize_files(&incoming);
        for f in sanitized {
            if !ui.custom_css_files.contains(&f) {
                ui.custom_css_files.push(f);
            }
        }
        // Cap total length (sanitize_files already caps fresh lists).
        ui.custom_css_files
            .truncate(super::model::MAX_CUSTOM_CSS_FILES);
    }
}

/// Parse a `fleet` section. Malformed values are ignored gracefully:
/// `enabled` accepts bool only, `members` accepts an array of objects.
fn parse_fleet(v: &Value) -> FleetConfig {
    let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
    let members = v
        .get("members")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    let obj = m.as_object()?;
                    Some(super::model::FleetMember {
                        name: obj
                            .get("name")
                            .and_then(|x| x.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        agent: obj
                            .get("agent")
                            .and_then(|x| x.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        model: obj
                            .get("model")
                            .and_then(|x| x.as_str())
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    FleetConfig { enabled, members }
}

/// Upsert `specs` into `base` by name (later entries win).
pub fn merge_providers(base: &mut Vec<ProviderSpec>, specs: &[ProviderSpec]) {
    for spec in specs {
        match base.iter_mut().find(|b| b.name == spec.name) {
            Some(existing) => {
                existing.kind = spec.kind;
                if spec.endpoint.is_some() {
                    existing.endpoint = spec.endpoint.clone();
                }
                if spec.api_key.is_some() {
                    existing.api_key = spec.api_key.clone();
                }
                if !spec.models.is_empty() {
                    existing.models = spec.models.clone();
                }
                // Provider-specific extras merge key-by-key, so a project layer
                // that sets one field keeps the global layer's other fields.
                for (k, v) in &spec.extra {
                    existing.extra.insert(k.clone(), v.clone());
                }
            }
            None => base.push(spec.clone()),
        }
    }
}

/// Parse a `thinking` config value. Accepts `off`/`no`/`none`, `low`,
/// `mid`/`medium`, `high`, `max`; anything else (and empty) -> `Off`.
pub fn parse_thinking(s: &str) -> Thinking {
    match s.trim().to_ascii_lowercase().as_str() {
        "low" => Thinking::Low,
        "mid" | "medium" => Thinking::Medium,
        "high" => Thinking::High,
        "max" => Thinking::Max,
        _ => Thinking::Off,
    }
}

/// The model prefix selects its provider.
pub fn provider_from_model(model: &str) -> String {
    model.split('/').next().unwrap_or(model).to_string()
}

#[cfg(test)]
mod tests {
    use super::super::model::DEFAULT_AST_SEARCH_MAX_FILES;
    use super::super::model::DEFAULT_MODEL;
    use super::super::store::{self, GLOBAL_SCOPE, project_scope};
    use super::*;
    use serde_json::json;

    /// Fresh temp project dir + the config DB path for it (never the real one).
    fn tmp(tag: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("bebok-cfg-{tag}-{}", uuid::Uuid::new_v4()));
        let project_dir = base.join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        let db = base.join("bebok.db");
        (base, project_dir, db)
    }

    fn global(db: &Path, v: Value) {
        store::write_delta_at(db, GLOBAL_SCOPE, &v).unwrap();
    }

    fn project(db: &Path, dir: &Path, v: Value) {
        store::write_delta_at(db, &project_scope(dir), &v).unwrap();
    }

    fn resolve(db: &Path, dir: &Path) -> ResolvedConfig {
        store::load_scoped(db, dir).unwrap()
    }

    #[test]
    fn layered_resolution_defaults_global_project() {
        let (base, project_dir, db) = tmp("layers");

        // 1. Empty DB -> defaults.
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.model, DEFAULT_MODEL);

        // 2. Global scope only.
        global(
            &db,
            json!({ "model": "zai/glm-4.5", "terminal": { "shell": "bash" } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.model, "zai/glm-4.5");
        assert_eq!(cfg.terminal["shell"], "bash");

        // 3. Project scope overrides global.
        project(
            &db,
            &project_dir,
            json!({ "model": "zai/glm-4.6", "permission": { "edit": "allow" } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(
            cfg.model, "zai/glm-4.6",
            "project config must override global"
        );
        assert_eq!(cfg.permission["edit"], "allow");
        // Global terminal survives (shallow merge per top-level key).
        assert_eq!(cfg.terminal["shell"], "bash");

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn allowed_paths_defaults_empty_and_layers_global_project() {
        let (base, project_dir, db) = tmp("allow");

        // 1. Empty DB -> empty list.
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.allowed_paths.is_empty(), "default must be empty");

        // 2. Global scope.
        global(
            &db,
            json!({ "allowed_paths": ["/home/user/hub", "/home/user/work"] }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.allowed_paths, vec!["/home/user/hub", "/home/user/work"]);

        // 3. Project scope replaces the global list when it carries the key.
        project(
            &db,
            &project_dir,
            json!({ "allowed_paths": ["/home/user/other"] }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.allowed_paths, vec!["/home/user/other"]);

        // 4. Project scope without the key keeps the global list.
        let (base2, project_dir2, db2) = tmp("allow2");
        global(
            &db2,
            json!({ "allowed_paths": ["/home/user/hub", "/home/user/work"] }),
        );
        project(&db2, &project_dir2, json!({}));
        let cfg = resolve(&db2, &project_dir2);
        assert_eq!(cfg.allowed_paths, vec!["/home/user/hub", "/home/user/work"]);

        // 5. Malformed values are ignored gracefully.
        let mut cfg = ResolvedConfig::default();
        apply(&mut cfg, &json!({ "allowed_paths": "nope" }));
        assert!(cfg.allowed_paths.is_empty());
        apply(&mut cfg, &json!({ "allowed_paths": ["ok", 42, null] }));
        assert_eq!(cfg.allowed_paths, vec!["ok"]);
        apply(&mut cfg, &json!({ "allowed_paths": [] }));
        assert!(cfg.allowed_paths.is_empty(), "empty array clears the list");

        std::fs::remove_dir_all(&base).ok();
        std::fs::remove_dir_all(&base2).ok();
    }

    #[test]
    fn parses_thinking_levels() {
        assert_eq!(parse_thinking("off"), bebok_llm::Thinking::Off);
        assert_eq!(parse_thinking("no"), bebok_llm::Thinking::Off);
        assert_eq!(parse_thinking("none"), bebok_llm::Thinking::Off);
        assert_eq!(parse_thinking("low"), bebok_llm::Thinking::Low);
        assert_eq!(parse_thinking("mid"), bebok_llm::Thinking::Medium);
        assert_eq!(parse_thinking("medium"), bebok_llm::Thinking::Medium);
        assert_eq!(parse_thinking("high"), bebok_llm::Thinking::High);
        assert_eq!(parse_thinking("max"), bebok_llm::Thinking::Max);
        assert_eq!(parse_thinking("bogus"), bebok_llm::Thinking::Off);
    }

    #[test]
    fn config_reads_thinking_level() {
        let (base, project_dir, db) = tmp("think");
        project(&db, &project_dir, json!({ "thinking": "high" }));
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.thinking, bebok_llm::Thinking::High);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn ui_custom_css_merges_global_project() {
        let (base, project_dir, db) = tmp("css");
        global(
            &db,
            json!({ "ui": { "customCss": "body { color: red; }", "customCssFiles": ["a.css"] } }),
        );
        project(
            &db,
            &project_dir,
            json!({ "ui": { "customCssFiles": ["b.css", "a.css"] } }),
        );

        let cfg = resolve(&db, &project_dir);
        // Global CSS survives when project does not override it.
        assert_eq!(cfg.ui.custom_css, "body { color: red; }");
        // Files concatenate de-duplicated, global first.
        assert_eq!(cfg.ui.custom_css_files, vec!["a.css", "b.css"]);

        // Project non-empty customCss wins.
        project(
            &db,
            &project_dir,
            json!({ "ui": { "customCss": "body { color: blue; }" } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.ui.custom_css, "body { color: blue; }");

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn fleet_defaults_disabled() {
        let cfg = ResolvedConfig::default();
        assert!(!cfg.is_fleet_enabled());
        assert!(cfg.fleet_members().is_empty());
    }

    #[test]
    fn fleet_project_replaces_global() {
        let (base, project_dir, db) = tmp("fleet");
        global(
            &db,
            json!({ "fleet": { "enabled": true, "members": [{ "name": "a", "agent": "code", "model": "zai/glm-4.5" }] } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.is_fleet_enabled());
        assert_eq!(cfg.fleet_members().len(), 1);
        assert_eq!(cfg.fleet_members()[0].name, "a");

        // Project fleet fully replaces global.
        project(
            &db,
            &project_dir,
            json!({ "fleet": { "enabled": false, "members": [] } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(!cfg.is_fleet_enabled());
        assert!(cfg.fleet_members().is_empty());

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn fleet_empty_members_and_malformed_tolerance() {
        let mut cfg = ResolvedConfig::default();
        // Empty members OK.
        apply(
            &mut cfg,
            &serde_json::json!({ "fleet": { "enabled": true, "members": [] } }),
        );
        assert!(cfg.is_fleet_enabled());
        assert!(cfg.fleet_members().is_empty());

        // Malformed: enabled non-bool ignored, members non-array ignored,
        // non-object entries skipped.
        apply(
            &mut cfg,
            &serde_json::json!({ "fleet": { "enabled": "yes", "members": "nope" } }),
        );
        assert!(!cfg.is_fleet_enabled());
        assert!(cfg.fleet_members().is_empty());

        apply(
            &mut cfg,
            &serde_json::json!({ "fleet": { "enabled": true, "members": ["bad", 42, { "name": "ok" }] } }),
        );
        assert!(cfg.is_fleet_enabled());
        assert_eq!(cfg.fleet_members().len(), 1);
        assert_eq!(cfg.fleet_members()[0].name, "ok");
        assert_eq!(cfg.fleet_members()[0].agent, "");
    }

    // -- WP-DELEGATION (F8-2) -------------------------------------------------

    #[test]
    fn delegation_defaults_three_and_legacy_ignored() {
        let cfg = ResolvedConfig::default();
        assert_eq!(cfg.delegation.max_concurrent, 3);
        assert_eq!(cfg.delegation.effective_max_concurrent(), 3);
    }

    #[test]
    fn delegation_max_concurrent_layers() {
        let (base, project_dir, db) = tmp("deleg");
        global(&db, json!({ "delegation": { "max_concurrent": 5 } }));
        // No project key: global wins entirely.
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.delegation.max_concurrent, 5);

        // Project max_concurrent overrides the global one.
        project(
            &db,
            &project_dir,
            json!({ "delegation": { "max_concurrent": 7 } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.delegation.max_concurrent, 7);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn delegation_legacy_keys_are_ignored() {
        let mut cfg = ResolvedConfig::default();
        // Legacy `mode` / `model_policy` keys are ignored, max_concurrent applies.
        apply(
            &mut cfg,
            &serde_json::json!({ "delegation": { "mode": "off", "model_policy": "cheaper", "max_concurrent": 5 } }),
        );
        assert_eq!(cfg.delegation.max_concurrent, 5);
        // Serialised shape holds only max_concurrent.
        let json = serde_json::to_value(&cfg.delegation).unwrap();
        assert!(json.get("mode").is_none());
        assert!(json.get("model_policy").is_none());
    }

    #[test]
    fn delegation_malformed_values_are_ignored_key_by_key() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "delegation": { "mode": "sometimes", "max_concurrent": 0 } }),
        );
        assert_eq!(cfg.delegation.max_concurrent, 3);
        // camelCase accepted, huge values clamped.
        apply(
            &mut cfg,
            &serde_json::json!({ "delegation": { "maxConcurrent": 999 } }),
        );
        assert_eq!(
            cfg.delegation.max_concurrent,
            super::super::model::MAX_DELEGATION_MAX_CONCURRENT
        );
        // Non-object section: no-op.
        apply(&mut cfg, &serde_json::json!({ "delegation": "off" }));
        assert_eq!(
            cfg.delegation.max_concurrent,
            super::super::model::MAX_DELEGATION_MAX_CONCURRENT
        );
    }

    // -- code map ------------------------------------------------------------

    #[test]
    fn code_map_defaults_disabled() {
        let cfg = ResolvedConfig::default();
        assert!(!cfg.code_map.enabled);
        assert_eq!(
            cfg.code_map.max_tokens,
            super::super::model::DEFAULT_CODE_MAP_MAX_TOKENS
        );
        assert_eq!(
            cfg.code_map.max_depth,
            super::super::model::DEFAULT_CODE_MAP_MAX_DEPTH
        );
        assert!(cfg.code_map.overrides.is_empty());
    }

    #[test]
    fn code_map_project_overrides_global() {
        let (base, project_dir, db) = tmp("codemap");
        global(&db, json!({ "code_map": { "enabled": true } }));

        // Global on, project silent -> on.
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.code_map.enabled);

        // Project flips it off (per-field override).
        project(
            &db,
            &project_dir,
            json!({ "code_map": { "enabled": false } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(!cfg.code_map.enabled);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn code_map_overrides_merge_per_key() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "enabled": true, "overrides": { "engine": "Global engine desc" } } }),
        );
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "overrides": { "client": "Client desc", "engine": "Project engine desc" } } }),
        );
        assert!(cfg.code_map.enabled);
        assert_eq!(
            cfg.code_map.overrides.get("engine").map(String::as_str),
            Some("Project engine desc"),
            "project layer wins per path"
        );
        assert_eq!(
            cfg.code_map.overrides.get("client").map(String::as_str),
            Some("Client desc"),
            "global-only paths survive the project layer"
        );
    }

    #[test]
    fn code_map_malformed_values_ignored() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "enabled": "yes", "max_tokens": "lots", "overrides": { "a": 42 } } }),
        );
        assert!(!cfg.code_map.enabled, "non-bool enabled keeps the default");
        assert_eq!(
            cfg.code_map.max_tokens,
            super::super::model::DEFAULT_CODE_MAP_MAX_TOKENS
        );
        assert!(cfg.code_map.overrides.is_empty());
        // A non-object section is a no-op.
        apply(&mut cfg, &serde_json::json!({ "code_map": "on" }));
        assert!(!cfg.code_map.enabled);
    }

    #[test]
    fn code_map_max_tokens_clamped() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "max_tokens": 99999 } }),
        );
        assert_eq!(cfg.code_map.max_tokens, 2000);
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "max_tokens": 1 } }),
        );
        assert_eq!(cfg.code_map.max_tokens, 100);
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "max_depth": 0 } }),
        );
        assert_eq!(cfg.code_map.max_depth, 1);
        apply(
            &mut cfg,
            &serde_json::json!({ "code_map": { "max_depth": 99 } }),
        );
        assert_eq!(cfg.code_map.max_depth, 6);
    }

    // -- ssh -----------------------------------------------------------------
    #[test]
    fn ssh_defaults_to_enabled() {
        let cfg = ResolvedConfig::default();
        assert!(cfg.ssh.enabled, "ssh tool must be on by default");
    }

    #[test]
    fn ssh_toggle_accepts_object_and_bare_bool() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ssh": { "enabled": false } }),
        );
        assert!(!cfg.ssh.enabled);

        let mut cfg = ResolvedConfig::default();
        apply(&mut cfg, &serde_json::json!({ "ssh": false }));
        assert!(!cfg.ssh.enabled);

        // Malformed values keep the current setting.
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ssh": { "enabled": "nope" } }),
        );
        assert!(cfg.ssh.enabled);

        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ssh": { "enabled": false } }),
        );
        apply(&mut cfg, &serde_json::json!({ "ssh": { "enabled": true } }));
        assert!(cfg.ssh.enabled, "a later layer must win");
    }

    // -- code_index ---------------------------------------------------------

    #[test]
    fn code_index_defaults_enabled() {
        let cfg = ResolvedConfig::default();
        assert!(cfg.code_index.enabled, "code index must be on by default");
        assert_eq!(
            cfg.code_index.max_files,
            crate::config::DEFAULT_CODE_INDEX_MAX_FILES
        );
    }

    #[test]
    fn code_index_project_overrides_global() {
        let (base, project_dir, db) = tmp("codeindex");
        // Nothing stored -> default on.
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.code_index.enabled);

        global(
            &db,
            json!({ "code_index": { "enabled": false, "max_files": 2000 } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(!cfg.code_index.enabled);
        assert_eq!(cfg.code_index.max_files, 2000);

        // Project flips it back on; max_files is inherited (per-field).
        project(
            &db,
            &project_dir,
            json!({ "code_index": { "enabled": true } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.code_index.enabled);
        assert_eq!(cfg.code_index.max_files, 2000);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn code_index_bare_bool_clamp_and_malformed() {
        let mut cfg = ResolvedConfig::default();
        apply(&mut cfg, &json!({ "code_index": false }));
        assert!(!cfg.code_index.enabled);

        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &json!({ "code_index": { "enabled": "nope", "max_files": "lots" } }),
        );
        assert!(
            cfg.code_index.enabled,
            "malformed enabled keeps the default"
        );
        assert_eq!(
            cfg.code_index.max_files,
            crate::config::DEFAULT_CODE_INDEX_MAX_FILES
        );

        apply(&mut cfg, &json!({ "code_index": { "max_files": 1 } }));
        assert_eq!(cfg.code_index.max_files, 100);
        apply(
            &mut cfg,
            &json!({ "code_index": { "max_files": 9_999_999 } }),
        );
        assert_eq!(cfg.code_index.max_files, 50_000);
    }

    // -- ast_search ---------------------------------------------------------

    #[test]
    fn ast_search_defaults_disabled() {
        let cfg = ResolvedConfig::default();
        assert!(!cfg.ast_search.enabled);
        assert_eq!(cfg.ast_search.max_files, DEFAULT_AST_SEARCH_MAX_FILES);
        assert_eq!(
            cfg.ast_search.languages,
            vec!["rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "php", "py"]
        );
    }

    #[test]
    fn ast_search_project_overrides_global() {
        let (base, project_dir, db) = tmp("astsearch");
        global(&db, json!({ "ast_search": { "enabled": true } }));

        // Global on, project silent -> on.
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.ast_search.enabled);

        // Project flips it off (per-field override).
        project(
            &db,
            &project_dir,
            json!({ "ast_search": { "enabled": false } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(!cfg.ast_search.enabled);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ast_search_malformed_values_ignored() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "enabled": "yes", "max_files": "lots", "languages": 42 } }),
        );
        assert!(
            !cfg.ast_search.enabled,
            "non-bool enabled keeps the default"
        );
        assert_eq!(cfg.ast_search.max_files, DEFAULT_AST_SEARCH_MAX_FILES);
        assert_eq!(
            cfg.ast_search.languages,
            vec!["rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "php", "py"]
        );
        // A non-object section is a no-op.
        apply(&mut cfg, &serde_json::json!({ "ast_search": "on" }));
        assert!(!cfg.ast_search.enabled);
    }

    #[test]
    fn ast_search_max_files_clamped() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "max_files": 99999 } }),
        );
        assert_eq!(cfg.ast_search.max_files, 5000);
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "max_files": 1 } }),
        );
        assert_eq!(cfg.ast_search.max_files, 10);
    }

    #[test]
    fn ast_search_languages_filter() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "languages": ["rs", ""] } }),
        );
        assert_eq!(cfg.ast_search.languages, vec!["rs"]);
        // Empty list is ignored (keeps default).
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "languages": [] } }),
        );
        assert_eq!(cfg.ast_search.languages, vec!["rs"]);
    }

    #[test]
    fn tool_config_merges_per_tool_and_field() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({
                "tool_config": {
                    "bash": { "enabled": false, "description": "global bash" },
                    "rm":   { "enabled": false },
                }
            }),
        );
        // Project flips only `enabled` on bash, leaves rm alone, adds one tool.
        apply(
            &mut cfg,
            &serde_json::json!({
                "tool_config": {
                    "bash": { "enabled": true },
                    "grep": { "description": "project grep" },
                }
            }),
        );
        let map = crate::tool_config::ToolConfigMap::parse(&cfg.tool_config);
        assert!(map.is_enabled("bash"), "project enabled override wins");
        // Field-level merge: the global description survives the project flip.
        assert_eq!(map.custom_description("bash"), Some("global bash"));
        assert!(!map.is_enabled("rm"), "untouched project-wise");
        assert_eq!(map.custom_description("grep"), Some("project grep"));

        // A JSON null removes the whole per-tool entry.
        apply(
            &mut cfg,
            &serde_json::json!({ "tool_config": { "rm": null } }),
        );
        let map = crate::tool_config::ToolConfigMap::parse(&cfg.tool_config);
        assert!(map.is_enabled("rm"), "null resets to default (enabled)");
    }
}
