//! Bebok headless engine: axum HTTP + SSE server.

#![allow(clippy::result_large_err)]

mod auth;
mod cli;
mod copilot_server;
mod cors;
mod error;
mod mcp_server;
mod middleware;
mod routes;
mod server;
mod services;
mod share_guest_api;
pub mod share_server;
mod state;

fn default_log_filter() -> &'static str {
    "info,chromiumoxide::handler=error,tantivy=warn"
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().is_some_and(|a| a == "cli-hook") {
        let event = args.get(1).map(String::as_str).unwrap_or_default();
        let code = cli::run_hook(event).await;
        bebok_tools::processes::ProcessRegistry::global().kill_all_blocking();
        std::process::exit(code);
    }

    let mcp_mode = args.first().is_some_and(|a| a == "mcp");

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                if mcp_mode {
                    "warn,chromiumoxide::handler=error".into()
                } else {
                    default_log_filter().into()
                }
            }),
        )
        .init();

    if mcp_mode {
        let spec = mcp_server::parse_mcp_cli(&args[1..])?;
        let result = mcp_server::run(spec).await;
        bebok_tools::processes::ProcessRegistry::global().kill_all_blocking();
        return result;
    }

    let spec = cli::parse_cli(&args)?;

    auth::init_token(spec.token.clone());

    let result = server::serve(spec).await;
    let swept = bebok_tools::processes::ProcessRegistry::global().kill_all_blocking();
    if swept > 0 {
        tracing::warn!("swept {swept} background process(es) still running at exit");
    }
    result
}
