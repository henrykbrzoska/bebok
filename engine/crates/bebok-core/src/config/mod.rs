//! Layered configuration, stored in the config database (`bebok.db`).

pub mod diagnostics;
pub mod loader;
pub mod model;
pub mod projects;
pub mod providers;
pub mod store;
pub mod store_ddl;
pub mod verify;
pub mod writer;

pub use model::{
    BuildTestMode, CodeGraphConfig, CodeIndexConfig, CodeMapConfig, ComputerUseConfig,
    DEFAULT_CODE_GRAPH_MAX_FILES, DEFAULT_CODE_INDEX_MAX_FILES, DEFAULT_CODE_MAP_MAX_DEPTH,
    DEFAULT_CODE_MAP_MAX_TOKENS, DEFAULT_COMPUTER_USE_MAX_STEPS, DEFAULT_CONTEXT_BUDGET,
    DEFAULT_DELEGATION_MAX_CONCURRENT, DEFAULT_MAX_TOKENS, DEFAULT_MODEL, DEFAULT_TOOL_OUTPUT_CAP,
    DelegationConfig, FleetConfig, FleetMember, GuestPolicy, LocalModelsConfig,
    MAX_CUSTOM_CSS_FILES, MAX_CUSTOM_CSS_LEN, MAX_DELEGATION_MAX_CONCURRENT, ResolvedConfig,
    ResolvedConfigBuilder, ShareChatPolicy, ShareConfig, ShareLocksPolicy, ShareNegotiationPolicy,
    SshConfig, UiConfig,
};

pub use loader::{
    GLOBAL_ONLY_KEYS, Layer, apply, apply_code_graph, apply_code_index, apply_code_map,
    apply_computer_use, apply_delegation, apply_layer, apply_local_models, apply_share, apply_ssh,
    load, merge_providers, parse_thinking, provider_from_model,
};

pub use store::{GLOBAL_SCOPE, project_scope};

pub use writer::{
    write_full_global, write_full_global_at, write_full_project, write_full_project_at,
    write_global_delta, write_global_delta_at, write_project_delta, write_project_delta_at,
};

pub use verify::FrontendVerify;

pub use projects::{ProjectEntry, ProjectPatch, ProjectsError};

pub use providers::{save_provider_models_global, save_provider_models_global_at};

pub use diagnostics::{
    ensure_global_runtimes, record_llm_error, record_llm_error_at, record_unknown_tool,
    record_unknown_tool_at,
};
