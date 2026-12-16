use axum::Json;
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use serde::Deserialize;

use crate::error::{ApiError, err_response};
use crate::state::AppState;

/// `GET /fs/tree?directory=&path=` and `GET /fs/file?directory=&path=` query.
#[derive(Deserialize)]
pub struct FsQuery {
    pub directory: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub binary: bool,
}

fn media_type_from_path(rel: &str) -> &'static str {
    let ext = std::path::Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "tiff" | "tif" => "image/tiff",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "gz" | "gzip" => "application/gzip",
        "wasm" => "application/wasm",
        "txt" | "md" | "rs" | "ts" | "js" | "py" | "go" | "java" | "c" | "cpp" | "h" | "css"
        | "html" | "toml" | "yaml" | "yml" | "sh" | "bat" | "cmd" | "ps1" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// `GET /fs/tree?directory=&path=` -> immediate children of `path` (lazy,
/// gitignore-aware). The client expands a directory by requesting its path.
pub async fn fs_tree(
    State(state): State<AppState>,
    Query(q): Query<FsQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_deref().unwrap_or(".");
    bebok_core::explorer::validate_rel(&instance.root, rel)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let entries = bebok_core::explorer::list_children(&instance.root, rel);
    instance.symbols.refresh_in_background(&instance.root);
    Ok(Json(serde_json::json!({ "path": rel, "entries": entries })))
}

/// `GET /fs/file?directory=&path=` -> file content (for the viewer/diffs).
pub async fn fs_file(
    State(state): State<AppState>,
    Query(q): Query<FsQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_deref().unwrap_or(".");
    bebok_core::explorer::validate_rel(&instance.root, rel)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    if q.binary {
        read_binary(&instance.root, rel)
    } else {
        match bebok_core::explorer::read_file_text(&instance.root, rel) {
            Ok(text) => Ok(Json(serde_json::json!({ "path": rel, "content": text }))),
            Err(e) if is_likely_binary_error(&e) => read_binary(&instance.root, rel),
            Err(e) => Err(ApiError::bad_request(e.to_string()).into_response()),
        }
    }
}

fn read_binary(
    root: &std::path::Path,
    rel: &str,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    use base64::Engine as _;
    let bytes = bebok_core::explorer::read_file_bytes(root, rel)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let media_type = media_type_from_path(rel);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(Json(serde_json::json!({
        "path": rel,
        "content": encoded,
        "binary": true,
        "media_type": media_type,
    })))
}

fn is_likely_binary_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("utf-8") || lower.contains("utf8") || lower.contains("invalid")
}

/// `GET /fs/extract?directory=&path=&pages=` query.
#[derive(Deserialize)]
pub struct FsExtractQuery {
    pub directory: String,
    pub path: String,
    #[serde(default)]
    pub pages: Option<String>,
}

fn status_text(status: axum::http::StatusCode, msg: impl Into<String>) -> axum::response::Response {
    let mut body = msg.into();
    body.push('\n');
    (status, body).into_response()
}

fn doc_error_response(e: bebok_tools::doc_extract::DocError) -> axum::response::Response {
    use axum::http::StatusCode;
    use bebok_tools::doc_extract::DocError;
    let status = match &e {
        DocError::BadRange(_) => StatusCode::BAD_REQUEST,
        DocError::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
        DocError::Encrypted | DocError::Corrupt(_) | DocError::Unsupported => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
    };
    status_text(status, e.to_string())
}

/// `GET /fs/extract?directory=&path=&pages=` -> plain text extracted from a
/// document (PDF, DOCX, XLSX, PPTX, ODT, RTF, EPUB) for the Explorer preview.
pub async fn fs_extract(
    State(state): State<AppState>,
    Query(q): Query<FsExtractQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    use axum::http::StatusCode;
    use bebok_tools::doc_extract::{MAX_INPUT_BYTES, PageWindow, cache, sniff};

    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_str();
    bebok_core::explorer::validate_rel(&instance.root, rel)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let abs = bebok_tools::resolve_in_root(&instance.root, rel)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let window = PageWindow::parse(q.pages.as_deref().unwrap_or(""))
        .map_err(|e| ApiError::bad_request(e.to_string()).into_response())?;

    let meta = tokio::fs::metadata(&abs)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to stat {rel}: {e}")).into_response())?;
    if !meta.is_file() {
        return Err(ApiError::bad_request(format!("not a file: {rel}")).into_response());
    }
    if meta.len() > MAX_INPUT_BYTES as u64 {
        return Err(status_text(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "document is too large: {} bytes (max {} MB)",
                meta.len(),
                MAX_INPUT_BYTES / 1024 / 1024
            ),
        ));
    }
    let bytes = tokio::fs::read(&abs)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read {rel}: {e}")).into_response())?;
    let Some(kind) = sniff(&bytes) else {
        return Err(status_text(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("not a supported document: {rel}"),
        ));
    };

    let joined = tokio::task::spawn_blocking(move || {
        let extracted = cache::load(kind, &bytes)?;
        let text = extracted.render(&window)?;
        Ok::<_, bebok_tools::doc_extract::DocError>((extracted, text))
    })
    .await
    .map_err(|e| ApiError::internal(format!("extraction task failed: {e}")).into_response())?;
    let (extracted, text) = joined.map_err(doc_error_response)?;

    Ok(Json(serde_json::json!({
        "path": rel,
        "kind": kind.label(),
        "media_type": kind.media_type(),
        "title": extracted.title,
        "units": extracted.units.len(),
        "unit_name": kind.unit_name(),
        "has_text": extracted.has_text(),
        "text": text,
        "warnings": extracted.warnings,
    })))
}

/// `PUT /fs/file?directory=&path=` -> save file content (explorer edit mode).
pub async fn fs_file_write(
    State(state): State<AppState>,
    Query(q): Query<FsQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_deref().unwrap_or(".");
    let content = body
        .get("content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| ApiError::bad_request("missing 'content'").into_response())?;
    match bebok_core::explorer::write_file_text(&instance.root, rel, content) {
        Ok(()) => {
            let (symbols, root, rel_owned) = (
                instance.symbols.clone(),
                instance.root.clone(),
                rel.to_string(),
            );
            tokio::task::spawn_blocking(move || symbols.reindex_file(&root, &rel_owned));
            Ok(Json(serde_json::json!({ "path": rel, "saved": true })))
        }
        Err(e) => Err(ApiError::bad_request(e.to_string()).into_response()),
    }
}

/// `POST /fs/file?directory=&path=` -> create an empty file (explorer "New
/// file"). Parents are created as needed; refuses existing targets.
pub async fn fs_file_create(
    State(state): State<AppState>,
    Query(q): Query<FsQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_deref().unwrap_or(".");
    match bebok_core::explorer::create_file(&instance.root, rel) {
        Ok(()) => Ok(Json(serde_json::json!({ "path": rel, "created": true }))),
        Err(e) => Err(ApiError::bad_request(e.to_string()).into_response()),
    }
}

/// `POST /fs/dir?directory=&path=` -> create a directory (explorer "New
/// folder"). Parents are created as needed; refuses existing targets.
pub async fn fs_dir_create(
    State(state): State<AppState>,
    Query(q): Query<FsQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_deref().unwrap_or(".");
    match bebok_core::explorer::create_dir(&instance.root, rel) {
        Ok(()) => Ok(Json(serde_json::json!({ "path": rel, "created": true }))),
        Err(e) => Err(ApiError::bad_request(e.to_string()).into_response()),
    }
}

/// `DELETE /fs/path?directory=&path=[&recursive=true]` -> delete a file or
/// directory (explorer "Delete"). Non-empty directories need `recursive`.
pub async fn fs_path_delete(
    State(state): State<AppState>,
    Query(q): Query<FsDeleteQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = q.path.as_deref().unwrap_or(".");
    match bebok_core::explorer::delete_path(&instance.root, rel, q.recursive()) {
        Ok(()) => Ok(Json(serde_json::json!({ "path": rel, "deleted": true }))),
        Err(e) => Err(ApiError::bad_request(e.to_string()).into_response()),
    }
}

/// `DELETE /fs/path` query: `recursive` accepts `true`/`1`.
#[derive(Deserialize)]
pub struct FsDeleteQuery {
    pub directory: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub recursive: Option<String>,
}

impl FsDeleteQuery {
    fn recursive(&self) -> bool {
        matches!(self.recursive.as_deref(), Some("true") | Some("1"))
    }
}

/// `POST /fs/rename?directory=` with `{ from, to }` -> atomic rename / move
/// (explorer "Rename"). Both sides must stay inside the project root.
pub async fn fs_rename(
    State(state): State<AppState>,
    Query(q): Query<FsQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let from = body
        .get("from")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("missing 'from'").into_response())?;
    let to = body
        .get("to")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("missing 'to'").into_response())?;
    match bebok_core::explorer::rename_path(&instance.root, from, to) {
        Ok(()) => Ok(Json(
            serde_json::json!({ "from": from, "to": to, "renamed": true }),
        )),
        Err(e) => Err(ApiError::bad_request(e.to_string()).into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::common::remove_test_dir;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn file_route_rejects_windows_traversal_over_http() {
        let base = std::env::temp_dir().join(format!("bebok-fs-http-{}", uuid::Uuid::new_v4()));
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
        let auth = crate::auth::token();
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET /fs/file?directory={directory}&path=..%5C..%5CWindows%5Cwin.ini HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {auth}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(!response.contains("[fonts]"));
        server.abort();
        remove_test_dir(&base);
    }
}

/// `GET /fs/definition?directory=&path=&symbol=` query.
#[derive(Deserialize)]
pub struct FsDefinitionQuery {
    pub directory: String,
    #[serde(default)]
    pub path: Option<String>,
    pub symbol: String,
}

/// `GET /fs/definition` -> definition sites of `symbol` (Explorer editor
/// Ctrl/Cmd+click, tree-sitter based: Rust, TS/JS, PHP, Go, Python).
pub async fn fs_definition(
    State(state): State<AppState>,
    Query(q): Query<FsDefinitionQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    if let Some(rel) = q.path.as_deref() {
        bebok_core::explorer::validate_rel(&instance.root, rel)
            .map_err(|e| ApiError::bad_request(e).into_response())?;
    }
    let root = instance.root.clone();
    let resp = tokio::task::spawn_blocking(move || {
        bebok_core::agent::goto_definition::find_definitions(
            &root,
            q.path.as_deref(),
            &q.symbol,
            50,
            20_000,
        )
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_default()))
}

/// `POST /fs/definition?directory=` body: the unsaved buffer and the caret.
#[derive(Deserialize)]
pub struct FsDefinitionBody {
    pub path: String,
    pub symbol: String,
    pub text: String,
    pub offset: usize,
}

/// `POST /fs/definition` -> like `GET`, but scope-aware: locals, imports and
/// same-file definitions come from the buffer, so unsaved edits count and a
pub async fn fs_definition_buffer(
    State(state): State<AppState>,
    Query(q): Query<FsCompleteQuery>,
    Json(body): Json<FsDefinitionBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    bebok_core::explorer::validate_rel(&instance.root, &body.path)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let root = instance.root.clone();
    let symbol = body.symbol.trim_start_matches('$').to_string();
    let priority = tokio::time::timeout(
        std::time::Duration::from_millis(400),
        bebok_core::agent::code_index_tools::index_ranked_paths(&root, &symbol, 200),
    )
    .await
    .unwrap_or_default();
    let resp = tokio::task::spawn_blocking(move || {
        let ctx = bebok_core::agent::goto_definition::DefinitionContext {
            text: Some(&body.text),
            offset: Some(body.offset),
            priority: &priority,
        };
        bebok_core::agent::goto_definition::find_definitions_in(
            &root,
            Some(&body.path),
            &symbol,
            ctx,
            50,
            200_000,
        )
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_default()))
}

/// `GET /fs/search` query (Explorer "Find in Files", Ctrl/Cmd+Shift+F).
#[derive(Deserialize)]
pub struct FsSearchQuery {
    pub directory: String,
    pub q: String,
    #[serde(default)]
    pub case: bool,
    #[serde(default)]
    pub word: bool,
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub mask: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /fs/search` -> `{ text: {results, files_matched, files_searched,
/// truncated}, symbols: [...], indexed: bool }`. Text hits come from a
pub async fn fs_search(
    State(state): State<AppState>,
    Query(q): Query<FsSearchQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let root = instance.root.clone();
    let limit = q.limit.unwrap_or(500).clamp(1, 2000);
    let priority = if q.regex {
        Vec::new()
    } else {
        bebok_core::agent::code_index_tools::index_ranked_paths(&root, &q.q, 200).await
    };
    let indexed = !priority.is_empty();
    let scopes = bebok_core::agent::project_search::normalize_scopes(
        q.scope.split('\n').filter(|s| !s.trim().is_empty()),
    );
    let opts = bebok_core::agent::project_search::TextSearchOptions {
        case_sensitive: q.case,
        whole_word: q.word,
        regex: q.regex,
        file_mask: q.mask.clone(),
        limit,
        max_files: 50_000,
        scopes: scopes.clone(),
    };
    let query = q.q.clone();
    let want_symbols = !q.regex;
    let (text, symbols) = tokio::task::spawn_blocking(move || {
        let text = bebok_core::agent::project_search::search_text(&root, &query, &opts, &priority);
        let symbols = if want_symbols {
            bebok_core::agent::goto_definition::find_symbols(&root, &query, 100, 20_000, &scopes)
        } else {
            Vec::new()
        };
        (text, symbols)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    let text = text.map_err(|e| ApiError::bad_request(e).into_response())?;
    Ok(Json(serde_json::json!({
        "text": text,
        "symbols": symbols,
        "indexed": indexed,
    })))
}

/// `GET /fs/files?directory=` query (Explorer "Go to File", Ctrl/Cmd+Shift+N).
#[derive(Deserialize)]
pub struct FsFilesQuery {
    pub directory: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /fs/files` -> `{ files: [rel, ...], truncated }`: every project file
/// (gitignore-aware), sorted. The client fuzzy-matches names over it.
pub async fn fs_files(
    State(state): State<AppState>,
    Query(q): Query<FsFilesQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let root = instance.root.clone();
    let limit = q.limit.unwrap_or(50_000).clamp(1, 200_000);
    let (files, truncated) = tokio::task::spawn_blocking(move || {
        bebok_core::agent::project_search::list_files(&root, limit)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(Json(
        serde_json::json!({ "files": files, "truncated": truncated }),
    ))
}

/// `GET /fs/symbols?directory=&q=` query (Explorer "Go to Class / Symbol").
#[derive(Deserialize)]
pub struct FsSymbolsQuery {
    pub directory: String,
    pub q: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /fs/symbols` -> `{ symbols: [...] }`: definitions whose name holds
/// `q` as a case-insensitive subsequence, served from the per-instance
pub async fn fs_symbols(
    State(state): State<AppState>,
    Query(q): Query<FsSymbolsQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let root = instance.root.clone();
    let index = instance.symbols.clone();
    let limit = q.limit.unwrap_or(300).clamp(1, 2000);
    let symbols = tokio::task::spawn_blocking(move || {
        if index.is_built() {
            index.refresh_in_background(&root);
        } else {
            index.refresh(&root);
        }
        index.fuzzy(&q.q, limit)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(Json(serde_json::json!({ "symbols": symbols })))
}

/// `POST /fs/complete?directory=` query (the buffer travels in the body).
#[derive(Deserialize)]
pub struct FsCompleteQuery {
    pub directory: String,
}

/// `POST /fs/complete` -> ranked completion items for an unsaved buffer
/// (Explorer editor autocomplete, no AI). Body: `{ path, text, offset, limit? }`.
pub async fn fs_complete(
    State(state): State<AppState>,
    Query(q): Query<FsCompleteQuery>,
    Json(body): Json<bebok_core::agent::complete::CompleteRequest>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    bebok_core::explorer::validate_rel(&instance.root, &body.path)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let root = instance.root.clone();
    let symbols = instance.symbols.clone();
    let resp = tokio::task::spawn_blocking(move || {
        bebok_core::agent::complete::complete(&root, &symbols, &body)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_default()))
}

/// `GET /fs/workspace?directory=` query.
#[derive(Deserialize)]
pub struct FsWorkspaceQuery {
    pub directory: String,
}

/// `GET /fs/workspace?directory=` -> persisted explorer workspace for the
/// project. Missing workspace returns `200 {}`.
pub async fn fs_workspace_get(
    State(state): State<AppState>,
    Query(q): Query<FsWorkspaceQuery>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let key = instance.root.to_string_lossy().to_string();
    let stored = tokio::task::spawn_blocking(move || bebok_core::db::get_workspace(&key))
        .await
        .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    match stored {
        Some(json) => {
            let value: serde_json::Value =
                serde_json::from_str(&json).unwrap_or(serde_json::Value::String(json));
            Ok(Json(value))
        }
        None => Ok(Json(serde_json::json!({}))),
    }
}

/// `PUT /fs/workspace?directory=` -> replace the whole workspace document.
pub async fn fs_workspace_put(
    State(state): State<AppState>,
    Query(q): Query<FsWorkspaceQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let key = instance.root.to_string_lossy().to_string();
    let json = body.to_string();
    tokio::task::spawn_blocking(move || bebok_core::db::put_workspace(&key, &json))
        .await
        .map_err(|e| ApiError::internal(e.to_string()).into_response())?
        .map_err(|e| ApiError::internal(e).into_response())?;
    Ok(Json(serde_json::json!({ "saved": true })))
}

/// `POST /fs/resolve?directory=` query (the paths travel in the body).
#[derive(Deserialize)]
pub struct FsResolveQuery {
    pub directory: String,
}

/// `POST /fs/resolve` body: paths mentioned in free text.
#[derive(Deserialize)]
pub struct FsResolveBody {
    pub paths: Vec<String>,
}

/// `POST /fs/resolve` -> `{ results: [{ input, status, path, line, candidates }] }`:
pub async fn fs_resolve(
    State(state): State<AppState>,
    Query(q): Query<FsResolveQuery>,
    Json(body): Json<FsResolveBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    if body.paths.len() > super::fs_path::MAX_RESOLVE_PATHS {
        return Err(ApiError::bad_request(format!(
            "too many paths: {} (max {})",
            body.paths.len(),
            super::fs_path::MAX_RESOLVE_PATHS
        ))
        .into_response());
    }
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let root = instance.root.clone();
    let results = tokio::task::spawn_blocking(move || {
        let mut list: Option<std::sync::Arc<Vec<String>>> = None;
        let mut files = || {
            list.get_or_insert_with(|| super::fs_path::cached_files(&root))
                .clone()
        };
        body.paths
            .iter()
            .map(|p| super::fs_path::resolve_one(&root, p, &mut files))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(Json(serde_json::json!({ "results": results })))
}

/// `POST /fs/reveal` body: project-relative path, default `.` (the root).
#[derive(Deserialize)]
pub struct FsRevealBody {
    #[serde(default)]
    pub path: Option<String>,
}

/// `POST /fs/reveal?directory=` -> opens `path` in the OS file manager
/// (`explorer.exe` / `open` / `xdg-open`, falling back to `gio open`) and
pub async fn fs_reveal(
    State(state): State<AppState>,
    Query(q): Query<FsResolveQuery>,
    Json(body): Json<FsRevealBody>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    let instance = state
        .store
        .get_or_create_instance(&q.directory)
        .await
        .map_err(|e| err_response(&e))?;
    let rel = body.path.as_deref().unwrap_or(".");
    bebok_core::explorer::validate_rel(&instance.root, rel)
        .map_err(|e| ApiError::bad_request(e).into_response())?;
    let abs = super::fs_path::abs_path(&instance.root, &rel.replace('\\', "/"));
    if std::fs::metadata(&abs).is_err() {
        return Err(ApiError::bad_request(format!("path not found: {rel}")).into_response());
    }
    super::fs_path::open_in_file_manager(&abs).map_err(|e| {
        ApiError::internal(format!("failed to open file manager: {e}")).into_response()
    })?;
    Ok(Json(
        serde_json::json!({ "ok": true, "path": abs.to_string_lossy() }),
    ))
}
