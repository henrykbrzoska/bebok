//! Built-in code index routes:
//!
//! - `GET  /code-index/status?directory=`  -> `{ ok, status, files, symbols, directory }`
//! - `POST /code-index/search?directory=`  body `{ query, limit?, extension? }`
//!   -> `{ ok, results: [{ path, score }], directory }` (or `{ ok: false, error }`)
//! - `POST /code-index/rebuild?directory=` -> status snapshot after the kick
//!
//! The payloads keep the shape of the former `bebok-index` plugin, whose
//! `/plugins/bebok-index/*` routes forward here for one release
//! (see [`super::plugins`]). Gated on `code_index.enabled`: a disabled
//! project answers `status: "disabled"` and never touches the disk.

use axum::Json;
use axum::extract::{Query, State};
use axum::response::Response;
use bebok_core::code_index::{CodeIndexManager, DEFAULT_LIMIT, IndexSettings};
use serde::Deserialize;

use crate::error::err_response;
use crate::routes::common::DirectoryQuery;
use crate::state::AppState;

/// `POST /code-index/search` body.
#[derive(Debug, Default, Deserialize)]
pub struct CodeIndexSearchBody {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub extension: Option<String>,
}

async fn resolve(
    state: &AppState,
    directory: &str,
) -> Result<(std::path::PathBuf, IndexSettings), Response> {
    let instance = state
        .store
        .get_or_create_instance(directory)
        .await
        .map_err(|e| err_response(&e))?;
    let settings = IndexSettings::from_config(&instance.config_snapshot());
    Ok((instance.root.clone(), settings))
}

/// `GET /code-index/status?directory=`.
pub async fn status(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, Response> {
    let (root, settings) = resolve(&state, &q.directory).await?;
    Ok(Json(CodeIndexManager::global().status(&root, settings)))
}

/// `POST /code-index/search?directory=`.
pub async fn search(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
    body: Option<Json<CodeIndexSearchBody>>,
) -> Result<Json<serde_json::Value>, Response> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let (root, settings) = resolve(&state, &q.directory).await?;
    if body.query.trim().is_empty() {
        return Ok(Json(serde_json::json!({
            "ok": false,
            "error": "query is required and must not be empty",
        })));
    }
    Ok(Json(
        CodeIndexManager::global()
            .search(
                &root,
                settings,
                &body.query,
                body.extension.as_deref(),
                body.limit.unwrap_or(DEFAULT_LIMIT),
            )
            .await,
    ))
}

/// `POST /code-index/rebuild?directory=`.
pub async fn rebuild(
    State(state): State<AppState>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Json<serde_json::Value>, Response> {
    let (root, settings) = resolve(&state, &q.directory).await?;
    Ok(Json(CodeIndexManager::global().rebuild(&root, settings)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    pub(crate) fn state_for(base: &std::path::Path) -> AppState {
        AppState {
            store: bebok_core::InstanceStore::with_data_dir(base.join("data")),
            #[cfg(not(target_os = "android"))]
            ptys: Arc::new(bebok_pty::PtyManager::new()),
            debug: Arc::new(bebok_core::DebugLog::new(base.join("debug.log"))),
            llm_trace: Arc::new(bebok_core::LlmTrace::new(2)),
            remote_extensions: Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
            command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
            copilot_logins: Default::default(),
            batches: Arc::new(bebok_core::BatchStore::new()),
        }
    }

    fn query(dir: &str) -> DirectoryQuery {
        DirectoryQuery {
            directory: dir.to_string(),
            scope: None,
            replace: None,
        }
    }

    #[tokio::test]
    async fn status_search_rebuild_without_any_plugin() {
        let base = std::env::temp_dir().join(format!("bebok-ci-route-{}", uuid::Uuid::new_v4()));
        let project = base.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src").join("lib.rs"), "fn routeprobefn() {}").unwrap();
        let dir = project.to_str().unwrap().to_string();
        let state = state_for(&base);

        let s = status(State(state.clone()), Query(query(&dir)))
            .await
            .unwrap();
        assert_eq!(s["ok"], true);
        // Default config: the index is on (unless the kill-switch is set).
        if bebok_core::code_index::indexing_disabled() {
            assert_eq!(s["status"], "disabled");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        assert_ne!(s["status"], "disabled", "{}", s.0);

        let empty = search(
            State(state.clone()),
            Query(query(&dir)),
            Some(Json(CodeIndexSearchBody::default())),
        )
        .await
        .unwrap();
        assert_eq!(empty["ok"], false);

        let hits = search(
            State(state.clone()),
            Query(query(&dir)),
            Some(Json(CodeIndexSearchBody {
                query: "routeprobefn".to_string(),
                limit: Some(3),
                extension: Some("rs".to_string()),
            })),
        )
        .await
        .unwrap();
        assert_eq!(hits["ok"], true, "{}", hits.0);
        assert_eq!(hits["results"][0]["path"], "src/lib.rs");

        let r = rebuild(State(state.clone()), Query(query(&dir)))
            .await
            .unwrap();
        assert_eq!(r["ok"], true);

        let _ = std::fs::remove_dir_all(&base);
    }
}
