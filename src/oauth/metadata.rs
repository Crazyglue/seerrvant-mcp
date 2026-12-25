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
/// is checked again when it is used. Some clients register several addresses,
/// so the reply lists only the ones that will work.
pub async fn register(
    State(state): State<Arc<AppState>>,
    body: Result<Json<Registration>, JsonRejection>,
) -> Response {
    let Ok(Json(Registration { mut redirect_uris })) = body else {
        return error("invalid_client_metadata", "Expected JSON client metadata");
    };
    redirect_uris
        .retain(|uri| redirect::client(uri, &state.config.allowed_redirect_uris).is_some());
    if redirect_uris.is_empty() {
        return error(
            "invalid_redirect_uri",
            "This app isn't allowed to sign in here. The server's owner can add its \
             redirect address to ALLOWED_REDIRECT_URIS",
        );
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
