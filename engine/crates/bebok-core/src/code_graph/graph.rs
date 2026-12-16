use serde::{Deserialize, Serialize};

/// Identifies a Rust module by its file path (relative to workspace root)
/// and the crate it belongs to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct ModuleId {
    pub path: String,
    pub crate_name: String,
}

/// The kind of dependency edge between two modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DepKind {
    Use,
    ModDecl,
    ModInline,
    UseExternal,
}

/// A directed edge from one module to another.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepEdge {
    pub from: ModuleId,
    pub to: ModuleId,
    pub kind: DepKind,
}

/// A node in the dependency graph representing a single Rust source file / module.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleNode {
    pub id: ModuleId,
    pub lines: usize,
    pub exports: Vec<String>,
}

/// Top-level metadata about the graph build.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphMeta {
    pub root: String,
    pub files_scanned: usize,
    pub build_duration_ms: u64,
    pub built_at: String,
}

/// The complete dependency graph for a Rust workspace.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DependencyGraph {
    pub version: u32,
    pub modules: Vec<ModuleNode>,
    pub edges: Vec<DepEdge>,
    pub meta: GraphMeta,
}

/// Result of an impact analysis: what is affected if `target` changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactResult {
    pub target: String,
    pub total_affected: usize,
    pub by_depth: Vec<Vec<String>>,
    pub critical_path: Vec<String>,
}
