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

    let debug = Arc::new(DebugLog::new(
        bebok_core::session::persist::data_root().join("debug.log"),
    ));
    {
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

    crate::routes::processes::spawn_bridge(store.clone());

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

    match bebok_core::scheduler::recover_interrupted() {
        Ok(0) => {}
        Ok(n) => tracing::warn!("marked {n} interrupted scheduled task(s) as failed"),
        Err(e) => tracing::error!("scheduler startup recovery failed: {e}"),
    }

    crate::routes::schedules::spawn_scheduler(state.clone());

    let app = build_api_router()
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(state.clone(), log_http))
        .with_state(state.clone());
    (app, state)
}

/// Bind, print `BEBOK_READY`, and serve until Ctrl-C.
pub async fn serve(bind: BindSpec) -> anyhow::Result<()> {
    bebok_core::config::ensure_global_runtimes();

    let (app, state) = build_app();

    let bus = state.store.bus();
    bebok_core::PluginHost::global().attach(&bus).await;
    bebok_core::PluginHost::global()
        .register(std::sync::Arc::new(
            bebok_core::plugin::index_rescan::IndexRescanPlugin::new(),
        ))
        .await;

    if bind.global
        && let Err(e) = state.store.get_or_create_instance("").await
    {
        tracing::warn!("--global pre-warm failed: {e:#}");
    }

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

    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tick.tick().await;
            bebok_core::ShareManager::global().stop_if_empty().await;
        }
    });

    crate::routes::cli_hook::set_engine_base_url(format!("http://{actual}"));
    crate::routes::providers::set_engine_base_url(format!("http://{actual}"));

    let app = app.layer(cors_layer(actual.port()));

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

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;

    bebok_core::ShareManager::global().stop_if_empty().await;
    share_handle.abort();

    bebok_core::TurnTokenStore::global().clear_all();
    let closed = bebok_cli_agents::session_pool::global().close_all().await;
    if closed > 0 {
        tracing::info!("closed {closed} persistent CLI process(es)");
    }
    let models = bebok_core::local_model::LocalModelManager::global()
        .shutdown_all()
        .await;
    if !models.is_empty() {
        tracing::info!("stopped {} local model server(s)", models.len());
    }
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
