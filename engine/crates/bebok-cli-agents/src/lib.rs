//! Drive agentic CLIs (Claude Code and future ones) as Bebok providers.

pub mod backend;
pub mod backends;
pub mod deploy;
pub mod discovery;
pub mod probe;
pub mod profile;
pub mod provider;
pub mod runner;
pub mod session_pool;
pub mod spec;
pub mod tool_adapter;
pub mod transcript;
#[cfg(not(target_os = "android"))]
pub mod tui_probe;

pub use backend::{
    CliBackend, CliCapabilities, CliError, CliEvent, CliMode, CliProbe, CliRequest, CliStreamState,
    PreparedTurn, ProfileDir, ToolReadiness,
};
pub use backends::{all_backends, backend_for};
pub use deploy::{DeployCheck, DeployReport, deploy_report};
pub use discovery::{discover_binary, which_on_path};
pub use probe::{CliFeatures, probe_features};
pub use profile::{ProfilePreview, preview_profile};
pub use provider::{
    CliInputSlot, CliProvider, CliResume, CliSessionReport, CliSessionSink, build_provider,
    build_provider_for_turn, build_provider_with_env, list_cli_models, query_cli_models,
};
pub use runner::{
    CliCommandInfo, CliOutput, CliOutputKind, CliRun, LiveInput, ResumePreflight, preflight,
    set_command_observer, set_output_observer, spawn_cli,
};
pub use spec::{CliSpec, ProfileMode, SystemPromptMode};
pub use tool_adapter::{CliToolAdapter, ToolInvocation, project_relative};

use std::sync::atomic::{AtomicU64, Ordering};

static PROFILE_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Invalidate every managed CLI profile: the next turn regenerates it.
pub fn invalidate_profile_cache() {
    PROFILE_EPOCH.fetch_add(1, Ordering::Release);
}

/// Current profile epoch (see [`invalidate_profile_cache`]).
pub fn profile_epoch() -> u64 {
    PROFILE_EPOCH.load(Ordering::Acquire)
}
