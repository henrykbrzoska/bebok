//! Stable contract for the per-instance code index backend (PR1 foundation).
//!
//! The search/orchestrator stack underneath may evolve (tantivy today,
//! something else tomorrow); dependent packages (`bebok-server` routes,
//! `store`, agent tools) must program against [`CodeIndexBackend`] only.
//! Concrete wiring lives in [`crate::factory`] and is installed in
//! the single active slot of [`crate::backend_registry`]; the store
//! asks that registry for a backend (and gets a disabled fallback when the
//! slot is empty).

use std::path::Path;
use std::sync::Arc;

/// Coarse lifecycle state of the index, mapped onto the store status strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeIndexState {
    Disabled,
    Indexing,
    Ready,
}

impl CodeIndexState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => crate::CODE_INDEX_DISABLED,
            Self::Indexing => crate::CODE_INDEX_INDEXING,
            Self::Ready => crate::CODE_INDEX_READY,
        }
    }
}

/// Wire DTO for the index status snapshot (SSE + REST shape).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodeIndexStatusDto {
    pub status: String,
    pub files: usize,
    #[serde(default)]
    pub symbols: usize,
}

/// Wire DTO for a single search hit.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodeIndexHit {
    pub path: String,
    pub score: f32,
}

/// Failures surfaced by [`CodeIndexBackend::query`].
#[derive(Debug, thiserror::Error)]
pub enum CodeIndexError {
    #[error("code index is disabled")]
    Disabled,
    #[error("index not built yet")]
    NotBuilt,
    #[error("index error: {0}")]
    Backend(String),
}

/// Callback invoked on every status transition (bus publishing seam).
/// Carries the wire DTO, so listeners do not translate: the orchestrator's
/// internal status *is* [`CodeIndexStatusDto`] and this is the only callback
/// type in the crate.
pub type StatusCallback = Arc<dyn Fn(CodeIndexStatusDto) + Send + Sync>;

/// Stable backend contract for the code index.
#[async_trait::async_trait]
pub trait CodeIndexBackend: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn root(&self) -> &Path;
    fn enabled(&self) -> bool;
    fn status(&self) -> CodeIndexStatusDto;
    async fn query(
        &self,
        q: &str,
        extension: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CodeIndexHit>, CodeIndexError>;
    fn notify_changed(&self, rel_path: Option<&str>);
    fn rebuild(&self);
    fn ensure(&self);
    fn subscribe_status(&self, cb: StatusCallback);
}

/// Tools whose file mutations invalidate (parts of) the code index.
pub const INDEX_INVALIDATING_TOOLS: &[&str] = &[
    "write_file",
    "append_file",
    "edit_file",
    "mv",
    "rm",
    "cp",
    "ln",
];

/// Version of the on-disk / wire code-index schema owned by this contract.
pub const CODE_INDEX_SCHEMA_VERSION: u32 = 3;

impl From<crate::search::Hit> for CodeIndexHit {
    fn from(h: crate::search::Hit) -> Self {
        Self {
            path: h.path,
            score: h.score,
        }
    }
}
