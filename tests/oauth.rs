//! Integration tests for the OAuth sign-in flow and the `/mcp` session check.
//! See `docs/architecture.md` for the behaviour each test pins down.

mod common;

use axum::http::{StatusCode, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::*;
use serde_json::json;

/// The Location without its query: the address a response redirects to.
fn redirect_base(location: &str) -> &str {
    location.split_once('?').map_or(location, |(base, _)| base)
}

/// The query pairs of a Plex sign-in URL. Plex keeps its query behind `#!`,
/// so it has to be picked out by hand (see `Plex::sign_in_url`).
fn plex_params(location: &str) -> Vec<(String, String)> {
    let query = location
        .split_once("#!?")
        .unwrap_or_else(|| panic!("not a Plex sign-in URL: {location}"))
        .1;
    url::form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// The id of the pin in a Plex sign-in URL. FakePlex names codes `CODE-{id}`.
fn plex_pin_id(location: &str) -> u64 {
    plex_params(location)
        .into_iter()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value)
        .and_then(|code| code.strip_prefix("CODE-").and_then(|id| id.parse().ok()))
        .expect("the Plex URL names a pin code")
}

// ---------------------------------------------------------------------------
// 1. Full happy path
// ---------------------------------------------------------------------------

#[tokio::test]
async fn happy_path_signin_token_and_mcp() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(Some("plex-alice-token"));
    let (verifier, challenge) = pkce();

    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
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

    // The browser is sent to Plex's sign-in page, which must return it to
    // this sign-in's callback.
    let plex_url = consent_response.location();
    assert!(
        plex_url.starts_with("https://app.plex.tv/auth/#!?"),
        "consent goes to Plex's sign-in page: {plex_url}"
    );
    let forward_url = plex_params(&plex_url)
        .into_iter()
        .find(|(name, _)| name == "forwardUrl")
        .map(|(_, value)| value)
        .expect("the Plex URL carries the return address");
    assert_eq!(
        forward_url,
        format!("{PUBLIC_URL}/oauth/plex/callback?id={}", consent.id),
        "Plex returns the browser to this sign-in's callback"
    );

    let callback = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(callback.status, StatusCode::SEE_OTHER);
    assert_eq!(
        redirect_base(&callback.location()),
        CLAUDE_REDIRECT,
        "the code goes back to exactly the client's address"
    );
    let params = callback.redirect_params();
    let param = |name| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    assert!(param("code").is_some(), "Location carries a code");
    assert_eq!(param("state").as_deref(), Some(DEFAULT_STATE));
    assert_eq!(param("iss").as_deref(), Some(PUBLIC_URL));
    let code = param("code").unwrap();

    let token = exchange_code(router, &code, &verifier, CLAUDE_REDIRECT).await;
    assert_eq!(token.status, StatusCode::OK);
    assert_eq!(token.header(header::CACHE_CONTROL), Some("no-store"));
    let body = token.json();
    assert_eq!(body["token_type"], json!("Bearer"));
    assert_eq!(body["expires_in"], json!(2_592_000));
    let access_token = body["access_token"].as_str().unwrap().to_owned();
    assert!(!access_token.is_empty());
    assert_eq!(body["refresh_token"], body["access_token"]);

    let mcp = mcp_initialize(router, Some(&access_token)).await;
    assert_eq!(mcp.status, StatusCode::OK, "{}", mcp.body);
    assert!(
        mcp.json().get("result").is_some(),
        "initialize returned a result"
    );

    let me_requests = env.seerr.me_requests();
    assert_eq!(me_requests.len(), 1);
    let expected_cookie = token_to_cookie(&access_token);
    assert_eq!(
        me_requests[0].connect_sid(),
        Some(expected_cookie.as_str()),
        "/auth/me received the exact connect.sid"
    );
}

// ---------------------------------------------------------------------------
// 2. Discovery documents and the 401 challenge
// ---------------------------------------------------------------------------

#[tokio::test]
async fn discovery_documents() {
    let env = Env::new().await;
    let router = &env.router;

    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let res = send(router, request(axum::http::Method::GET, path)).await;
        assert_eq!(res.status, StatusCode::OK, "{path}");
        let body = res.json();
        assert_eq!(
            body["resource"],
            json!(format!("{PUBLIC_URL}/mcp")),
            "{path}"
        );
        assert_eq!(body["authorization_servers"], json!([PUBLIC_URL]), "{path}");
    }

    let res = send(
        router,
        request(
            axum::http::Method::GET,
            "/.well-known/oauth-authorization-server",
        ),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    let body = res.json();
    assert_eq!(body["issuer"], json!(PUBLIC_URL));
    assert_eq!(body["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(body["response_types_supported"], json!(["code"]));
    assert_eq!(
        body["grant_types_supported"],
        json!(["authorization_code", "refresh_token"])
    );
}

#[tokio::test]
async fn mcp_without_token_returns_401_with_challenge() {
    let env = Env::new().await;
    let res = mcp_initialize(&env.router, None).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let expected = format!(
        "Bearer resource_metadata=\"{PUBLIC_URL}/.well-known/oauth-protected-resource/mcp\""
    );
    assert_eq!(
        res.header(header::WWW_AUTHENTICATE),
        Some(expected.as_str())
    );
    assert_eq!(env.seerr.me_request_count(), 0, "Seerr was not contacted");
}

// ---------------------------------------------------------------------------
// 3. Registration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registration_allows_known_apps_and_refuses_everything_else() {
    let env = Env::new().await;
    let router = &env.router;

    let res = register(router, &[CLAUDE_REDIRECT]).await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(res.json()["client_id"], json!(CLIENT_ID));

    let res = register(router, &["http://localhost:3118/callback"]).await;
    assert_eq!(res.status, StatusCode::CREATED);

    let res = register(router, &["http://127.0.0.1:8/callback"]).await;
    assert_eq!(res.status, StatusCode::CREATED);

    // Empty list.
    let res = register(router, &[]).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_redirect_uri"));

    // Lookalike.
    let res = register(
        router,
        &["https://claude.ai.evil.com/api/mcp/auth_callback"],
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_redirect_uri"));

    // Mixed: only the good ones come back.
    let res = register(router, &[CLAUDE_REDIRECT, "https://evil.com/callback"]).await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(res.json()["redirect_uris"], json!([CLAUDE_REDIRECT]));

    // What VS Code sends.
    let vs_code = [
        "https://insiders.vscode.dev/redirect",
        "https://vscode.dev/redirect",
        "http://127.0.0.1/",
        "http://127.0.0.1:33418/",
    ];
    let res = register(router, &vs_code).await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(res.json()["redirect_uris"], json!(vs_code));

    // What the Gemini app is reported to send. Google's test hosts are dropped.
    let gemini = ["r", "a"].map(|path| {
        ["-sandbox", "-test", ""].map(|host| {
            format!(
                "https://oauth-redirect{host}.googleusercontent.com/{path}/user_bound_custom-mcp-0a1b2c-mcp_example_com"
            )
        })
    });
    let sent: Vec<&str> = gemini.iter().flatten().map(String::as_str).collect();
    let res = register(router, &sent).await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(
        res.json()["redirect_uris"],
        json!([gemini[0][2], gemini[1][2]])
    );
}

#[tokio::test]
async fn consent_page_names_the_app_that_is_asking() {
    let env = Env::new().await;
    let listed = "https://chat.example.com/oauth/callback";
    let own_scheme = "cursor://anysphere.cursor-mcp/oauth/callback";
    let router = build_router(&env.seerr.url, &env.plex.url, |config| {
        config.allowed_redirect_uris = vec![listed.to_owned(), own_scheme.to_owned()];
    });
    let (_, challenge) = pkce();
    for (uri, name, warns, source) in [
        (CLAUDE_REDIRECT, "Claude", false, "https://claude.ai"),
        (
            "https://chatgpt.com/connector_platform_oauth_redirect",
            "ChatGPT",
            false,
            "https://chatgpt.com",
        ),
        (
            "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-0a1b2c",
            "Gemini",
            false,
            "https://oauth-redirect.googleusercontent.com",
        ),
        (
            "http://127.0.0.1:33418/",
            "An app on this computer",
            true,
            "http://127.0.0.1:33418",
        ),
        (
            listed,
            "An app this server's owner allows",
            true,
            "https://chat.example.com",
        ),
        (
            own_scheme,
            "An app this server's owner allows",
            true,
            "cursor:",
        ),
    ] {
        let page = start_authorize(&router, uri, &challenge, Some(DEFAULT_STATE), None).await;
        assert_eq!(page.status, StatusCode::OK, "{uri}");
        let html = &page.body;
        assert!(html.contains(&format!("<strong>{name}</strong>")), "{html}");
        assert_eq!(html.contains("class=\"warning\""), warns, "{uri}");
        let policy = page.header(header::CONTENT_SECURITY_POLICY).unwrap();
        assert!(
            policy.contains(&format!("form-action 'self' {source} ")),
            "{policy}"
        );
    }

    // Without the setting, neither address works.
    for uri in [listed, own_scheme] {
        let page = start_authorize(&env.router, uri, &challenge, Some(DEFAULT_STATE), None).await;
        assert_eq!(page.status, StatusCode::BAD_REQUEST, "{uri}");
        assert!(page.header(header::LOCATION).is_none(), "{uri}");
    }
}

// ---------------------------------------------------------------------------
// 4. Authorize parameter errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn authorize_bad_client_or_redirect_shows_error_page_without_location() {
    let env = Env::new().await;
    let router = &env.router;
    let (_, challenge) = pkce();

    let wrong_client = authorize_with(
        router,
        &[
            ("client_id", "not-seerrvant-mcp"),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .await;
    assert_eq!(wrong_client.status, StatusCode::BAD_REQUEST);
    assert!(
        wrong_client.header(header::LOCATION).is_none(),
        "a bad client must never redirect"
    );

    let bad_redirect = authorize_with(
        router,
        &[
            ("client_id", CLIENT_ID),
            ("redirect_uri", "https://claude.ai.evil.com/callback"),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .await;
    assert_eq!(bad_redirect.status, StatusCode::BAD_REQUEST);
    assert!(
        bad_redirect.header(header::LOCATION).is_none(),
        "a bad redirect must never redirect"
    );
}

#[tokio::test]
async fn authorize_bad_params_redirect_back_with_error_state_and_iss() {
    let env = Env::new().await;
    let router = &env.router;
    let (_, challenge) = pkce();

    // Missing PKCE.
    let missing = authorize_with(
        router,
        &[
            ("client_id", CLIENT_ID),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("response_type", "code"),
            ("state", DEFAULT_STATE),
        ],
    )
    .await;
    assert_redirect_error(&missing, "invalid_request");

    // `plain` challenge method.
    let plain = authorize_with(
        router,
        &[
            ("client_id", CLIENT_ID),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "plain"),
            ("state", DEFAULT_STATE),
        ],
    )
    .await;
    assert_redirect_error(&plain, "invalid_request");

    // Wrong response type.
    let wrong_type = authorize_with(
        router,
        &[
            ("client_id", CLIENT_ID),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("response_type", "token"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", DEFAULT_STATE),
        ],
    )
    .await;
    assert_redirect_error(&wrong_type, "unsupported_response_type");

    // Wrong resource.
    let wrong_resource = authorize_with(
        router,
        &[
            ("client_id", CLIENT_ID),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("resource", "https://evil.com/mcp"),
            ("state", DEFAULT_STATE),
        ],
    )
    .await;
    assert_redirect_error(&wrong_resource, "invalid_target");
}

fn assert_redirect_error(res: &Captured, expected_error: &str) {
    assert_eq!(res.status, StatusCode::SEE_OTHER, "body: {}", res.body);
    assert_eq!(
        redirect_base(&res.location()),
        CLAUDE_REDIRECT,
        "an error goes back to exactly the client's address"
    );
    let params = res.redirect_params();
    let param = |name| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(param("error"), Some(expected_error));
    assert_eq!(param("state"), Some(DEFAULT_STATE));
    assert_eq!(param("iss"), Some(PUBLIC_URL));
}

// ---------------------------------------------------------------------------
// 5. Consent
// ---------------------------------------------------------------------------

#[tokio::test]
async fn consent_rejects_bad_cookie_or_token_and_never_contacts_plex() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(Some("plex-alice-token"));
    let (_, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let consent = parse_consent(&page);
    assert_eq!(env.plex.request_count(), 0, "no pin before Continue");

    let form = |form_token: &str| {
        form_body(&[
            ("id", consent.id.as_str()),
            ("form_token", form_token),
            ("action", "continue"),
        ])
    };

    // Missing cookie.
    let res = submit_consent_raw(router, &form(&consent.form_token), None).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(env.plex.request_count(), 0);

    // A different browser's cookie.
    let other = "a".repeat(43);
    let res = submit_consent_raw(
        router,
        &form(&consent.form_token),
        Some(&format!("{BROWSER_COOKIE}={other}")),
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(env.plex.request_count(), 0);

    // Wrong form token.
    let res = submit_consent_raw(
        router,
        &form("not-the-form-token"),
        Some(&format!("{BROWSER_COOKIE}={}", consent.cookie)),
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(env.plex.request_count(), 0);
}

#[tokio::test]
async fn consent_cancel_redirects_with_access_denied() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(Some("plex-alice-token"));
    let (_, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let consent = parse_consent(&page);

    let res = submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "cancel",
    )
    .await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(
        redirect_base(&res.location()),
        CLAUDE_REDIRECT,
        "cancel goes back to exactly the client's address"
    );
    let params = res.redirect_params();
    let param = |name| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(param("error"), Some("access_denied"));
    assert_eq!(param("state"), Some(DEFAULT_STATE));
    assert_eq!(param("iss"), Some(PUBLIC_URL));
    assert_eq!(env.plex.request_count(), 0, "cancel creates no pin");
}

#[tokio::test]
async fn consent_page_security_headers() {
    let env = Env::new().await;
    let router = &env.router;
    let (_, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);

    let csp = page
        .header(header::CONTENT_SECURITY_POLICY)
        .expect("CSP header");
    assert!(csp.contains("frame-ancestors 'none'"), "CSP: {csp}");
    assert!(
        csp.contains("https://claude.ai"),
        "CSP lists the redirect host: {csp}"
    );

    let cookie = page
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("__Host-seerrvant-mcp-browser="))
        .expect("browser cookie");
    assert!(cookie.starts_with("__Host-"), "{cookie}");
    assert!(cookie.contains("Secure"), "{cookie}");
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Lax"), "{cookie}");
}

/// Approve the pin the Plex URL names, complete the sign-in through the
/// callback and exchange the code.
async fn approve_pin_and_finish(env: &Env, consent: &Consent, plex_url: &str, verifier: &str) {
    env.plex.approve(plex_pin_id(plex_url), "plex-alice-token");
    let callback = follow_callback(&env.router, &consent.cookie, &consent.id).await;
    assert_eq!(
        callback.status,
        StatusCode::SEE_OTHER,
        "the sign-in completes"
    );
    let code = callback
        .redirect_params()
        .into_iter()
        .find(|(name, _)| name == "code")
        .expect("the callback returns a code")
        .1;
    let token = exchange_code(&env.router, &code, verifier, CLAUDE_REDIRECT).await;
    assert_eq!(token.status, StatusCode::OK);
}

#[tokio::test]
async fn continuing_twice_keeps_the_first_pin() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(None);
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

    let first = submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;
    let second = submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    assert_eq!(second.status, StatusCode::SEE_OTHER);

    // The second submit must reuse the first pin, not create another.
    assert_eq!(
        second.location(),
        first.location(),
        "continuing twice lands on the same Plex page"
    );
    assert_eq!(env.plex.pin_count(), 1, "the second submit created no pin");

    approve_pin_and_finish(&env, &consent, &second.location(), &verifier).await;
}

#[tokio::test]
async fn two_submits_at_once_keep_the_same_pin() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(None);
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

    // Both submits start before either finishes.
    let (first, second) = tokio::join!(
        submit_consent(
            router,
            &consent.cookie,
            &consent.id,
            &consent.form_token,
            "continue",
        ),
        submit_consent(
            router,
            &consent.cookie,
            &consent.id,
            &consent.form_token,
            "continue",
        ),
    );
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    assert_eq!(second.status, StatusCode::SEE_OTHER);
    assert_eq!(
        first.location(),
        second.location(),
        "both submits land on the same Plex page"
    );

    approve_pin_and_finish(&env, &consent, &first.location(), &verifier).await;
}

// ---------------------------------------------------------------------------
// 6. Callback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn callback_with_a_foreign_or_missing_cookie_cancels_the_signin() {
    // A link returned in another browser, and a link returned with no cookie
    // at all: both are refused, and both cancel the sign-in so that the
    // original browser can never finish it.
    let other = "b".repeat(43);
    let cases = [Some(format!("{BROWSER_COOKIE}={other}")), None];
    for cookie in cases {
        let env = Env::new().await;
        let router = &env.router;
        env.plex.set_default_token(Some("plex-alice-token"));
        let (_, challenge) = pkce();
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

        let res = follow_callback_cookie(router, cookie.as_deref(), &consent.id).await;
        assert_eq!(
            res.status,
            StatusCode::BAD_REQUEST,
            "the callback with cookie {cookie:?} is refused"
        );
        assert!(res.body.contains("cancelled"), "{}", res.body);

        // The original browser can no longer finish it.
        let res = follow_callback(router, &consent.cookie, &consent.id).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "sign-in was cancelled");

        assert_eq!(env.seerr.login_request_count(), 0, "Seerr login never ran");
    }
}

#[tokio::test]
async fn callback_before_approval_then_after() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(None); // unapproved
    let (_, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let consent = parse_consent(&page);
    submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;

    // Not approved yet: an informational page, not a redirect.
    let res = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(res.status, StatusCode::OK);
    assert!(res.body.contains("Not signed in yet"), "{}", res.body);
    assert_eq!(env.seerr.login_request_count(), 0);

    // Approve, then the same callback completes.
    env.plex.approve_latest("plex-alice-token");
    let res = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    let params = res.redirect_params();
    assert!(
        params.iter().any(|(k, v)| k == "code" && !v.is_empty()),
        "code issued after approval"
    );
}

#[tokio::test]
async fn replaying_the_callback_fails() {
    let env = Env::new().await;
    let router = &env.router;
    env.plex.set_default_token(Some("plex-alice-token"));
    let (_, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let consent = parse_consent(&page);
    submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;

    let first = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);

    let replay = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST, "replay is rejected");
}

// ---------------------------------------------------------------------------
// 7. Seerr login failures
// ---------------------------------------------------------------------------

#[tokio::test]
async fn seerr_login_failures_show_error_pages_and_issue_no_code() {
    let cases = [
        (403, SEERR_FORBIDDEN_BODY, StatusCode::FORBIDDEN),
        (500, "seerr exploded", StatusCode::BAD_GATEWAY),
    ];
    for (forced_status, forced_body, expected) in cases {
        let env = Env::new().await;
        env.seerr.force_login(forced_status, forced_body);
        let router = &env.router;
        env.plex.set_default_token(Some("plex-alice-token"));
        let (_, challenge) = pkce();
        let page = start_authorize(
            router,
            CLAUDE_REDIRECT,
            &challenge,
            Some(DEFAULT_STATE),
            None,
        )
        .await;
        let consent = parse_consent(&page);
        submit_consent(
            router,
            &consent.cookie,
            &consent.id,
            &consent.form_token,
            "continue",
        )
        .await;
        let res = follow_callback(router, &consent.cookie, &consent.id).await;
        assert_eq!(res.status, expected, "Seerr answered {forced_status}");
        assert!(
            res.header(header::LOCATION).is_none(),
            "a failure page must not redirect, so no code is issued"
        );
    }
}

// ---------------------------------------------------------------------------
// 8. Token endpoint errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn token_endpoint_rejects_bad_requests() {
    let env = Env::new().await;
    let router = &env.router;

    // Unknown code, with an otherwise valid request: only the unknown code
    // can make this fail, so a valid verifier is needed.
    let (verifier, _) = pkce();
    let res = token_request(
        router,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", "no-such-code"),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("code_verifier", verifier.as_str()),
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_grant"));

    // Wrong client_id (checked before the code, so any code works).
    let authorized = authorize_for_code(&env, router, "plex-alice-token").await;
    let res = exchange_code_with(
        router,
        &authorized.code,
        &authorized.verifier,
        CLAUDE_REDIRECT,
        "wrong-client",
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_client"));

    // Missing verifier.
    let authorized = authorize_for_code(&env, router, "plex-alice-token").await;
    let res = token_request(
        router,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", authorized.code.as_str()),
            ("redirect_uri", CLAUDE_REDIRECT),
            // no code_verifier
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_request"));

    // Wrong redirect_uri.
    let authorized = authorize_for_code(&env, router, "plex-alice-token").await;
    let res = exchange_code_with(
        router,
        &authorized.code,
        &authorized.verifier,
        "http://localhost:9/callback",
        CLIENT_ID,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_grant"));

    // Reused code.
    let authorized = authorize_for_code(&env, router, "plex-alice-token").await;
    let first = exchange_code(
        router,
        &authorized.code,
        &authorized.verifier,
        CLAUDE_REDIRECT,
    )
    .await;
    assert_eq!(first.status, StatusCode::OK);
    let second = exchange_code(
        router,
        &authorized.code,
        &authorized.verifier,
        CLAUDE_REDIRECT,
    )
    .await;
    assert_eq!(second.status, StatusCode::BAD_REQUEST);
    assert_eq!(second.json()["error"], json!("invalid_grant"));
}

#[tokio::test]
async fn expired_code_is_rejected() {
    let env = Env::new().await;
    let router = build_router(&env.seerr.url, &env.plex.url, |config| {
        config.code_ttl = std::time::Duration::ZERO;
    });
    env.plex.set_default_token(Some("plex-alice-token"));
    let (verifier, challenge) = pkce();
    let page = start_authorize(
        &router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let consent = parse_consent(&page);
    submit_consent(
        &router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;
    let callback = follow_callback(&router, &consent.cookie, &consent.id).await;
    assert_eq!(callback.status, StatusCode::SEE_OTHER);
    let code = callback
        .redirect_params()
        .into_iter()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1;

    // The real verifier and the correct redirect address, so the only thing
    // that can reject the exchange is the expired code.
    let res = exchange_code(&router, &code, &verifier, CLAUDE_REDIRECT).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_grant"));
}

#[tokio::test]
async fn a_wrong_verifier_burns_the_code() {
    let env = Env::new().await;
    let router = &env.router;
    let authorized = authorize_for_code(&env, router, "plex-alice-token").await;

    // A wrong verifier is rejected...
    let wrong = exchange_code_with(
        router,
        &authorized.code,
        "a-verifier-that-does-not-match-the-challenge",
        CLAUDE_REDIRECT,
        CLIENT_ID,
    )
    .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    assert_eq!(wrong.json()["error"], json!("invalid_grant"));

    // ...and the code is gone, so the correct verifier no longer works.
    let retry = exchange_code(
        router,
        &authorized.code,
        &authorized.verifier,
        CLAUDE_REDIRECT,
    )
    .await;
    assert_eq!(retry.status, StatusCode::BAD_REQUEST);
    assert_eq!(retry.json()["error"], json!("invalid_grant"));
}

// ---------------------------------------------------------------------------
// 9. Refresh
// ---------------------------------------------------------------------------

#[tokio::test]
async fn refresh_returns_the_same_token_while_the_session_lives() {
    let env = Env::new().await;
    let router = &env.router;
    let access_token = sign_in(&env, router, "plex-alice-token").await;

    let res = token_request(
        router,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", access_token.as_str()),
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.header(header::CACHE_CONTROL), Some("no-store"));
    let body = res.json();
    assert_eq!(body["access_token"], json!(access_token));
    assert_eq!(body["refresh_token"], json!(access_token));
}

#[tokio::test]
async fn refresh_with_an_ended_session_is_invalid_grant() {
    let env = Env::new().await;
    let router = &env.router;
    let access_token = sign_in(&env, router, "plex-alice-token").await;
    env.seerr.end_session("plex-alice-token");

    let res = token_request(
        router,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", access_token.as_str()),
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["error"], json!("invalid_grant"));
}

#[tokio::test]
async fn refresh_during_a_seerr_outage_is_not_invalid_grant() {
    let env = Env::new().await;
    let router = &env.router;
    let access_token = sign_in(&env, router, "plex-alice-token").await;
    env.seerr.force_me(500, "seerr down");

    let res = token_request(
        router,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", access_token.as_str()),
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(res.json()["error"], json!("temporarily_unavailable"));
}

// ---------------------------------------------------------------------------
// 10. /mcp session check
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_rejects_malformed_tokens_without_calling_seerr() {
    let env = Env::new().await;
    let router = &env.router;

    let mut malformed: Vec<String> = vec![
        "not-base64!!".into(),
        URL_SAFE_NO_PAD.encode("abc"),
        URL_SAFE_NO_PAD.encode("s%3A"),
        URL_SAFE_NO_PAD.encode("s%3Aabc"),
        // Cookie injection in the decoded value.
        URL_SAFE_NO_PAD.encode("s%3Aabc.sig; other=1"),
        URL_SAFE_NO_PAD.encode("s%3Aabc.sig,x"),
        // Header injection in the decoded value.
        URL_SAFE_NO_PAD.encode("s%3Aabc.sig\r\nX-API-Key: 1"),
    ];
    malformed.push(URL_SAFE_NO_PAD.encode(format!("s%3Aabc.{}", "a".repeat(600))));

    for token in &malformed {
        let res = mcp_initialize_raw_auth(router, &format!("Bearer {token}")).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "token {token:?}");
    }
    assert_eq!(env.seerr.me_request_count(), 0, "Seerr was never called");
}

#[tokio::test]
async fn mcp_with_an_ended_session_is_unauthorized() {
    let env = Env::new().await;
    let router = &env.router;
    let access_token = sign_in(&env, router, "plex-alice-token").await;
    env.seerr.end_session("plex-alice-token");

    let res = mcp_initialize(router, Some(&access_token)).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mcp_seerr_problems_are_bad_gateway_not_unauthorized() {
    // A Seerr 500, and a 403 whose body is not Seerr's (a proxy page), must
    // both be bad gateway: an outage must not sign people out.
    let cases = [
        (500, "seerr down", "500 must not sign people out"),
        (
            403,
            "<html><head><title>Cloudflare</title></head></html>",
            "a non-Seerr 403 must not sign people out",
        ),
    ];
    for (status, body, message) in cases {
        let env = Env::new().await;
        let router = &env.router;
        let access_token = sign_in(&env, router, "plex-alice-token").await;
        env.seerr.force_me(status, body);
        let res = mcp_initialize(router, Some(&access_token)).await;
        assert_eq!(res.status, StatusCode::BAD_GATEWAY, "{message}");
    }

    // Connection refused.
    let env = Env::new().await;
    let access_token = sign_in(&env, &env.router, "plex-alice-token").await;
    let router = build_router(&closed_seerr_url(), &env.plex.url, |_| {});
    let res = mcp_initialize(&router, Some(&access_token)).await;
    assert_eq!(
        res.status,
        StatusCode::BAD_GATEWAY,
        "refused connection must not sign people out"
    );
}

// ---------------------------------------------------------------------------
// 11. Two users at once
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_users_signing_in_at_once_keep_their_own_sessions() {
    let env = Env::new().await;
    let router = &env.router;

    // Both sign-ins start before either finishes, and their callbacks come
    // back in the opposite order, so neither user can pick up the other's
    // session. Pins stay unapproved until each user approves their own.
    env.plex.set_default_token(None);
    let (alice_verifier, alice_challenge) = pkce();
    let (bob_verifier, bob_challenge) = pkce();
    let alice_page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &alice_challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let bob_page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &bob_challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    let alice = parse_consent(&alice_page);
    let bob = parse_consent(&bob_page);

    let alice_consent = submit_consent(
        router,
        &alice.cookie,
        &alice.id,
        &alice.form_token,
        "continue",
    )
    .await;
    assert_eq!(alice_consent.status, StatusCode::SEE_OTHER);
    let alice_pin = env.plex.last_pin_id().expect("Alice's pin");
    let bob_consent =
        submit_consent(router, &bob.cookie, &bob.id, &bob.form_token, "continue").await;
    assert_eq!(bob_consent.status, StatusCode::SEE_OTHER);
    let bob_pin = env.plex.last_pin_id().expect("Bob's pin");
    assert_ne!(alice_pin, bob_pin, "each sign-in created its own pin");

    env.plex.approve(alice_pin, "plex-alice-token");
    env.plex.approve(bob_pin, "plex-bob-token");

    // Bob's browser returns first.
    let bob_callback = follow_callback(router, &bob.cookie, &bob.id).await;
    assert_eq!(bob_callback.status, StatusCode::SEE_OTHER);
    let alice_callback = follow_callback(router, &alice.cookie, &alice.id).await;
    assert_eq!(alice_callback.status, StatusCode::SEE_OTHER);
    let code_of = |res: &Captured| {
        res.redirect_params()
            .into_iter()
            .find(|(name, _)| name == "code")
            .expect("the callback returns a code")
            .1
    };
    let bob_code = code_of(&bob_callback);
    let alice_code = code_of(&alice_callback);

    let alice_token = exchange_code(router, &alice_code, &alice_verifier, CLAUDE_REDIRECT).await;
    assert_eq!(alice_token.status, StatusCode::OK);
    let bob_token = exchange_code(router, &bob_code, &bob_verifier, CLAUDE_REDIRECT).await;
    assert_eq!(bob_token.status, StatusCode::OK);
    let alice = alice_token.json()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob = bob_token.json()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(alice, bob, "each user gets a distinct session");

    // Each token carries exactly that user's own Seerr session.
    let alice_session = env
        .seerr
        .session_for("plex-alice-token")
        .expect("Alice's session");
    let bob_session = env
        .seerr
        .session_for("plex-bob-token")
        .expect("Bob's session");
    assert_ne!(alice_session, bob_session);
    assert_eq!(
        token_to_cookie(&alice),
        format!("s%3A{alice_session}.sig"),
        "Alice's token carries Alice's session"
    );
    assert_eq!(
        token_to_cookie(&bob),
        format!("s%3A{bob_session}.sig"),
        "Bob's token carries Bob's session"
    );

    // And each later /mcp call sends only that user's own cookie.
    env.seerr.clear_requests();
    mcp_initialize(router, Some(&alice)).await;
    mcp_initialize(router, Some(&bob)).await;

    let me_requests = env.seerr.me_requests();
    assert_eq!(me_requests.len(), 2);
    let alice_cookie = token_to_cookie(&alice);
    let bob_cookie = token_to_cookie(&bob);
    assert_ne!(alice_cookie, bob_cookie);

    let mut seen = Vec::new();
    for request in &me_requests {
        seen.push(request.connect_sid().unwrap().to_owned());
    }
    assert_eq!(
        seen.iter().filter(|c| *c == &alice_cookie).count(),
        1,
        "Alice's cookie sent exactly once: {seen:?}"
    );
    assert_eq!(
        seen.iter().filter(|c| *c == &bob_cookie).count(),
        1,
        "Bob's cookie sent exactly once: {seen:?}"
    );
}
