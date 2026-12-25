//! A small OAuth server with one job: turn a sign-in into a Seerr session.

mod attempts;
mod authorize;
mod metadata;
mod pages;
pub(crate) mod redirect;
mod store;
mod token;

use std::sync::Arc;

use axum::{
    Router,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

pub use attempts::Attempts;
pub use store::SignIns;

use crate::AppState;

/// Every client shares this public ID, so registrations aren't stored.
const CLIENT_ID: &str = "seerrvant-mcp";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(metadata::resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(metadata::resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(metadata::server),
        )
        .route("/oauth/register", post(metadata::register))
        .route(
            "/oauth/authorize",
            get(authorize::show).post(authorize::submit),
        )
        .route("/oauth/plex/callback", get(authorize::plex_callback))
        .route("/oauth/token", post(token::exchange))
}

/// 256 random bits, safe for URLs, cookies and HTML.
fn random_id() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the system random source works");
    URL_SAFE_NO_PAD.encode(bytes)
}

fn same_secret(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
