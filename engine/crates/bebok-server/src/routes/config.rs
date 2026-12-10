//! Config routes: `GET /config` + `PUT /config` (resolved view + deltas).

use axum::Json;
use axum::extract::{Query, State};
use axum::response::IntoResponse;

use bebok_core::error::CoreError;
use bebok_core::{Instance, Runtimes};

use crate::error::{ApiError, err_response};
use crate::routes::common::DirectoryQuery;
use crate::state::AppState;

/// Build the full `GET /config` payload: the resolved view plus the raw JSON
/// document of each config **scope** (the storage is `bebok.db`, there are no
/// config files any more).
///
/// `scopes` carries each scope's stored JSON with credentials removed, so
/// the GUI's raw JSON editor can edit *actual* stored text (the resolved
/// `config` is merged and cannot be written back):
/// `scopes.global` = the `global` scope, `scopes.project` = the
/// `project:<directory>` scope — each `{ scope, exists, content }`.
fn config_response(instance: &Instance) -> serde_json::Value {
    use bebok_core::config;
    let cfg = instance.config_snapshot();
    let mut discovered = bebok_core::skills::discover(&instance.root);
    bebok_core::skills::apply_toggles(&mut discovered, Some(&cfg.skills));
    let servers = instance.mcp.status();
    let agents = instance.agent_infos();
    let tool_entries = crate::routes::tools::tool_entries(instance);

    let db = instance.config_db_path().to_path_buf();
    let scope_doc = |scope: String| {
        let exists = config::store::read_scope_at(&db, &scope)
            .map(|m| !m.is_empty())
            .unwrap_or(false);
        if !exists {
            return serde_json::json!({
                "scope": scope,
                "exists": false,
                "content": "{}",
            });
        }
        let mut parsed = config::store::read_scope_at(&db, &scope)
            .map(serde_json::Value::Object)
            .unwrap_or_else(|| serde_json::json!({}));
        redact_secrets(&mut parsed);
        let content = serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| "{}".into());
        serde_json::json!({
            "scope": scope,
            "exists": true,
            "content": content,
        })
    };

    // The top-level `config.api_key` is a fallback for every provider that
    // needs a key (see `bebok_core::provider::build_provider`). Surface this
    // so the GUI can filter providers/models correctly even when only the
    // top-level key is set (no per-provider key or env var).
    let config_api_key = cfg.api_key.clone().filter(|s| !s.trim().is_empty());

    let mut response = serde_json::json!({
        "config": cfg,
        "providers": cfg
            .resolved_providers()
            .iter()
            .map(|spec| {
                let mut v = serde_json::to_value(spec).unwrap_or(serde_json::json!({}));
                v["has_key"] = serde_json::json!(
                    spec.has_key() || config_api_key.is_some()
                );
                v
            })
            .collect::<Vec<_>>(),
        "skills": discovered.skills,
        "tools": tool_entries,
        "mcp": servers,
        "agents": agents,
        "runtimes": Runtimes::from_config(&cfg.runtimes),
        "scopes": {
            "global": scope_doc(config::GLOBAL_SCOPE.to_string()),
            "project": scope_doc(config::project_scope(&instance.root)),
        },
    });
    redact_secrets(&mut response);
    response
}

fn secret_field(name: &str) -> bool {
    let key = name.to_ascii_lowercase().replace('-', "_");
    key == "api_key"
        || key == "x_api_key"
        || key == "authorization"
        || key == "access_token"
        || key == "refresh_token"
        || key == "password"
        || key == "secret"
        || key.ends_with("_secret")
        || key.ends_with("_token")
}

fn redact_secrets(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            for (key, field) in object {
                if secret_field(key) {
                    *field = serde_json::Value::Null;
                } else {
                    redact_secrets(field);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_secrets(item);
            }
        }
        _ => {}
    }
}

/// A null secret returned by GET /config is an unchanged placeholder on PUT.
/// Restore it from the selected layer, matching provider entries by name so a
/// reordered form cannot assign one provider's key to another.
fn restore_secrets(incoming: &mut serde_json::Value, previous: &serde_json::Value) {
    match incoming {
        serde_json::Value::Object(object) => {
            for (key, field) in object {
                let Some(old) = previous.get(key) else {
                    continue;
                };
                if secret_field(key) {
                    if field.is_null() {
                        *field = old.clone();
                    }
                } else {
                    restore_secrets(field, old);
                }
            }
        }
        serde_json::Value::Array(items) => {
            let Some(old_items) = previous.as_array() else {
                return;
            };
            for (index, item) in items.iter_mut().enumerate() {
                let old = match item.get("name").and_then(|name| name.as_str()) {
                    Some(name) => old_items
                        .iter()
                        .find(|old| old.get("name").and_then(|n| n.as_str()) == Some(name)),
                    None => old_items.get(index),
                };
                if let Some(old) = old {
                    restore_secrets(item, old);
                }
            }
        }
        _ => {}
    }
}

/// `GET /config?directory=` -> resolved config view (config + skills + mcp + agents).
pub async fn get_config(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    Ok(Json(config_response(&instance)))
}

/// Top-level keys that only the `global` scope may hold: one provider
/// configuration is shared by every project.
const GLOBAL_ONLY_KEYS: [&str; 2] = ["providers", "api_key"];

/// Global-only model-selection keys: a project-scope write of these is
/// redirected to the `global` scope instead of being rejected, so pickers that
/// still send them per project keep working (project values are ignored on
/// load anyway, see `bebok_core::config::GLOBAL_ONLY_KEYS`).
const REDIRECT_TO_GLOBAL_KEYS: [&str; 4] = ["model", "models", "fleet", "delegation"];

/// `share.*` keys that only the `global` scope may hold: the tunnel binary
/// and the master toggle are machine-wide settings.
const GLOBAL_ONLY_SHARE_KEYS: [&str; 2] = ["share.enabled", "share.ngrok_authtoken"];

/// `PUT /config?directory=[&scope=global][&replace=true]` -> write a config
/// delta to a scope in `bebok.db` and reload. `providers` / `api_key` are
/// accepted only with `scope=global` (400 otherwise); `model` / `models` /
/// `fleet` / `delegation` sent to a project scope are written to `global`. Returns the resolved
/// config view (same shape as `GET /config`).
pub async fn put_config(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(mut delta): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    use bebok_core::config;
    if !delta.is_object() {
        return Err(ApiError::bad_request("config delta must be a JSON object").into_response());
    }

    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    // Capture the previous skills/yolo so we can surface what changed.
    let old_cfg = instance.config_snapshot();

    // Capture the incoming fleet/providers before the global-only redirect
    // below moves `fleet` out of the project delta: the model-availability
    // check runs against the pre-write config plus any providers carried by
    // this same (combined global) write.
    let fleet_delta = delta.get("fleet").cloned();
    let providers_delta = delta.get("providers").cloned();

    // `?scope=global` writes the `global` scope; default (or `project`) writes
    // this directory's `project:<dir>` scope. A full-object body from the raw
    // JSON editor replaces the whole scope (keys absent from the body are
    // deleted); partial bodies merge top-level keys.
    let scope_global = q.scope.as_deref() == Some("global");
    let replace = q.replace.unwrap_or(false);
    if !scope_global {
        if let Some(key) = GLOBAL_ONLY_KEYS
            .iter()
            .find(|k| delta.get(**k).is_some_and(|v| !v.is_null()))
        {
            return Err(ApiError::bad_request(format!(
                "'{key}' is global-only (providers are shared by all projects); use ?scope=global"
            ))
            .into_response());
        }
        if let Some(share) = delta.get("share").and_then(|v| v.as_object())
            && let Some(key) = GLOBAL_ONLY_SHARE_KEYS.iter().find(|k| {
                let field = k.strip_prefix("share.").unwrap_or(*k);
                share.get(field).is_some_and(|v| !v.is_null())
            })
        {
            return Err(ApiError::bad_request(format!(
                "'{key}' is global-only (the share tunnel is a machine-wide setting); use ?scope=global"
            ))
            .into_response());
        }
    }
    let db = instance.config_db_path().to_path_buf();

    // Model selection is global-only: move those keys out of a project delta
    // and write them to the `global` scope (`models` merges per agent).
    let mut redirected = false;
    if !scope_global && let Some(obj) = delta.as_object_mut() {
        let mut global_delta = serde_json::Map::new();
        for key in REDIRECT_TO_GLOBAL_KEYS {
            if let Some(v) = obj.remove(key) {
                global_delta.insert(key.to_string(), v);
            }
        }
        if !global_delta.is_empty() {
            if let Some(incoming) = global_delta.get("models").and_then(|m| m.as_object()) {
                let mut merged = config::store::read_scope_at(&db, config::GLOBAL_SCOPE)
                    .and_then(|g| g.get("models").and_then(|m| m.as_object().cloned()))
                    .unwrap_or_default();
                for (k, v) in incoming {
                    if v.is_null() {
                        merged.remove(k);
                    } else {
                        merged.insert(k.clone(), v.clone());
                    }
                }
                global_delta.insert("models".to_string(), serde_json::Value::Object(merged));
            }
            config::write_global_delta_at(&db, &serde_json::Value::Object(global_delta))
                .map_err(|e| err_response(&CoreError::Other(e)))?;
            redirected = true;
        }
    }

    let scope_id = if scope_global {
        config::GLOBAL_SCOPE.to_string()
    } else {
        config::project_scope(&instance.root)
    };

    // The previous scope, read from the database (never from a file).
    let previous = config::store::read_scope_at(&db, &scope_id)
        .map(serde_json::Value::Object)
        .unwrap_or_else(|| serde_json::json!({}));
    restore_secrets(&mut delta, &previous);

    // `skills` is a toggle map: merge the incoming keys into the existing
    // section instead of replacing it, so flipping one skill off does not
    // silently re-enable every skill that was previously turned off (the
    // panel sends single-key deltas like `{"skills": {"code-index": false}}`).
    if !replace && let Some(incoming) = delta.get("skills").and_then(|s| s.as_object()) {
        let mut merged = previous
            .get("skills")
            .and_then(|s| s.as_object().cloned())
            .unwrap_or_default();
        for (k, v) in incoming {
            merged.insert(k.clone(), v.clone());
        }
        if let Some(obj) = delta.as_object_mut() {
            obj.insert("skills".to_string(), serde_json::Value::Object(merged));
        }
    }

    // `tool_config` is a per-tool map: deep-merge the incoming entries into
    // the existing section so patching one tool does not wipe the others
    // (each per-tool entry merges field-by-field; a null removes the tool).
    if !replace && let Some(incoming) = delta.get("tool_config").and_then(|s| s.as_object()) {
        let mut merged = previous
            .get("tool_config")
            .and_then(|s| s.as_object().cloned())
            .unwrap_or_default();
        for (name, value) in incoming {
            if value.is_null() {
                merged.remove(name);
                continue;
            }
            let mut entry = merged
                .get(name)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(patch) = value.as_object() {
                for (k, v) in patch {
                    entry.insert(k.clone(), v.clone());
                }
            } else {
                entry.insert("enabled".to_string(), value.clone());
            }
            merged.insert(name.clone(), serde_json::Value::Object(entry));
        }
        if let Some(obj) = delta.as_object_mut() {
            obj.insert("tool_config".to_string(), serde_json::Value::Object(merged));
        }
    }

    // `share` is split across scopes (`enabled` / `ngrok_authtoken` global,
    // the rest per project): merge per field so toggling `enabled` does not
    // wipe the stored authtoken (and a project patch keeps its other keys).
    // A null field removes it.
    if !replace && let Some(incoming) = delta.get("share").and_then(|s| s.as_object()) {
        let mut merged = previous
            .get("share")
            .and_then(|s| s.as_object().cloned())
            .unwrap_or_default();
        for (k, v) in incoming {
            if v.is_null() {
                merged.remove(k);
            } else if k == "guest_policy" {
                // Nested sections (`locks`, `negotiation`, `chat`) merge per
                // field too, so one toggle does not reset its siblings.
                let mut base = merged.remove(k).unwrap_or(serde_json::json!({}));
                deep_merge(&mut base, v);
                merged.insert(k.clone(), base);
            } else {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(obj) = delta.as_object_mut() {
            obj.insert("share".to_string(), serde_json::Value::Object(merged));
        }
    }

    let write = if replace {
        if scope_global {
            config::write_full_global_at(&db, &delta)
        } else {
            config::write_full_project_at(&db, &instance.root, &delta)
        }
    } else if scope_global {
        config::write_global_delta_at(&db, &delta)
    } else {
        config::write_project_delta_at(&db, &instance.root, &delta)
    };
    write.map_err(|e| err_response(&CoreError::Other(e)))?;

    // Every project inherits the global scope: refresh the other instances.
    if scope_global || redirected {
        state.store.reload_all_instances().await;
    }
    let instance = state
        .store
        .reload_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    let cfg = instance.config_snapshot();

    // Environment-change notes for the next prompt's context.
    if delta.get("skills").is_some() {
        for note in skills_diff_notes(&old_cfg.skills, &cfg.skills) {
            instance.add_context_note(note);
        }
    }
    if delta.get("verify").is_some() && old_cfg.frontend_verify() != cfg.frontend_verify() {
        instance.add_context_note(format!(
            "Frontend verification policy changed to '{}' (verify.frontend)",
            cfg.frontend_verify().as_str()
        ));
    }
    if delta.get("yolo").is_some() {
        instance.add_context_note(format!(
            "YOLO mode was {} (permission prompts {} bypassed)",
            if cfg.yolo { "enabled" } else { "disabled" },
            if cfg.yolo { "now" } else { "no longer" }
        ));
    }
    // Fleet models that are not listed by any provider are saved as-is (the
    // write is never rejected), but the next prompt gets a note so the
    // orchestrator knows sub-agents may fall back to another fleet model.
    // `fleet_delta` was captured before the global-only redirect moved the
    // key out of a project delta; `providers_delta` covers a combined
    // global write that adds the model in the same request.
    if let Some(fleet) = &fleet_delta {
        for note in fleet_model_warnings(fleet, &old_cfg, providers_delta.as_ref()) {
            instance.add_context_note(note);
        }
    }

    Ok(Json(config_response(&instance)))
}

/// `POST /config/copy?directory=<target>` with `{ "source_directory": "<source>" }`
/// -> replace the target's project scope with the source's project scope.
///
/// The copy happens server-side so stored secrets travel DB-to-DB and never
/// pass through the redacted `GET /config` view. Global-only keys
/// ([`bebok_core::config::GLOBAL_ONLY_KEYS`] and the global-only `share.*`
/// fields) are stripped from the copied project scope; the model-selection
/// keys present in the `global` scope are re-written there as a delta. Returns
/// the target's resolved config view (same shape as `GET /config`).
pub async fn copy_config(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    use bebok_core::config;
    let Some(body) = body.as_object() else {
        return Err(ApiError::bad_request("body must be a JSON object").into_response());
    };
    let source_directory = body
        .get("source_directory")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("'source_directory' must be a non-empty string").into_response()
        })?
        .to_string();

    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;

    let source_path = std::path::PathBuf::from(&source_directory);
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if canon(&source_path) == canon(&instance.root) {
        return Err(
            ApiError::bad_request("source and target project are the same").into_response(),
        );
    }

    let db = instance.config_db_path().to_path_buf();
    let mut project =
        config::store::read_scope_at(&db, &config::project_scope(&source_path)).unwrap_or_default();
    for key in config::GLOBAL_ONLY_KEYS {
        project.remove(key);
    }
    let drop_share = match project.get_mut("share") {
        Some(serde_json::Value::Object(share)) => {
            for key in GLOBAL_ONLY_SHARE_KEYS {
                share.remove(key.strip_prefix("share.").unwrap_or(key));
            }
            share.is_empty()
        }
        _ => false,
    };
    if drop_share {
        project.remove("share");
    }

    let global = config::store::read_scope_at(&db, config::GLOBAL_SCOPE).unwrap_or_default();
    let model_delta: serde_json::Map<String, serde_json::Value> = REDIRECT_TO_GLOBAL_KEYS
        .iter()
        .filter_map(|k| global.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect();

    if project.is_empty() && model_delta.is_empty() {
        return Err(ApiError::bad_request("source project has no config to copy").into_response());
    }

    let wrote_global = !model_delta.is_empty();
    if wrote_global {
        config::write_global_delta_at(&db, &serde_json::Value::Object(model_delta))
            .map_err(|e| err_response(&CoreError::Other(e)))?;
    }
    config::write_full_project_at(&db, &instance.root, &serde_json::Value::Object(project))
        .map_err(|e| err_response(&CoreError::Other(e)))?;

    if wrote_global {
        state.store.reload_all_instances().await;
    }
    let instance = state
        .store
        .reload_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    Ok(Json(config_response(&instance)))
}

/// Recursive object merge: `patch` keys overwrite `base`, nested objects
/// merge, a `null` removes the key. Non-objects replace wholesale.
fn deep_merge(base: &mut serde_json::Value, patch: &serde_json::Value) {
    match (base.as_object_mut(), patch.as_object()) {
        (Some(b), Some(p)) => {
            for (k, v) in p {
                if v.is_null() {
                    b.remove(k);
                } else if let Some(existing) = b.get_mut(k)
                    && existing.is_object()
                    && v.is_object()
                {
                    deep_merge(existing, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        _ => *base = patch.clone(),
    }
}

/// Warn about fleet members whose model is not listed by any provider.
///
/// A model counts as available when `old_cfg.is_model_available(model)` holds
/// (the pre-write resolved config) or when it appears in `providers[].models`
/// of the incoming delta (a combined global write that adds the provider and
/// the fleet in one request). Empty models and the `heavy` alias (the
/// parent's own model) never warn. Pure: no I/O, so it is unit-testable.
fn fleet_model_warnings(
    fleet: &serde_json::Value,
    old_cfg: &bebok_core::config::ResolvedConfig,
    delta_providers: Option<&serde_json::Value>,
) -> Vec<String> {
    let Some(members) = fleet.get("members").and_then(|m| m.as_array()) else {
        return Vec::new();
    };
    // Model ids (`provider/model`) carried by the incoming providers delta.
    let mut delta_models: Vec<String> = Vec::new();
    if let Some(providers) = delta_providers.and_then(|p| p.as_array()) {
        for provider in providers {
            let Some(name) = provider.get("name").and_then(|n| n.as_str()) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            if let Some(models) = provider.get("models").and_then(|m| m.as_array()) {
                for model in models.iter().filter_map(|m| m.as_str()) {
                    let model = model.trim();
                    if !model.is_empty() {
                        delta_models.push(format!("{name}/{model}"));
                    }
                }
            }
        }
    }
    let mut warnings = Vec::new();
    for member in members {
        let model = member
            .get("model")
            .and_then(|m| m.as_str())
            .map(str::trim)
            .unwrap_or("");
        if model.is_empty() || model.eq_ignore_ascii_case("heavy") {
            continue;
        }
        if old_cfg.is_model_available(model)
            || delta_models.iter().any(|m| m.eq_ignore_ascii_case(model))
        {
            continue;
        }
        let name = member
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("(unnamed)");
        warnings.push(format!(
            "Fleet member '{name}' model '{model}' is not in providers[].models ({model}); \
             sub-agents may fall back to another fleet model until the provider model list is updated."
        ));
    }
    warnings
}

/// Diff two `skills` config sections and produce "skill X enabled/disabled"
/// notes for every skill whose toggle state changed.
fn skills_diff_notes(old: &serde_json::Value, new: &serde_json::Value) -> Vec<String> {
    use std::collections::BTreeSet;
    let old_map = old.as_object();
    let new_map = new.as_object();
    let keys: BTreeSet<String> = old_map
        .into_iter()
        .chain(new_map)
        .flat_map(|m| m.keys().cloned())
        .collect();
    let mut notes = Vec::new();
    for key in keys {
        let before = old_map.and_then(|m| m.get(&key)).and_then(|v| v.as_bool());
        let after = new_map.and_then(|m| m.get(&key)).and_then(|v| v.as_bool());
        if before != after {
            notes.push(format!(
                "skill '{key}' was {} (its instructions {} in context)",
                if after == Some(true) {
                    "enabled"
                } else {
                    "disabled"
                },
                if after == Some(true) {
                    "are now"
                } else {
                    "are no longer"
                }
            ));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::common::remove_test_dir;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn restores_redacted_provider_keys_by_name() {
        let old = serde_json::json!({"providers": [
            {"name": "first", "api_key": "first-secret"},
            {"name": "second", "api_key": "second-secret"}
        ]});
        let mut incoming = serde_json::json!({"providers": [
            {"name": "second", "api_key": null},
            {"name": "first", "api_key": null},
            {"name": "new", "api_key": null}
        ]});
        restore_secrets(&mut incoming, &old);
        assert_eq!(incoming["providers"][0]["api_key"], "second-secret");
        assert_eq!(incoming["providers"][1]["api_key"], "first-secret");
        assert!(incoming["providers"][2]["api_key"].is_null());
    }

    fn cfg_with_provider(name: &str, models: &[&str]) -> bebok_core::config::ResolvedConfig {
        bebok_core::config::ResolvedConfig {
            providers: vec![bebok_llm::ProviderSpec {
                name: name.to_string(),
                models: models.iter().map(|m| m.to_string()).collect(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn fleet_model_warnings_flags_unlisted_model() {
        let old_cfg = cfg_with_provider("deepseek", &["deepseek-chat"]);
        let fleet = serde_json::json!({"members": [
            {"name": "scout", "agent": "code", "model": "deepseek/deepseek-v4-flash"}
        ]});
        let warnings = fleet_model_warnings(&fleet, &old_cfg, None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("'scout'"), "{}", warnings[0]);
        assert!(
            warnings[0].contains("'deepseek/deepseek-v4-flash'"),
            "{}",
            warnings[0]
        );
        assert!(
            warnings[0].contains("providers[].models"),
            "{}",
            warnings[0]
        );
    }

    #[test]
    fn fleet_model_warnings_accepts_old_cfg_and_delta_providers() {
        let old_cfg = cfg_with_provider("deepseek", &["deepseek-chat"]);
        let fleet = serde_json::json!({"members": [
            {"name": "a", "agent": "code", "model": "deepseek/deepseek-chat"},
            {"name": "b", "agent": "ask", "model": "openai/gpt-4o-mini"}
        ]});
        let delta_providers = serde_json::json!([
            {"name": "openai", "models": ["gpt-4o-mini"]}
        ]);
        assert!(fleet_model_warnings(&fleet, &old_cfg, Some(&delta_providers)).is_empty());
        // Without the delta providers, member b is unlisted.
        let warnings = fleet_model_warnings(&fleet, &old_cfg, None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("'b'"), "{}", warnings[0]);
    }

    #[test]
    fn fleet_model_warnings_skips_empty_heavy_and_missing_members() {
        let old_cfg = bebok_core::config::ResolvedConfig::default();
        let fleet = serde_json::json!({"members": [
            {"name": "a", "agent": "code", "model": ""},
            {"name": "b", "agent": "ask", "model": "heavy"},
            {"name": "c", "agent": "plan", "model": "HEAVY"}
        ]});
        assert!(fleet_model_warnings(&fleet, &old_cfg, None).is_empty());
        assert!(fleet_model_warnings(&serde_json::json!({}), &old_cfg, None).is_empty());
        assert!(
            fleet_model_warnings(&serde_json::json!({"members": []}), &old_cfg, None).is_empty()
        );
    }

    /// The copilot OAuth client secret is a `_secret` key under `extra`: it must
    /// never leave the engine, and the null placeholder a client echoes back on
    /// `PUT /config` must restore the stored value instead of wiping it.
    #[test]
    fn copilot_client_secret_is_redacted_and_restored() {
        let old = serde_json::json!({"providers": [{
            "name": "copilot",
            "extra": {"oauth_client_id": "Iv1.test", "oauth_client_secret": "gh-secret-443"}
        }]});
        let mut shown = old.clone();
        redact_secrets(&mut shown);
        assert!(shown["providers"][0]["extra"]["oauth_client_secret"].is_null());
        assert_eq!(
            shown["providers"][0]["extra"]["oauth_client_id"],
            "Iv1.test"
        );
        assert!(!shown.to_string().contains("gh-secret-443"));

        let mut incoming = shown.clone();
        restore_secrets(&mut incoming, &old);
        assert_eq!(
            incoming["providers"][0]["extra"]["oauth_client_secret"],
            "gh-secret-443"
        );
    }

    #[tokio::test]
    async fn config_route_never_returns_api_keys() {
        let base = std::env::temp_dir().join(format!("bebok-config-http-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let state = AppState {
            store: bebok_core::InstanceStore::with_data_dir(base.join("data")),
            #[cfg(not(target_os = "android"))]
            ptys: Arc::new(bebok_pty::PtyManager::new()),
            debug: Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
            llm_trace: Arc::new(bebok_core::LlmTrace::new(2)),
            remote_extensions: Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
            command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: Arc::new(bebok_core::BatchStore::new()),
        };
        bebok_core::config::store::write_delta_at(
            &state.store.config_db_path(),
            bebok_core::config::GLOBAL_SCOPE,
            &serde_json::json!({
                "api_key": "root-secret-443",
                "providers": [{ "name": "openai", "api_key": "provider-secret-443" }],
            }),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                crate::routes::build_api_router().with_state(state),
            )
            .await
            .unwrap();
        });
        let directory = root
            .to_string_lossy()
            .replace('\\', "%5C")
            .replace(':', "%3A")
            .replace('/', "%2F");
        // The API router carries the capability-token layer (F0-5): present the
        // engine token so the assertions below exercise redaction, not auth.
        let auth = crate::auth::token();
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET /config?directory={directory} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {auth}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        for secret in ["root-secret-443", "provider-secret-443"] {
            assert!(!response.contains(secret), "leaked {secret}");
        }
        assert!(response.contains("has_key"));
        server.abort();
        remove_test_dir(&base);
    }
}
