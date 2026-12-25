//! The part of sign-in that happens in the user's browser.

use std::sync::Arc;

use axum::{
    Form,
    extract::{
        Query, State,
        rejection::{FormRejection, QueryRejection},
    },
    response::{IntoResponse, Response},
};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::Deserialize;
use url::Url;

use super::{
    CLIENT_ID, is_base64url, pages, random_id, redirect, same_secret,
    store::{ClientRequest, Grant, SignIn},
};
use crate::{
    AppState,
    seerr::{LoginError, Password, Session},
};

/// The `__Host-` prefix stops other subdomains from setting this cookie.
const COOKIE: &str = "__Host-seerrvant-mcp-browser";
const MAX_STATE_LENGTH: usize = 4096;
/// The longest valid email address.
const MAX_EMAIL_BYTES: usize = 254;
/// Our own limit, far above any real password.
const MAX_PASSWORD_BYTES: usize = 1024;

#[derive(Deserialize)]
pub struct AuthorizeParams {
    client_id: Option<String>,
    redirect_uri: Option<String>,
    response_type: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    resource: Option<String>,
    state: Option<String>,
}

pub async fn show(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    params: Result<Query<AuthorizeParams>, QueryRejection>,
) -> Response {
    let Ok(Query(params)) = params else {
        return bad_link();
    };
    // Never redirect until the client and its address are known to be good.
    let (Some(CLIENT_ID), Some(redirect_uri)) = (params.client_id.as_deref(), params.redirect_uri)
    else {
        return bad_link();
    };
    let Some(app) = redirect::client(&redirect_uri, &state.config.allowed_redirect_uris) else {
        return bad_link();
    };
    if params
        .state
        .as_ref()
        .is_some_and(|state| state.len() > MAX_STATE_LENGTH)
    {
        return bad_link();
    }
    let mut client = ClientRequest {
        redirect_uri,
        app,
        code_challenge: String::new(),
        state: params.state,
    };

    if params.response_type.as_deref() != Some("code") {
        return back_to_client(&state, &client, ("error", "unsupported_response_type"));
    }
    // A SHA-256 hash is always 43 characters in base64url.
    match params.code_challenge {
        Some(challenge)
            if params.code_challenge_method.as_deref() == Some("S256")
                && challenge.len() == 43
                && is_base64url(&challenge) =>
        {
            client.code_challenge = challenge;
        }
        _ => return back_to_client(&state, &client, ("error", "invalid_request")),
    }
    if params
        .resource
        .is_some_and(|resource| resource != state.config.resource())
    {
        return back_to_client(&state, &client, ("error", "invalid_target"));
    }

    // Every check on the request has passed, so now ask Seerr which methods
    // it offers. If it clearly offers none this app supports, say so and
    // store no sign-in.
    let methods = state.seerr.sign_in_methods().await;
    if !methods.plex && !methods.password {
        return pages::message(
            StatusCode::SERVICE_UNAVAILABLE,
            "No sign-in method available",
            "This Seerr server has no sign-in method this app supports. Ask its \
             owner to turn one on.",
        );
    }

    // Reusing the cookie lets two sign-ins run in different tabs.
    let browser = browser_cookie(&headers).unwrap_or_else(random_id);
    let sign_in = SignIn {
        client,
        browser: browser.clone(),
        form_token: random_id(),
        pin: None,
        methods,
    };
    let id = state.sign_ins.start(sign_in.clone());

    let mut response = pages::consent(&id, &sign_in);
    let max_age = state.config.sign_in_ttl.as_secs();
    let cookie =
        format!("{COOKIE}={browser}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite=Lax");
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::try_from(cookie).expect("cookie is ASCII"),
    );
    response
}

#[derive(Deserialize)]
pub struct ConsentForm {
    id: String,
    form_token: String,
    action: String,
    /// Only the password form sends these. A request without them is treated
    /// as an empty field. No `Debug` on this type: the password must never be
    /// printed.
    email: Option<String>,
    password: Option<Password>,
}

pub async fn submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    form: Result<Form<ConsentForm>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return bad_link();
    };
    let Some(sign_in) = state.sign_ins.get(&form.id) else {
        return expired();
    };
    if !is_same_browser(&headers, &sign_in) || !same_secret(&form.form_token, &sign_in.form_token) {
        return expired();
    }
    match form.action.as_str() {
        "continue" => {
            if !sign_in.methods.plex {
                return method_not_offered();
            }
            continue_with_plex(&state, &sign_in, &form.id).await
        }
        "password" => {
            if !sign_in.methods.password {
                return method_not_offered();
            }
            submit_password(&state, &sign_in, &form).await
        }
        // "cancel", and any action that isn't offered, cancels the sign-in.
        _ => {
            state.sign_ins.finish(&form.id);
            back_to_client(&state, &sign_in.client, ("error", "access_denied"))
        }
    }
}

/// The Plex path: keep the sign-in's first pin, so a double-click or a second
/// tab lands on the same Plex page, then send the browser to Plex.
async fn continue_with_plex(state: &Arc<AppState>, sign_in: &SignIn, id: &str) -> Response {
    let return_to = format!("{}/oauth/plex/callback?id={}", state.config.public_url, id);
    // Two submits at once can both see no pin, so the store settles which
    // pin wins and both redirect to it.
    let pin = if let Some(pin) = &sign_in.pin {
        pin.clone()
    } else {
        let pin = match state.plex.create_pin().await {
            Ok(pin) => pin,
            Err(error) => {
                tracing::warn!(error = %error.without_url(), "could not start Plex sign-in");
                return plex_unavailable();
            }
        };
        match state.sign_ins.set_pin(id, pin) {
            Some(pin) => pin,
            None => return expired(),
        }
    };
    see_other(&state.plex.sign_in_url(&pin, &return_to))
}

/// The password path. Everything that can be refused without talking to
/// Seerr — an empty or over-long field, or no tries left — is refused here,
/// so a guess that can't work never reaches Seerr and never counts.
async fn submit_password(state: &Arc<AppState>, sign_in: &SignIn, form: &ConsentForm) -> Response {
    // Trim the email; never change the password.
    let email = form.email.as_deref().unwrap_or("").trim().to_owned();
    let password = form
        .password
        .as_ref()
        .filter(|password| (1..=MAX_PASSWORD_BYTES).contains(&password.expose().len()))
        .filter(|_| (1..=MAX_EMAIL_BYTES).contains(&email.len()));
    let Some(password) = password else {
        return pages::consent_error(
            &form.id,
            sign_in,
            StatusCode::BAD_REQUEST,
            "Enter your email address and password.",
            Some(&email),
        );
    };

    // Take a try before calling Seerr, under one lock, so parallel guesses
    // can't each see room and all get through.
    let Some(take) = state.attempts.take(&email) else {
        tracing::warn!("refused a password sign-in: too many failed tries");
        let mut message = String::from("Too many failed tries. Wait 15 minutes and try again");
        if sign_in.methods.plex {
            message.push_str(", or continue with Plex");
        }
        message.push('.');
        return pages::consent_error(
            &form.id,
            sign_in,
            StatusCode::TOO_MANY_REQUESTS,
            &message,
            Some(&email),
        );
    };

    match state.seerr.login_with_password(&email, password).await {
        Ok(session) => {
            // Success: the try is given back, then the sign-in is finished.
            state.attempts.give_back(take);
            // A second correct submit at the same time finishes the sign-in
            // first; this one finds it gone.
            if state.sign_ins.finish(&form.id).is_none() {
                return expired();
            }
            complete_sign_in(state, sign_in, session)
        }
        // Seerr's own 403: the email or password is wrong. The try stays
        // counted and the sign-in stays open. The same text whether or not
        // the account exists, so it can't be used to probe for accounts.
        Err(LoginError::AccessDenied) => pages::consent_error(
            &form.id,
            sign_in,
            StatusCode::FORBIDDEN,
            "That email address or password isn't right.",
            Some(&email),
        ),
        // Anything else, including a 403 from a proxy that isn't Seerr's
        // JSON: the try is given back and the sign-in stays open.
        Err(error) => {
            tracing::warn!(%error, "Seerr password sign-in failed");
            state.attempts.give_back(take);
            pages::consent_error(
                &form.id,
                sign_in,
                StatusCode::BAD_GATEWAY,
                "Couldn't sign in to Seerr. Try again in a moment. If it keeps \
                 happening, ask the server's owner whether password sign-in is \
                 turned on.",
                Some(&email),
            )
        }
    }
}

/// Finish a successful sign-in the way the Plex callback does: issue a code
/// for the client's session and redirect back to it. Shared so both routes
/// hand the client exactly the same thing.
fn complete_sign_in(state: &Arc<AppState>, sign_in: &SignIn, session: Session) -> Response {
    tracing::info!("sign-in completed");
    let client = sign_in.client.clone();
    let code = state.sign_ins.issue_code(Grant {
        client: client.clone(),
        session,
    });
    back_to_client(state, &client, ("code", &code))
}

/// An action for a method Seerr didn't offer. Refused without an upstream
/// call, and the sign-in is left open so another method can still be used.
fn method_not_offered() -> Response {
    pages::message(
        StatusCode::BAD_REQUEST,
        "Sign-in method not available",
        "This sign-in doesn't offer that method. Start again from your AI app.",
    )
}

#[derive(Deserialize)]
pub struct CallbackParams {
    id: String,
}

pub async fn plex_callback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    params: Result<Query<CallbackParams>, QueryRejection>,
) -> Response {
    let Ok(Query(CallbackParams { id })) = params else {
        return bad_link();
    };
    let Some(sign_in) = state.sign_ins.get(&id) else {
        return expired();
    };
    // A different browser means this person was sent a link to approve someone
    // else's sign-in. Cancel it so it can't be completed.
    if !is_same_browser(&headers, &sign_in) {
        state.sign_ins.finish(&id);
        tracing::warn!("cancelled a sign-in that returned in a different browser");
        return pages::message(
            StatusCode::BAD_REQUEST,
            "Sign-in cancelled",
            "This sign-in was started in a different browser. If someone sent you the link, \
             don't use it. Otherwise, start again from your AI app.",
        );
    }
    let Some(pin) = &sign_in.pin else {
        return expired();
    };

    let token = match state.plex.wait_for_token(pin).await {
        Ok(Some(token)) => token,
        // The sign-in stays open, so reloading this page works.
        Ok(None) => {
            return pages::message(
                StatusCode::OK,
                "Not signed in yet",
                "Plex hasn't confirmed your sign-in. If you approved it, reload this page. \
                 Otherwise, start again from your AI app.",
            );
        }
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "could not check Plex sign-in");
            return plex_unavailable();
        }
    };
    // From here the sign-in is used up, so two reloads can't both complete it.
    if state.sign_ins.finish(&id).is_none() {
        return expired();
    }

    let session = match state.seerr.login(token).await {
        Ok(session) => session,
        Err(LoginError::AccessDenied) => {
            return pages::message(
                StatusCode::FORBIDDEN,
                "No access to Seerr",
                "This Plex account doesn't have access to this Seerr server. \
                 Ask the server's owner to add you.",
            );
        }
        Err(error) => {
            tracing::warn!(%error, "Seerr sign-in failed");
            return pages::message(
                StatusCode::BAD_GATEWAY,
                "Couldn't sign in to Seerr",
                "Something went wrong between this server and Seerr. Start again from your AI app.",
            );
        }
    };

    complete_sign_in(&state, &sign_in, session)
}

fn is_same_browser(headers: &HeaderMap, sign_in: &SignIn) -> bool {
    browser_cookie(headers).is_some_and(|cookie| same_secret(&cookie, &sign_in.browser))
}

fn browser_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_owned())
        .filter(|value| value.len() == 43 && is_base64url(value))
}

fn back_to_client(state: &AppState, client: &ClientRequest, result: (&str, &str)) -> Response {
    let mut url = Url::parse(&client.redirect_uri).expect("redirect address was checked");
    {
        let mut query = url.query_pairs_mut();
        query.append_pair(result.0, result.1);
        if let Some(state) = &client.state {
            query.append_pair("state", state);
        }
        query.append_pair("iss", &state.config.public_url);
    }
    see_other(url.as_str())
}

fn see_other(url: &str) -> Response {
    let location = HeaderValue::try_from(url).expect("URL is encoded");
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        ],
    )
        .into_response()
}

fn bad_link() -> Response {
    pages::message(
        StatusCode::BAD_REQUEST,
        "This link doesn't work",
        "The sign-in request isn't valid. Start again from your AI app.",
    )
}

fn expired() -> Response {
    pages::message(
        StatusCode::BAD_REQUEST,
        "Sign-in expired",
        "This sign-in has expired or was already used. Start again from your AI app.",
    )
}

fn plex_unavailable() -> Response {
    pages::message(
        StatusCode::BAD_GATEWAY,
        "Couldn't reach Plex",
        "Plex isn't responding. Wait a moment, then reload this page.",
    )
}
