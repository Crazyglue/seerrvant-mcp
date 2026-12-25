//! The app must never write a secret to the log. This lives in its own file
//! because the tracing subscriber is global, so only one test can install it.

mod common;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::*;
use serde_json::{Value, json};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// A `MakeWriter` that appends every event to a shared buffer.
#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Buffer {
    fn contents(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buffer {
    type Writer = Buffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Trace everything the app logs, but keep the HTTP libraries pinned to info
/// exactly like `main.rs` does, so their verbose header and body logging stays
/// off.
fn log_filter() -> EnvFilter {
    let filter = EnvFilter::new("trace");
    ["h2", "hyper", "hyper_util", "reqwest", "rustls"]
        .iter()
        .fold(filter, |filter, library| {
            filter.add_directive(format!("{library}=info").parse().expect("valid directive"))
        })
}

/// A JSON-RPC request to `/mcp` with the given bearer token.
fn mcp_request(token: &str, method: &str, params: Value) -> Request<Body> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    let mut req = request(Method::POST, "/mcp");
    *req.body_mut() = Body::from(body.to_string());
    let headers = req.headers_mut();
    headers.insert(header::HOST, HOST.parse().unwrap());
    headers.insert(
        header::ACCEPT,
        "application/json, text/event-stream".parse().unwrap(),
    );
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    req
}

#[tokio::test]
async fn no_secret_reaches_the_logs() {
    let buffer = Buffer::default();
    tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_env_filter(log_filter())
        .init();

    let env = Env::new().await;
    let router = &env.router;

    // A complete sign-in, run by hand so the consent cookie and form token
    // can be checked as secrets too.
    let plex_token = "plex-alice-do-not-log";
    env.plex.set_default_token(Some(plex_token));
    let (verifier, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let consent = parse_consent(&page);
    let consent_response = submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;
    assert_eq!(consent_response.status, StatusCode::SEE_OTHER);
    let callback = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(callback.status, StatusCode::SEE_OTHER);
    let code = callback
        .redirect_params()
        .into_iter()
        .find(|(name, _)| name == "code")
        .expect("the callback returns a code")
        .1;

    let token = exchange_code(router, &code, &verifier, CLAUDE_REDIRECT).await;
    assert_eq!(token.status, StatusCode::OK);
    let access_token = token.json()["access_token"].as_str().unwrap().to_owned();
    let session = token_to_cookie(&access_token);
    let authorization = format!("Bearer {access_token}");

    // A refresh, which re-uses the access token as the refresh token.
    let refresh = token_request(
        router,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", access_token.as_str()),
        ],
    )
    .await;
    assert_eq!(refresh.status, StatusCode::OK);

    // The whole /mcp surface, with the session alive. The fake Seerr has no
    // search endpoint, so the tool call may come back as a tool error; that
    // is fine, the call still has to be handled without a leak.
    let initialize = mcp_initialize(router, Some(&access_token)).await;
    assert_eq!(initialize.status, StatusCode::OK, "{}", initialize.body);
    let tools = send(router, mcp_request(&access_token, "tools/list", json!({}))).await;
    assert_eq!(tools.status, StatusCode::OK, "{}", tools.body);
    let search = send(
        router,
        mcp_request(
            &access_token,
            "tools/call",
            json!({ "name": "search_media", "arguments": { "query": "the matrix" } }),
        ),
    )
    .await;
    assert_eq!(search.status, StatusCode::OK, "{}", search.body);

    // A Seerr outage during the session check: bad gateway, not a leak.
    env.seerr.force_me(500, "seerr down");
    let outage = mcp_initialize(router, Some(&access_token)).await;
    assert_eq!(outage.status, StatusCode::BAD_GATEWAY, "{}", outage.body);

    // An ended session: unauthorized, and still no leak.
    env.seerr.clear_forced();
    env.seerr.end_session(plex_token);
    let ended = mcp_initialize(router, Some(&access_token)).await;
    assert_eq!(ended.status, StatusCode::UNAUTHORIZED, "{}", ended.body);

    // A sign-in that fails at the Seerr login step.
    let fail_token = "plex-fail-do-not-log";
    env.seerr.force_login(500, "seerr exploded");
    env.plex.set_default_token(Some(fail_token));
    let (fail_verifier, fail_challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &fail_challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let fail_consent = parse_consent(&page);
    submit_consent(
        router,
        &fail_consent.cookie,
        &fail_consent.id,
        &fail_consent.form_token,
        "continue",
    )
    .await;
    let callback = follow_callback(router, &fail_consent.cookie, &fail_consent.id).await;
    assert_eq!(callback.status, StatusCode::BAD_GATEWAY);

    // A failed and a successful password sign-in. Neither the email address nor
    // the password may reach the log, on any path.
    let email = "secret-email-do-not-log@example.com";
    let password = "secret-password-do-not-log";
    let wrong_password = "wrong-secret-do-not-log";
    env.seerr.clear_forced();
    env.seerr.set_public_settings(json!({
        "localLogin": true,
        "mediaServerLogin": true,
        "mediaServerType": 1,
    }));
    env.seerr
        .add_local_account(email, password, SeerrUser::new(3, "Secret", email));
    let (pw_verifier, pw_challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &pw_challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let pw_consent = parse_consent(&page);
    let pw_cookie = format!("{BROWSER_COOKIE}={}", pw_consent.cookie);
    let pw_form = |password: &str| {
        form_body(&[
            ("id", pw_consent.id.as_str()),
            ("form_token", pw_consent.form_token.as_str()),
            ("action", "password"),
            ("email", email),
            ("password", password),
        ])
    };
    // A wrong password: refused, the sign-in stays open.
    let wrong = submit_consent_raw(router, &pw_form(wrong_password), Some(&pw_cookie)).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
    // The right password: the sign-in completes.
    let right = submit_consent_raw(router, &pw_form(password), Some(&pw_cookie)).await;
    assert_eq!(right.status, StatusCode::SEE_OTHER, "{}", right.body);
    let pw_code = right
        .redirect_params()
        .into_iter()
        .find(|(name, _)| name == "code")
        .expect("the password sign-in returns a code")
        .1;
    let pw_token = exchange_code(router, &pw_code, &pw_verifier, CLAUDE_REDIRECT).await;
    assert_eq!(pw_token.status, StatusCode::OK);

    let logs = buffer.contents();
    assert!(
        logs.contains("seerrvant_mcp"),
        "no seerrvant_mcp event was captured:\n{logs}"
    );

    for secret in [
        plex_token,
        &session,
        &access_token,
        &authorization,
        &code,
        &verifier,
        &consent.cookie,
        &consent.form_token,
        fail_token,
        &fail_verifier,
        &fail_consent.cookie,
        &fail_consent.form_token,
        email,
        password,
        wrong_password,
        &pw_verifier,
        &pw_code,
        &pw_consent.cookie,
        &pw_consent.form_token,
    ] {
        assert!(
            !logs.contains(secret),
            "a secret leaked into the logs: {secret:?}\n--- logs ---\n{logs}"
        );
    }
}
