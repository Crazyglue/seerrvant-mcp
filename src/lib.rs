//! MCP server for Seerr. Each person signs in with Plex and acts as themselves.
//! See `docs/architecture.md` for the design.

pub mod auth;
pub mod config;
pub mod oauth;
pub mod plex;
pub mod seerr;
pub mod tools;

use std::sync::Arc;

use axum::{Router, extract::DefaultBodyLimit, middleware, routing::get};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use crate::{
    config::Config,
    oauth::{Attempts, SignIns},
    plex::Plex,
    seerr::Seerr,
    tools::SeerTools,
};

const MAX_OAUTH_BODY: usize = 64 * 1024;

pub struct AppState {
    pub config: Config,
    pub plex: Plex,
    pub seerr: Seerr,
    pub sign_ins: SignIns,
    pub attempts: Attempts,
}

pub fn app(config: Config) -> Result<Router, reqwest::Error> {
    let mcp_config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts([config.public_host()]);
    let mcp = StreamableHttpService::new(
        || Ok(SeerTools::new()),
        Arc::new(LocalSessionManager::default()),
        mcp_config,
    );

    let state = Arc::new(AppState {
        plex: Plex::new(&config)?,
        seerr: Seerr::new(&config)?,
        sign_ins: SignIns::new(config.sign_in_ttl, config.code_ttl),
        attempts: Attempts::new(
            config.password_try_limit,
            config.password_total_limit,
            config.password_try_window,
        ),
        config,
    });

    let mcp = Router::new()
        .route_service("/mcp", mcp)
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_session,
        ));

    Ok(Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(oauth::routes().layer(DefaultBodyLimit::max(MAX_OAUTH_BODY)))
        .merge(mcp)
        .with_state(state))
}
