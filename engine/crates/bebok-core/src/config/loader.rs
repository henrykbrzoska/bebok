use std::path::Path;

use serde_json::Value;

use bebok_llm::{ProviderSpec, Thinking};

use super::model::{
    AstSearchConfig, CodeGraphConfig, CodeIndexConfig, DelegationConfig, FleetConfig,
    ResolvedConfig, ShareConfig, SshConfig, UiConfig,
};

/// Load and resolve configuration for a project directory from the config
/// database. An empty database resolves to the defaults; there is no file
pub fn load(directory: &Path) -> ResolvedConfig {
    super::store::load(directory)
}

/// Which config scope a layer comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Global,
    Project,
}

/// Top-level keys honoured only in the `global` scope: provider
/// configuration and model / fleet / delegation selection are shared by
pub const GLOBAL_ONLY_KEYS: [&str; 6] = [
    "providers",
    "api_key",
    "model",
    "models",
    "fleet",
    "delegation",
];

/// Apply a global config layer on top of the current value.
pub fn apply(cfg: &mut ResolvedConfig, v: &Value) {
    apply_layer(cfg, v, Layer::Global);
}

/// Apply a config layer on top of the current value (project wins over
/// global). The [`GLOBAL_ONLY_KEYS`] are honoured only for [`Layer::Global`].
pub fn apply_layer(cfg: &mut ResolvedConfig, v: &Value, layer: Layer) {
    let global = layer == Layer::Global;
    let stripped;
    let v = if global {
        v
    } else {
        let mut obj = v.as_object().cloned().unwrap_or_default();
        for key in GLOBAL_ONLY_KEYS {
            obj.remove(key);
        }
        stripped = Value::Object(obj);
        &stripped
    };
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
    if let Some(paths) = v.get("allowed_paths").and_then(|x| x.as_array()) {
        cfg.allowed_paths = paths
            .iter()
            .filter_map(|p| p.as_str().map(str::to_string))
            .collect();
    }
    if let Some(models) = v.get("models").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.models.as_object_mut() {
            for (k, val) in models {
                existing.insert(k.clone(), val.clone());
            }
        } else {
            cfg.models = v.get("models").cloned().unwrap_or_default();
        }
    }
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
        ("verify", &mut cfg.verify),
        ("xdebug", &mut cfg.xdebug),
    ] {
        if let Some(section) = v.get(key) {
            *field = section.clone();
        }
    }
    if let Some(section) = v.get("browser") {
        apply_browser(&mut cfg.browser, section);
    }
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
    if let Some(map) = v.get("tool_safety").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.tool_safety.as_object_mut() {
            for (k, val) in map {
                existing.insert(k.clone(), val.clone());
            }
        } else {
            cfg.tool_safety = Value::Object(map.clone());
        }
    }
    if let Some(map) = v.get("tool_config").and_then(|x| x.as_object()) {
        if let Some(existing) = cfg.tool_config.as_object_mut() {
            for (k, val) in map {
                match (existing.get_mut(k), val.as_object()) {
                    (Some(Value::Object(old)), Some(obj)) => {
                        for (fk, fv) in obj {
                            old.insert(fk.clone(), fv.clone());
                        }
                    }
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
    if let Some(ui) = v.get("ui") {
        apply_ui(&mut cfg.ui, ui);
    }
    if let Some(fleet) = v.get("fleet") {
        cfg.fleet = parse_fleet(fleet);
    }
    if let Some(d) = v.get("delegation") {
        apply_delegation(&mut cfg.delegation, d);
    }
    if let Some(cm) = v.get("code_map") {
        apply_code_map(&mut cfg.code_map, cm);
    }
    if let Some(cg) = v.get("code_graph") {
        apply_code_graph(&mut cfg.code_graph, cg);
    }
    if let Some(ci) = v.get("code_index") {
        apply_code_index(&mut cfg.code_index, ci);
    }
    if let Some(as_cfg) = v.get("ast_search") {
        apply_ast_search(&mut cfg.ast_search, as_cfg);
    }
    if let Some(ssh) = v.get("ssh") {
        apply_ssh(&mut cfg.ssh, ssh);
    }
    if let Some(share) = v.get("share") {
        apply_share(&mut cfg.share, share, layer);
    }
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

/// Apply one layer's `browser` section on top of the current value.
///
/// Objects merge per top-level key (project wins), and the nested `cloak`
/// object merges per key too, so a project layer can override a single
/// CloakBrowser setting without dropping the global executable path.
/// Non-object values replace the whole section.
pub fn apply_browser(cfg: &mut Value, incoming: &Value) {
    if !cfg.is_object() || !incoming.is_object() {
        *cfg = incoming.clone();
        return;
    }
    let existing = cfg.as_object_mut().expect("checked object");
    let incoming = incoming.as_object().expect("checked object");
    for (key, val) in incoming {
        match (key.as_str(), existing.get_mut(key), val.as_object()) {
            ("cloak", Some(Value::Object(old)), Some(obj)) => {
                for (ck, cv) in obj {
                    old.insert(ck.clone(), cv.clone());
                }
            }
            _ => {
                existing.insert(key.clone(), val.clone());
            }
        }
    }
}

/// Apply one layer's `code_map` section on top of the current value.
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
    if let Some(policy) = v.get("guest_policy") {
        apply_guest_policy(&mut cfg.guest_policy, policy, layer);
    }
}

/// Apply `share.guest_policy` field by field. The master `enabled` switch
/// is honoured only for [`Layer::Global`] (same scope as `share.enabled`);
pub fn apply_guest_policy(cfg: &mut super::model::GuestPolicy, v: &Value, layer: Layer) {
    let flag = |obj: &Value, key: &str| obj.get(key).and_then(Value::as_bool);
    if layer == Layer::Global
        && let Some(b) = flag(v, "enabled")
    {
        cfg.enabled = b;
    }
    if let Some(locks) = v.get("locks") {
        if let Some(b) = flag(locks, "enabled") {
            cfg.locks.enabled = b;
        }
        if let Some(b) = flag(locks, "auto_lock_on_write") {
            cfg.locks.auto_lock_on_write = b;
        }
        if let Some(n) = locks.get("manual_ttl_secs").and_then(Value::as_u64) {
            cfg.locks.manual_ttl_secs = n.clamp(60, 86_400);
        }
        if let Some(b) = flag(locks, "guest_can_lock") {
            cfg.locks.guest_can_lock = b;
        }
    }
    if let Some(neg) = v.get("negotiation") {
        if let Some(b) = flag(neg, "enabled") {
            cfg.negotiation.enabled = b;
        }
        if let Some(n) = neg.get("timeout_secs").and_then(Value::as_u64) {
            cfg.negotiation.timeout_secs = n.clamp(10, 900);
        }
        if let Some(n) = neg.get("max_patch_bytes").and_then(Value::as_u64) {
            cfg.negotiation.max_patch_bytes = (n as usize).clamp(1024, 1_000_000);
        }
    }
    if let Some(chat) = v.get("chat") {
        if let Some(b) = flag(chat, "enabled") {
            cfg.chat.enabled = b;
        }
        if let Some(b) = flag(chat, "to_model_default") {
            cfg.chat.to_model_default = b;
        }
    }
    if let Some(b) = flag(v, "expose_changes") {
        cfg.expose_changes = b;
    }
    if let Some(b) = flag(v, "expose_files") {
        cfg.expose_files = b;
    }
}

/// Apply one layer's `delegation` section on top of the current value.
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
        ui.custom_css_files
            .truncate(super::model::MAX_CUSTOM_CSS_FILES);
    }
}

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
    use super::super::model::DEFAULT_MODEL;
    use super::super::store::{self, GLOBAL_SCOPE, project_scope};
    use super::*;
    use serde_json::json;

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

        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.model, DEFAULT_MODEL);

        global(
            &db,
            json!({ "model": "openrouter/z-ai/glm-4.5", "terminal": { "shell": "bash" } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.model, "openrouter/z-ai/glm-4.5");
        assert_eq!(cfg.terminal["shell"], "bash");

        project(
            &db,
            &project_dir,
            json!({ "model": "openrouter/z-ai/glm-4.6", "permission": { "edit": "allow" } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(
            cfg.model, "openrouter/z-ai/glm-4.5",
            "a project model is ignored"
        );
        assert_eq!(cfg.permission["edit"], "allow");
        assert_eq!(cfg.terminal["shell"], "bash");

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn allowed_paths_defaults_empty_and_layers_global_project() {
        let (base, project_dir, db) = tmp("allow");

        let cfg = resolve(&db, &project_dir);
        assert!(cfg.allowed_paths.is_empty(), "default must be empty");

        global(
            &db,
            json!({ "allowed_paths": ["/home/user/hub", "/home/user/work"] }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.allowed_paths, vec!["/home/user/hub", "/home/user/work"]);

        project(
            &db,
            &project_dir,
            json!({ "allowed_paths": ["/home/user/other"] }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.allowed_paths, vec!["/home/user/other"]);

        let (base2, project_dir2, db2) = tmp("allow2");
        global(
            &db2,
            json!({ "allowed_paths": ["/home/user/hub", "/home/user/work"] }),
        );
        project(&db2, &project_dir2, json!({}));
        let cfg = resolve(&db2, &project_dir2);
        assert_eq!(cfg.allowed_paths, vec!["/home/user/hub", "/home/user/work"]);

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
        assert_eq!(cfg.ui.custom_css, "body { color: red; }");
        assert_eq!(cfg.ui.custom_css_files, vec!["a.css", "b.css"]);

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
    fn fleet_is_global_only() {
        let (base, project_dir, db) = tmp("fleet");
        global(
            &db,
            json!({ "fleet": { "enabled": true, "members": [{ "name": "a", "agent": "code", "model": "openrouter/z-ai/glm-4.5" }] } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.is_fleet_enabled());
        assert_eq!(cfg.fleet_members().len(), 1);
        assert_eq!(cfg.fleet_members()[0].name, "a");

        project(
            &db,
            &project_dir,
            json!({ "fleet": { "enabled": false, "members": [] } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.is_fleet_enabled());
        assert_eq!(cfg.fleet_members().len(), 1);

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn fleet_empty_members_and_malformed_tolerance() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "fleet": { "enabled": true, "members": [] } }),
        );
        assert!(cfg.is_fleet_enabled());
        assert!(cfg.fleet_members().is_empty());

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

    #[test]
    fn delegation_max_concurrent_layers() {
        let (base, project_dir, db) = tmp("deleg");
        global(&db, json!({ "delegation": { "max_concurrent": 5 } }));
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.delegation.max_concurrent, 5);

        project(
            &db,
            &project_dir,
            json!({ "delegation": { "max_concurrent": 7 } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.delegation.max_concurrent, 5);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn delegation_malformed_values_are_ignored_key_by_key() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "delegation": { "mode": "sometimes", "max_concurrent": 0 } }),
        );
        assert_eq!(cfg.delegation.max_concurrent, 3);
        apply(
            &mut cfg,
            &serde_json::json!({ "delegation": { "maxConcurrent": 999 } }),
        );
        assert_eq!(
            cfg.delegation.max_concurrent,
            super::super::model::MAX_DELEGATION_MAX_CONCURRENT
        );
        apply(&mut cfg, &serde_json::json!({ "delegation": "off" }));
        assert_eq!(
            cfg.delegation.max_concurrent,
            super::super::model::MAX_DELEGATION_MAX_CONCURRENT
        );
    }

    #[test]
    fn code_map_project_overrides_global() {
        let (base, project_dir, db) = tmp("codemap");
        global(&db, json!({ "code_map": { "enabled": true } }));

        let cfg = resolve(&db, &project_dir);
        assert!(cfg.code_map.enabled);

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

    #[test]
    fn code_index_project_overrides_global() {
        let (base, project_dir, db) = tmp("codeindex");
        let cfg = resolve(&db, &project_dir);
        assert!(cfg.code_index.enabled);

        global(
            &db,
            json!({ "code_index": { "enabled": false, "max_files": 2000 } }),
        );
        let cfg = resolve(&db, &project_dir);
        assert!(!cfg.code_index.enabled);
        assert_eq!(cfg.code_index.max_files, 2000);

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

    #[test]
    fn ast_search_languages_filter() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "languages": ["rs", ""] } }),
        );
        assert_eq!(cfg.ast_search.languages, vec!["rs"]);
        apply(
            &mut cfg,
            &serde_json::json!({ "ast_search": { "languages": [] } }),
        );
        assert_eq!(cfg.ast_search.languages, vec!["rs"]);
    }

    #[test]
    fn browser_merges_global_project_per_key() {
        let (base, project_dir, db) = tmp("browser-merge");
        global(
            &db,
            json!({ "browser": { "engine": "cloak", "cloak": { "executablePath": "/opt/cloak", "extraArgs": ["--a"] } } }),
        );
        project(
            &db,
            &project_dir,
            json!({ "browser": { "display": "viewer" } }),
        );

        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.browser["display"], "viewer");
        assert_eq!(cfg.browser["engine"], "cloak");
        assert_eq!(cfg.browser["cloak"]["executablePath"], "/opt/cloak");
        assert_eq!(cfg.browser["cloak"]["extraArgs"], json!(["--a"]));

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn browser_cloak_merges_per_key_and_replaces_extra_args() {
        let (base, project_dir, db) = tmp("browser-cloak");
        global(
            &db,
            json!({ "browser": { "engine": "cloak", "cloak": { "executablePath": "/opt/cloak", "extraArgs": ["--a"] } } }),
        );
        project(
            &db,
            &project_dir,
            json!({ "browser": { "cloak": { "extraArgs": ["--b"] } } }),
        );

        let cfg = resolve(&db, &project_dir);
        assert_eq!(cfg.browser["cloak"]["executablePath"], "/opt/cloak");
        assert_eq!(cfg.browser["cloak"]["extraArgs"], json!(["--b"]));

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn browser_non_object_section_replaces() {
        let mut cfg = ResolvedConfig::default();
        apply(
            &mut cfg,
            &json!({ "browser": { "engine": "cloak", "cloak": { "executablePath": "/opt/cloak" } } }),
        );
        apply(&mut cfg, &json!({ "browser": "off" }));
        assert_eq!(cfg.browser, json!("off"));

        let mut cfg = ResolvedConfig::default();
        apply(&mut cfg, &json!({ "browser": "off" }));
        apply(&mut cfg, &json!({ "browser": { "display": "viewer" } }));
        assert_eq!(cfg.browser, json!({ "display": "viewer" }));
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
        assert_eq!(map.custom_description("bash"), Some("global bash"));
        assert!(!map.is_enabled("rm"), "untouched project-wise");
        assert_eq!(map.custom_description("grep"), Some("project grep"));

        apply(
            &mut cfg,
            &serde_json::json!({ "tool_config": { "rm": null } }),
        );
        let map = crate::tool_config::ToolConfigMap::parse(&cfg.tool_config);
        assert!(map.is_enabled("rm"), "null resets to default (enabled)");
    }
}
