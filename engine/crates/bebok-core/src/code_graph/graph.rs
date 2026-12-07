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
    /// `use crate::foo;` or `use super::bar;` — same-crate reference.
    Use,
    /// `mod foo;` — file-level mod declaration (child module).
    ModDecl,
    /// `mod foo { ... }` — inline mod block inside a file.
    ModInline,
    /// `use other_crate::foo;` — cross-crate or external dependency.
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
    /// Absolute path to the workspace root the graph was built from.
    pub root: String,
    /// Total number of `.rs` files scanned.
    pub files_scanned: usize,
    /// Wall-clock time for the build in milliseconds.
    pub build_duration_ms: u64,
    /// ISO-8601 timestamp of when the graph was built.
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
    /// The root module that was changed.
    pub target: String,
    /// Total number of modules affected (across all depths).
    pub total_affected: usize,
    /// `by_depth[d]` = list of module paths at distance `d` from the target.
    pub by_depth: Vec<Vec<String>>,
    /// Shortest-path critical chain from target to the most-remote affected module.
    pub critical_path: Vec<String>,
}
