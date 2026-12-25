use std::process::ExitCode;

use seerrvant_mcp::config::Config;
use tracing_subscriber::EnvFilter;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main]
async fn main() -> ExitCode {
    let result = match std::env::args().nth(1).as_deref() {
        None => serve().await,
        Some("healthcheck") => healthcheck().await,
        Some(other) => Err(format!("unknown command: {other}").into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("seerrvant-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> Result<()> {
    let config = Config::from_env()?;
    tracing_subscriber::fmt()
        .with_env_filter(log_filter())
        .init();

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port)).await?;
    tracing::info!(port = config.port, public_url = %config.public_url, "listening");
    axum::serve(listener, seerrvant_mcp::app(config)?)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

/// `rmcp` logs several lines for every call at `info`, so it only logs
/// warnings unless `RUST_LOG` names it, as in `info,rmcp=info`.
///
/// HTTP libraries can log headers and bodies at low levels, so `RUST_LOG`
/// can't turn those up.
fn log_filter() -> EnvFilter {
    let level = std::env::var("RUST_LOG").unwrap_or_default();
    let filter = EnvFilter::try_new(format!("info,rmcp=warn,{level}"))
        .unwrap_or_else(|_| EnvFilter::new("info,rmcp=warn"));
    ["h2", "hyper", "hyper_util", "reqwest", "rustls"]
        .iter()
        .fold(filter, |filter, library| {
            filter.add_directive(format!("{library}=info").parse().expect("valid directive"))
        })
}

/// Docker stops containers with SIGTERM, which a container's first process
/// ignores unless it handles it.
async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

/// Lets Docker check the server without `curl` in the image.
async fn healthcheck() -> Result<()> {
    let port = seerrvant_mcp::config::port_from_env()?;
    reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()?
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}
