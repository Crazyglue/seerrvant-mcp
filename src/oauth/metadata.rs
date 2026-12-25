use std::sync::Arc;

use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    response::{IntoResponse, Response},
};
use http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CLIENT_ID, redirect};
use crate::AppState;

pub async fn resource(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "resource": state.config.resource(),
        "authorization_servers": [state.config.public_url],
        "bearer_methods_supported": ["header"],
        "resource_name": "Seerr",
    }))
}

pub async fn server(State(state): State<Arc<AppState>>) -> Json<Value> {
    let url = &state.config.public_url;
    Json(json!({
        "issuer": url,
        "authorization_endpoint": format!("{url}/oauth/authorize"),
        "token_endpoint": format!("{url}/oauth/token"),
        "registration_endpoint": format!("{url}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["offline_access"],
        "authorization_response_iss_parameter_supported": true,
    }))
}

#[derive(Deserialize)]
pub struct Registration {
    #[serde(default)]
    redirect_uris: Vec<String>,
}

/// Nothing is stored: every client gets the same ID, and the redirect address
/// is checked again when it is used.
pub async fn register(body: Result<Json<Registration>, JsonRejection>) -> Response {
    let Ok(Json(Registration { redirect_uris })) = body else {
        return error("invalid_client_metadata", "Expected JSON client metadata");
    };
    if redirect_uris.is_empty() || !redirect_uris.iter().all(|uri| redirect::is_allowed(uri)) {
        return error("invalid_redirect_uri", "Only Claude can sign in here");
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "client_id": CLIENT_ID,
            "redirect_uris": redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })),
    )
        .into_response()
}

fn error(code: &str, description: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": code, "error_description": description })),
    )
        .into_response()
}
