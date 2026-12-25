//! The token endpoint: trades a code or a refresh token for a session.

use std::sync::Arc;

use axum::{
    Form, Json,
    extract::{State, rejection::FormRejection},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{HeaderValue, StatusCode, header};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{CLIENT_ID, same_secret};
use crate::{
    AppState,
    seerr::{Session, SessionError},
};

/// 30 days, the length of a Seerr session.
const EXPIRES_IN: u64 = 2_592_000;

#[derive(Deserialize)]
pub struct TokenRequest {
    grant_type: Option<String>,
    client_id: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    resource: Option<String>,
}

pub async fn exchange(
    State(state): State<Arc<AppState>>,
    form: Result<Form<TokenRequest>, FormRejection>,
) -> Response {
    let Ok(Form(request)) = form else {
        return respond(error(StatusCode::BAD_REQUEST, "invalid_request"));
    };
    if request.client_id.as_deref() != Some(CLIENT_ID) {
        return respond(error(StatusCode::BAD_REQUEST, "invalid_client"));
    }
    if request
        .resource
        .as_deref()
        .is_some_and(|resource| resource != state.config.resource())
    {
        return respond(error(StatusCode::BAD_REQUEST, "invalid_target"));
    }

    let session = match request.grant_type.as_deref() {
        Some("authorization_code") => redeem(&state, &request),
        Some("refresh_token") => refresh(&state, &request).await,
        Some(_) => Err((StatusCode::BAD_REQUEST, "unsupported_grant_type")),
        None => Err((StatusCode::BAD_REQUEST, "invalid_request")),
    };
    respond(match session {
        Ok(session) => tokens(session),
        Err((status, code)) => error(status, code),
    })
}

/// Checks the code, the redirect address and the PKCE verifier. The code is
/// taken before these checks, so a failed exchange can't be retried.
fn redeem(state: &AppState, request: &TokenRequest) -> Result<Session, (StatusCode, &'static str)> {
    let (Some(code), Some(redirect_uri), Some(code_verifier)) = (
        request.code.as_deref(),
        request.redirect_uri.as_deref(),
        request.code_verifier.as_deref(),
    ) else {
        return Err((StatusCode::BAD_REQUEST, "invalid_request"));
    };
    let Some(grant) = state.sign_ins.redeem_code(code) else {
        return Err((StatusCode::BAD_REQUEST, "invalid_grant"));
    };
    let valid = redirect_uri == grant.client.redirect_uri
        && (43..=128).contains(&code_verifier.len())
        && same_secret(
            &URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier)),
            &grant.client.code_challenge,
        );
    valid
        .then_some(grant.session)
        .ok_or((StatusCode::BAD_REQUEST, "invalid_grant"))
}

async fn refresh(
    state: &AppState,
    request: &TokenRequest,
) -> Result<Session, (StatusCode, &'static str)> {
    let Some(token) = request.refresh_token.as_deref() else {
        return Err((StatusCode::BAD_REQUEST, "invalid_request"));
    };
    let Some(session) = Session::from_token(token) else {
        return Err((StatusCode::BAD_REQUEST, "invalid_grant"));
    };
    match state.seerr.as_user(session.clone()).me().await {
        Ok(_) => Ok(session),
        // Only an ended session is a bad grant. A Seerr outage must not
        // sign people out, so anything else is an outage.
        Err(SessionError::Ended) => Err((StatusCode::BAD_REQUEST, "invalid_grant")),
        Err(error) => {
            tracing::warn!(%error, "refresh failed");
            Err((StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable"))
        }
    }
}

fn tokens(session: Session) -> Response {
    // The refresh token is the same value, so nothing needs storing for it.
    let token = session.to_token();
    (
        StatusCode::OK,
        Json(json!({
            "access_token": token,
            "token_type": "Bearer",
            "expires_in": EXPIRES_IN,
            "refresh_token": token,
        })),
    )
        .into_response()
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn respond(response: Response) -> Response {
    let mut response = response;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
