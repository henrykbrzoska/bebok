//! Server bootstrap: state assembly, router, `BEBOK_READY` handshake, serve.
//!
//! `stdout` carries exactly one line — `BEBOK_READY http://host:port/?token=…`
//! — which the Tauri shell parses to discover the port (and, since F0-5, to
//! hand the per-launch capability token to the webview). Everything else logs
//! to `stderr` via `tracing`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::middleware;

#[cfg(not(target_os = "android"))]
use bebok_pty::PtyManager;

use bebok_core::{DebugLog, InstanceStore, LLM_TRACE};

use crate::cli::BindSpec;
use crate::cors::cors_layer;
use crate::middleware::log_http;
use crate::routes::build_api_router;
use crate::state::AppState;

/// Assemble shared state + the router (without CORS layer — applied later
/// in [`serve`] once the actual port is known).
pub fn build_app() -> (Router, AppState) {
    let store = InstanceStore::new();

    // Single debug.log file, cleared on startup (fresh every app open).
    // It lives in the engine data dir: the config is in the database now, so
    // there is no "config directory" to sit beside any more.
    let debug = Arc::new(DebugLog::new(
        bebok_core::session::persist::data_root().join("debug.log"),
    ));
    {
        // Forward engine-side LLM debug events into the debug log.
        // Survives broadcast lag (a lagged receiver resyncs) and only exits
        // when the bus itself is closed, so the last request/response pair
        // is never silently dropped.
        let mut rx = store.bus().subscribe();
        let debug = debug.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if ev.kind == "debug.log" {
                            let p = &ev.properties;
                            debug.log(
                                p.get("source").and_then(|v| v.as_str()).unwrap_or("llm"),
                                p.get("kind").and_then(|v| v.as_str()).unwrap_or("request"),
                                p.get("title").and_then(|v| v.as_str()).unwrap_or("llm"),
                                p.get("detail").and_then(|v| v.as_str()).unwrap_or(""),
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("debug log forwarder lagged, skipped {n} events");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // CLI provider debug logging (spawn command + stdin, stdout/stderr, exit)
    // is disabled for releases. Uncomment both blocks to trace CLI turns in
    // the Debug view.
    //
    // {
    //     // Show the exact command a CLI provider was spawned with (argv only,
    //     // long arguments shortened; the environment with the hook token is
    //     // never logged).
    //     let debug = debug.clone();
    //     bebok_cli_agents::set_command_observer(move |info| {
    //         let mut detail = format!(
    //             "{}  (cwd={} stdin_bytes={})",
    //             info.command_line,
    //             info.cwd.display(),
    //             info.stdin_bytes
    //         );
    //         if let Some(preview) = &info.stdin_preview {
    //             detail.push_str("  stdin: ");
    //             detail.push_str(preview);
    //         }
    //         debug.log("cli", "request", format!("cli {}", info.backend), detail);
    //     });
    // }
    // {
    //     // What the CLI printed (stdout events, stderr) and how it ended.
    //     let debug = debug.clone();
    //     bebok_cli_agents::set_output_observer(move |out| {
    //         use bebok_cli_agents::CliOutputKind;
    //         let (kind, label) = match out.kind {
    //             CliOutputKind::Stdout => ("response", "stdout"),
    //             CliOutputKind::Stderr => ("stderr", "stderr"),
    //             CliOutputKind::Exit if out.text.starts_with("exit code=0 ") => {
    //                 ("response", "exit")
    //             }
    //             CliOutputKind::Exit => ("error", "exit"),
    //         };
    //         debug.log(
    //             "cli",
    //             kind,
    //             format!("cli {} {label} (pid {})", out.backend, out.pid),
    //             out.text.clone(),
    //         );
    //     });
    // }

    // F9-14: republish background-process output/exit on the event bus as
    // `process.output` / `process.exited` (throttled per process).
    crate::routes::processes::spawn_bridge(store.clone());

    // LLM trace: last 2 request/response payloads (memory-only, global).
    // The LazyLock global is the single source of truth; turn.rs pushes there,
    // and both AppState and the debug route read from the same Arc.
    let llm_trace = LLM_TRACE.clone();

    let state = AppState {
        store,
        #[cfg(not(target_os = "android"))]
        ptys: Arc::new(PtyManager::new()),
        debug,
        llm_trace,
        remote_extensions: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
        command_queue: Arc::new(tokio::sync::Mutex::new(crate::state::CommandRegistry::new())),
        copilot_logins: Default::default(),
        batches: Arc::new(match bebok_core::BatchStore::open_default() {
            Ok(store) => store,
            Err(e) => {
                tracing::error!("batch store: SQLite unavailable, batches stay in memory: {e}");
                bebok_core::BatchStore::new()
            }
        }),
    };

    // A task still marked `running` after a restart belongs to a dead process.
    match bebok_core::scheduler::recover_interrupted() {
        Ok(0) => {}
        Ok(n) => tracing::warn!("marked {n} interrupted scheduled task(s) as failed"),
        Err(e) => tracing::error!("scheduler startup recovery failed: {e}"),
    }

    // Scheduler: tick-loop that fires due tasks via create_session + prompt_turn.
    crate::routes::schedules::spawn_scheduler(state.clone());

    // CORS is NOT applied here — `serve()` adds it after `TcpListener::bind`
    // so the actual port is included in allowed origins.
    let app = build_api_router()
        // Image attachments: up to 5 images x 5 MiB base64 (~35 MB JSON).
        // Axum's default 2 MiB Json limit would reject those with 413 before
        // our validator runs, so disable it here; size rules live in
        // `bebok_core::agent::images::validate_agent_images`.
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(state.clone(), log_http))
        .with_state(state.clone());
    (app, state)
}

/// Bind, print `BEBOK_READY`, and serve until Ctrl-C.
pub async fn serve(bind: BindSpec) -> anyhow::Result<()> {
    // On startup, detect interpreter/tool binary paths and persist them to the
    // global config when nothing is configured yet (idempotent).
    bebok_core::config::ensure_global_runtimes();

    let (app, state) = build_app();

    // Plugin host: attach the engine bus so every published event is observed
    // by registered plugins (event-observer fan-out). Registration happens
    // code-side, e.g. in an embedding app or a future cdylib loader.
    // (Subscribing here vs before route-building is unobservable: broadcast
    // delivers to all subscribers; attach is idempotent, first bus wins.)
    let bus = state.store.bus();
    bebok_core::PluginHost::global().attach(&bus).await;
    // Auto-rescan: in-process plugin that debounces file writes and nudges
    // the built-in code index (incremental rescan).
    bebok_core::PluginHost::global()
        .register(std::sync::Arc::new(
            bebok_core::plugin::index_rescan::IndexRescanPlugin::new(),
        ))
        .await;

    // `--global`: pre-warm the hub instance (`__global__`, data_dir/global/)
    // so the first hub session has no cold-start cost. Lazy creation in
    // get_or_create_instance covers the flag-less path identically.
    if bind.global
        && let Err(e) = state.store.get_or_create_instance("").await
    {
        tracing::warn!("--global pre-warm failed: {e:#}");
    }

    // `--port 0` lets the OS pick a free port; we must announce the real one.
    let addr = std::net::SocketAddr::new(bind.host, bind.port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            anyhow::bail!(
                "port {addr} is already in use — kill the occupying process or pick a \
                 different port with --port"
            );
        }
        Err(e) => return Err(e.into()),
    };
    let actual = listener.local_addr()?;
    tracing::info!("bebok engine listening on http://{actual}");

    // Session sharing (PR1): guest listener on 127.0.0.1:0, no
    // capability-token layer (guest tokens ride in the URL/body). The
    // Cloudflare quick tunnel forwards to this port. Started always (cheap:
    // one loopback socket); sharing itself is gated on `share.enabled`.
    let share_listener =
        tokio::net::TcpListener::bind(std::net::SocketAddr::new(bind.host, 0)).await?;
    let share_addr = share_listener.local_addr()?;
    bebok_core::ShareManager::global().set_listener_addr(share_addr);
    tracing::info!("share guest listener on http://{share_addr}");
    let share_app = crate::share_server::build_share_router(state.clone());
    let share_srv = axum::serve(
        share_listener,
        share_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    });
    let share_handle = tokio::spawn(async move {
        if let Err(e) = share_srv.await {
            tracing::warn!("share listener exited: {e:#}");
        }
    });

    // Session sharing: every 30 s drop expired invites and stop the tunnel
    // when no active invite remains.
    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tick.tick().await;
            bebok_core::ShareManager::global().stop_if_empty().await;
        }
    });

    // CLI hooks (`bebok-server cli-hook <event>`) are a child process of a CLI
    // provider and need a URL to call back to; the desktop sidecar binds a
    // random port, so this is only knowable here.
    crate::routes::cli_hook::set_engine_base_url(format!("http://{actual}"));
    // The Copilot callback URL follows the real port (`--port 0` = random).
    crate::routes::providers::set_engine_base_url(format!("http://{actual}"));

    // Apply CORS *after* binding so the actual port (random or custom) is
    // included in the allowed origins.
    let app = app.layer(cors_layer(actual.port()));

    // Machine-readable handshake for the parent (Tauri sidecar spawn).
    // The ONLY stdout line.
    //
    // The per-launch capability token (F0-5) rides along as a query parameter:
    // every existing launcher (Tauri sidecar reader, Android
    // `EngineLauncherPlugin`) forwards the whole string to the webview as
    // `baseUrl` verbatim, so the client receives the token with no shell
    // change. `transport.strategy.ts` splits it off before building request
    // URLs. stdout is a private pipe to the launcher — the token is never
    // logged to stderr.
    if crate::auth::disabled() {
        println!("BEBOK_READY http://{actual}");
    } else {
        println!(
            "BEBOK_READY http://{actual}/?token={}",
            crate::auth::token()
        );
    }
    use std::io::Write as _;
    let _ = std::io::stdout().flush();

    // `into_make_service_with_connect_info` gives handlers the peer address,
    // which is how the CLI hook bridge enforces loopback-only.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;

    // Session sharing: stop the tunnel and drop the listener task with us.
    bebok_core::ShareManager::global().stop_if_empty().await;
    share_handle.abort();

    // Engine shutdown: revoke every CLI hook token (they are never on disk).
    bebok_core::TurnTokenStore::global().clear_all();
    // No long-lived CLI (`extra.persistent`) outlives the engine either.
    let closed = bebok_cli_agents::session_pool::global().close_all().await;
    if closed > 0 {
        tracing::info!("closed {closed} persistent CLI process(es)");
    }
    // F9-14: no background process (dev server, watcher) outlives the engine.
    let killed = bebok_tools::processes::ProcessRegistry::global()
        .kill_all()
        .await;
    if !killed.is_empty() {
        tracing::info!(
            "stopped {} background process(es) on shutdown",
            killed.len()
        );
    }
    Ok(())
}
