//! Routes facade: owns the route table (single place) and re-exports.
//!
//! Handlers stay thin (`extract -> service -> json`); all orchestration lives
//! in `services/*`. Future endpoints (Task 5 sidebar/topbar, Task 6 custom
//! CSS, …) register in `build_api_router` without changing this shape.

use axum::Router;
use axum::routing::{delete, get, patch, post, put};

use crate::state::AppState;

pub mod agents;
pub mod batch;
pub mod browser;
pub mod browser_remote;
pub mod changes;
pub mod cli;
pub mod cli_hook;
pub mod code_graph;
pub mod code_index;
pub mod code_map;
pub mod common;
pub mod config;
pub mod debug;
pub mod events;
pub mod fleet;
pub mod fs;
pub mod fs_browse;
pub mod fs_path;
pub mod git;
pub mod mcp;
pub mod meta;
pub mod plugins;
pub mod processes;
pub mod projects;
pub mod providers;
#[cfg(not(target_os = "android"))]
pub mod pty;
pub mod question;
pub mod schedules;
pub mod session;
pub mod share;
pub mod share_collab;
pub mod share_remote;
pub mod ssh;
pub mod stats;
pub mod tools;
pub mod xdebug;

/// Build all API routes (same paths/methods as before; only module paths
/// changed). The caller adds middleware/CORS/state (see `server.rs`).
pub fn build_api_router() -> Router<AppState> {
    #[allow(unused_mut)]
    let mut router = Router::new()
        .route(
            "/session",
            post(session::create_session).get(session::list_sessions),
        )
        .route(
            "/session/{id}",
            get(session::get_session).delete(session::delete_session),
        )
        .route("/session/{id}/message", get(session::get_messages))
        .route("/permission", get(session::pending_permissions))
        .route("/session/{id}/prompt", post(session::prompt))
        .route("/session/{id}/abort", post(session::abort))
        // `ask_user`: questions a turn is blocked on, and the user's answers.
        .route("/session/{id}/question", get(question::list_questions))
        .route(
            "/session/{id}/question/{requestID}",
            post(question::answer_question_route),
        )
        .route(
            "/session/{id}/task/{taskID}/abort",
            post(session::abort_task),
        )
        .route("/session/{id}/agents", get(agents::list_agents))
        // Fleet availability indicator + revive (Agents panel).
        .route("/session/{id}/fleet", get(fleet::fleet_status))
        .route("/session/{id}/fleet/revive", post(fleet::revive_fleet))
        // Fleet generation via LLM (min 3 members per agent type).
        .route("/fleet/generate", post(agents::generate_fleet))
        .route("/session/{id}/export", get(session::export_session))
        .route("/session/{id}/compact", post(session::compact_session))
        .route(
            "/session/{id}/compact/preview",
            post(session::preview_compaction),
        )
        .route("/session/{id}/changes", get(changes::list_changes))
        .route("/session/{id}/changes/diff", get(changes::change_diff))
        .route("/session/{id}/changes/revert", post(changes::revert_change))
        // F9-14: background processes started by `bash { background: true }`.
        .route("/session/{id}/processes", get(processes::list_processes))
        .route("/processes/{id}/log", get(processes::process_log))
        .route("/processes/{id}/kill", post(processes::kill_process))
        // Persistent SSH sessions (`ssh` tool): status + password prompt.
        .route("/ssh", get(ssh::list_ssh))
        .route("/ssh/prompt/{requestID}", post(ssh::answer_prompt))
        .route("/ssh/{id}/close", post(ssh::close_ssh))
        .route("/session/{id}/truncate", post(session::truncate_session))
        // OpenRouter Batch API (async bulk jobs; never take the turn lock).
        .route("/session/{id}/batch", post(batch::submit_batch))
        .route("/session/{id}/batches", get(batch::list_batches))
        .route("/batch/{id}", get(batch::get_batch))
        .route("/batch/{id}/cancel", post(batch::cancel_batch))
        .route(
            "/session/{id}/permission/{requestID}",
            post(session::permission_decision),
        )
        // WP-BROWSER2 (F7-6): browser viewer window API.
        .route("/session/{id}/browser", get(browser::browser_state))
        .route("/session/{id}/browser/frame", get(browser::browser_frame))
        .route(
            "/session/{id}/browser/{action}",
            post(browser::browser_action),
        )
        // Remote browser extension (phase 1.1 registration, phase 2 pull queue).
        .route("/browser/register", post(browser_remote::register))
        .route("/browser/heartbeat", post(browser_remote::heartbeat))
        .route("/browser/remote/status", get(browser_remote::status))
        .route("/browser/remote/pending", get(browser_remote::pending))
        .route("/browser/remote/result", post(browser_remote::result))
        // NOTE: /browser/remote/{action} must come after specific routes;
        // GET status vs POST action — method and path specificity matter.
        .route("/browser/remote/{action}", post(browser_remote::remote))
        .route("/agent", get(meta::list_agents))
        .route("/mcp", get(mcp::list_mcp).post(mcp::add_mcp))
        .route("/mcp/{name}", put(mcp::update_mcp).delete(mcp::delete_mcp))
        .route("/mcp/{name}/toggle", post(mcp::toggle_mcp))
        .route("/config", get(config::get_config).put(config::put_config))
        .route("/config/copy", post(config::copy_config))
        .route("/docker", get(meta::check_docker_endpoint))
        .route("/models", get(meta::list_models))
        .route("/providers/catalog", get(providers::provider_catalog))
        // GitHub Copilot web-OAuth login (token stored as providers[copilot].api_key).
        // `callback` is the browser redirect target: exempt from the token in
        // auth.rs (GET + this path only) and also served by the dedicated
        // loopback listener in copilot_server.rs.
        .route(
            "/providers/copilot/authorize",
            post(providers::copilot_authorize),
        )
        .route(
            "/providers/copilot/exchange",
            post(providers::copilot_exchange),
        )
        .route(
            "/providers/copilot/callback",
            get(providers::copilot_callback),
        )
        .route(
            "/providers/copilot/login/{id}",
            get(providers::copilot_login_status),
        )
        .route(
            "/providers/copilot/device/start",
            post(providers::copilot_device_start),
        )
        .route(
            "/providers/copilot/device/cancel",
            post(providers::copilot_device_cancel),
        )
        .route("/providers/copilot/logout", post(providers::copilot_logout))
        .route("/providers/copilot/status", get(providers::copilot_status))
        // CLI agents (Claude Code and friends) as providers: the Settings card
        // reads install state from the engine (only it can spawn a probe) and
        // the "Test" button bypasses the listing cache.
        .route("/cli/backends", get(cli::list_cli_backends))
        .route("/cli/backends/{id}/probe", post(cli::probe_cli_backend))
        .route("/cli/backends/{id}/deploy", post(cli::deploy_cli_backend))
        // Read-only preview of the managed profile a CLI provider would write.
        .route("/cli/profile/{provider}", get(cli::get_cli_profile))
        // CLI hook bridge (`bebok-server cli-hook <event>`): authenticated by
        // the per-turn token in `Authorization`, not the engine capability
        // token (see `auth::is_exempt` and `bebok_core::cli_turn_token`).
        .route("/cli-hook/{session}/{event}", post(cli_hook::hook))
        .route("/fs/browse", get(fs_browse::fs_browse))
        .route("/fs/tree", get(fs::fs_tree))
        .route(
            "/fs/file",
            get(fs::fs_file)
                .put(fs::fs_file_write)
                .post(fs::fs_file_create),
        )
        .route("/fs/extract", get(fs::fs_extract))
        .route("/fs/dir", post(fs::fs_dir_create))
        .route("/fs/path", delete(fs::fs_path_delete))
        .route("/fs/rename", post(fs::fs_rename))
        .route(
            "/fs/definition",
            get(fs::fs_definition).post(fs::fs_definition_buffer),
        )
        .route("/fs/search", get(fs::fs_search))
        .route("/fs/files", get(fs::fs_files))
        .route("/fs/symbols", get(fs::fs_symbols))
        .route("/fs/complete", post(fs::fs_complete))
        .route("/fs/resolve", post(fs::fs_resolve))
        .route("/fs/reveal", post(fs::fs_reveal))
        .route(
            "/fs/workspace",
            get(fs::fs_workspace_get).put(fs::fs_workspace_put),
        )
        .route(
            "/projects",
            get(projects::list_projects).post(projects::add_project),
        )
        .route(
            "/projects/{id}",
            patch(projects::patch_project).delete(projects::delete_project),
        )
        .route("/projects/{id}/open", post(projects::open_project))
        .route("/projects/{id}/git", get(git::project_git))
        .route("/projects/{id}/git/status", get(git::git_status))
        .route("/projects/{id}/git/log", get(git::git_log))
        .route("/projects/{id}/git/branches", get(git::git_branches))
        .route("/projects/{id}/git/show", get(git::git_show))
        .route("/projects/{id}/git/file/diff", get(git::git_file_diff))
        .route("/projects/{id}/git/file/blame", get(git::git_file_blame))
        .route(
            "/projects/{id}/git/file/content",
            get(git::git_file_content),
        )
        .route("/projects/{id}/git/stage", post(git::git_stage))
        .route("/projects/{id}/git/unstage", post(git::git_unstage))
        .route("/projects/{id}/git/commit", post(git::git_commit))
        .route("/projects/{id}/git/reset", post(git::git_reset))
        .route("/projects/{id}/git/stash", get(git::git_stash_list))
        .route("/projects/{id}/git/stash/push", post(git::git_stash_push))
        .route(
            "/projects/{id}/git/stash/{action}",
            post(git::git_stash_action),
        )
        .route("/projects/{id}/git/checkout", post(git::git_checkout))
        .route(
            "/projects/{id}/git/branch",
            post(git::git_branch_create).delete(git::git_branch_delete),
        )
        .route(
            "/projects/{id}/git/branch/rename",
            post(git::git_branch_rename),
        )
        .route("/projects/{id}/git/cherry-pick", post(git::git_cherry_pick))
        .route(
            "/projects/{id}/git/cherry-pick/abort",
            post(git::git_cherry_pick_abort),
        )
        .route(
            "/projects/{id}/git/cherry-pick/continue",
            post(git::git_cherry_pick_continue),
        )
        .route("/projects/{id}/git/conflicts", get(git::git_conflicts))
        // Phase 3: remotes, network sync, config, clone, forge CLIs.
        .route("/projects/{id}/git/remotes", get(git::git_remotes))
        .route(
            "/projects/{id}/git/remotes/set-url",
            post(git::git_remote_set_url),
        )
        .route("/projects/{id}/git/sync/fetch", post(git::git_sync_fetch))
        .route("/projects/{id}/git/sync/pull", post(git::git_sync_pull))
        .route("/projects/{id}/git/sync/push", post(git::git_sync_push))
        .route(
            "/projects/{id}/git/config",
            get(git::git_config_get).post(git::git_config_set),
        )
        .route("/projects/{id}/git/clone", post(git::git_clone))
        .route("/projects/{id}/git/tools", get(git::git_tools))
        .route("/projects/{id}/git/forge", post(git::git_forge))
        .route(
            "/projects/{id}/git/worktree/remove",
            post(git::remove_worktree),
        )
        .route("/version", get(meta::version))
        // Pre-computed code map (opt-in via `code_map.enabled`): current map
        // for debugging/UI + forced regeneration of `.bebok/code-map.json`.
        .route("/code-map", get(code_map::get_code_map))
        .route("/code-map/regenerate", post(code_map::regenerate_code_map))
        // Module dependency graph (opt-in via `code_graph.enabled`).
        .route("/code-graph", get(code_graph::get_code_graph))
        .route(
            "/code-graph/regenerate",
            post(code_graph::regenerate_code_graph),
        )
        // Built-in full-text code index (on by default: `code_index.enabled`).
        .route("/code-index/status", get(code_index::status))
        .route("/code-index/search", post(code_index::search))
        .route("/code-index/rebuild", post(code_index::rebuild))
        .route("/plugins", get(plugins::list_plugins))
        .route("/plugins/registry", get(plugins::plugin_registry))
        .route("/plugins/{name}/install", post(plugins::install_plugin))
        .route("/plugins/{name}/update", post(plugins::update_plugin))
        .route("/plugins/{name}/toggle", post(plugins::toggle_plugin))
        .route("/plugins/{name}/status", get(plugins::plugin_status))
        // NOTE: `/plugins/{name}/{action}` is generic, but `install`,
        // `update`, `toggle` and `status` have dedicated routes above which
        // Axum matches first; `plugin_invoke` additionally rejects those
        // reserved action names with a 400 (defence in depth).
        .route("/plugins/{name}/{action}", post(plugins::plugin_invoke))
        // WP-CHAT4 (F7-7): explicit per-tool safety categories.
        .route(
            "/tools/safety",
            get(tools::get_tool_safety).put(tools::put_tool_safety),
        )
        // Per-tool enable/disable + custom descriptions (`tool_config`).
        .route("/tools/list", get(tools::get_tool_list))
        .route("/tools/config", put(tools::put_tool_config))
        .route("/stats", get(stats::get_stats))
        .route(
            "/schedules",
            get(schedules::list_schedules).post(schedules::create_schedule),
        )
        .route(
            "/schedules/{id}",
            patch(schedules::patch_schedule).delete(schedules::delete_schedule),
        )
        .route("/schedules/{id}/run", post(schedules::run_schedule))
        // Xdebug (DBGp) debugger: listener, breakpoints, session control.
        .route("/xdebug/status", get(xdebug::status))
        .route("/xdebug/listen", post(xdebug::listen))
        .route("/xdebug/run", post(xdebug::run))
        .route(
            "/xdebug/breakpoints",
            get(xdebug::list_breakpoints)
                .post(xdebug::add_breakpoint)
                .delete(xdebug::clear_breakpoints),
        )
        .route(
            "/xdebug/breakpoints/toggle",
            post(xdebug::toggle_breakpoint),
        )
        .route(
            "/xdebug/breakpoints/{id}",
            patch(xdebug::patch_breakpoint).delete(xdebug::delete_breakpoint),
        )
        .route("/xdebug/sessions/clear", post(xdebug::clear_sessions))
        .route("/xdebug/session/{id}/stack", get(xdebug::stack))
        .route("/xdebug/session/{id}/contexts", get(xdebug::contexts))
        .route("/xdebug/session/{id}/variables", get(xdebug::variables))
        .route("/xdebug/session/{id}/property", get(xdebug::property))
        .route("/xdebug/session/{id}/eval", post(xdebug::eval))
        .route("/xdebug/session/{id}/{action}", post(xdebug::action))
        // Session sharing (PR1): host routes (capability-token gated like the rest).
        .route(
            "/session/{id}/share",
            post(share::create_share).get(share::share_status),
        )
        .route("/share/{invite_id}", delete(share::revoke_invite))
        .route("/share/{invite}/qr.svg", get(share::invite_qr))
        .route("/share/join/{req}/decide", post(share::decide_join))
        .route(
            "/share/guest/{id}",
            delete(share::drop_guest).patch(share::patch_guest),
        )
        .route("/share/probe", get(share::probe))
        // Session sharing cz. 2 (404 unless share.guest_policy.enabled).
        .route(
            "/session/{id}/locks",
            get(share_collab::list_locks)
                .post(share_collab::take_lock)
                .delete(share_collab::drop_lock),
        )
        .route(
            "/session/{id}/share/chat",
            get(share_collab::chat_list).post(share_collab::chat_post),
        )
        .route("/session/{id}/share/presence", get(share_collab::presence))
        .route(
            "/session/{id}/share/conflicts",
            get(share_collab::conflicts),
        )
        // Guest side: this engine joins a session shared by another Bebok.
        .route("/share/remote", get(share_remote::list))
        .route("/share/remote/join", post(share_remote::join))
        .route(
            "/share/remote/{id}",
            get(share_remote::get_one).delete(share_remote::leave),
        )
        .route("/share/remote/{id}/messages", get(share_remote::messages))
        .route("/share/remote/{id}/event", get(share_remote::event))
        .route("/share/remote/{id}/prompt", post(share_remote::prompt))
        .route(
            "/share/remote/{id}/collab/{*path}",
            get(share_remote::collab_proxy)
                .post(share_remote::collab_proxy)
                .delete(share_remote::collab_proxy),
        )
        .route("/event", get(events::event_stream))
        .route(
            "/debug/log",
            get(debug::debug_log).delete(debug::debug_clear),
        );

    // Terminal (PTY) is unavailable on Android (portable-pty/termios does not
    // compile there); everything else is identical.
    #[cfg(not(target_os = "android"))]
    {
        router = router
            .route("/pty", post(pty::create_pty).get(pty::list_ptys))
            .route("/pty/{id}/ticket", post(pty::pty_ticket))
            .route("/pty/{id}/connect", get(pty::pty_connect));
    }

    // Silence unused-mut on Android where no PTY routes are appended.
    let _ = &mut router;

    // Capability token (F0-5): ONE layer around the whole API instead of a
    // per-handler check, applied last so it also covers the PTY routes above.
    // `/pty/{id}/connect` opts out inside the middleware (ticket-authenticated
    // WebSocket upgrade). Wrapped by CORS in `server.rs`, so preflight is
    // answered before it reaches this layer.
    router.layer(axum::middleware::from_fn(crate::auth::require_token))
}
