//! Checks the caller's session before any request reaches the MCP server.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http::{StatusCode, header};

use crate::{
    AppState,
    seerr::{Session, SessionError},
};

/// Adds the caller's [`UserClient`](crate::seerr::UserClient) to the request.
///
/// This happens here because a tool can't answer with `401`, and Seerr uses
/// `403` for both an ended session and a refused action.
pub async fn require_session(
    State(state): State<Arc<AppState>>,
    mut request: Request,
    next: Next,
) -> Response {
    // Removed so that nothing further in can log it.
    let Some(token) = request.headers_mut().remove(header::AUTHORIZATION) else {
        return unauthorized(&state, "");
    };
    let session = token
        .to_str()
        .ok()
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .and_then(|(_, token)| Session::from_token(token.trim()));
    let Some(session) = session else {
        return unauthorized(&state, "error=\"invalid_token\", ");
    };

    let client = state.seerr.as_user(session);
    match client.me().await {
        Ok(user) => {
            tracing::debug!(user = user.id, "authenticated");
            request.extensions_mut().insert(client);
            next.run(request).await
        }
        Err(SessionError::Ended) => unauthorized(&state, "error=\"invalid_token\", "),
        // Not a 401: a Seerr outage must not sign people out.
        Err(error) => {
            tracing::warn!(%error, "session check failed");
            (StatusCode::BAD_GATEWAY, "Seerr is not available right now").into_response()
        }
    }
}

fn unauthorized(state: &AppState, error: &str) -> Response {
    let challenge = format!(
        "Bearer {error}resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
        state.config.public_url
    );
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        "Sign in required",
    )
        .into_response()
}
