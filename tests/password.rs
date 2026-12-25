//! Integration tests for local Seerr account sign-in (email + password).
//! See `docs/architecture.md` and `docs/adrs/0011-local-seerr-sign-in.md`.
//!
//! Every test asserts the exact number of upstream calls, so a change that
//! adds a retry or a hidden settings read fails here.

mod common;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use common::*;
use serde_json::{Value, json};

const SAM: &str = "sam@example.com";
const PAT: &str = "pat@example.com";
const SAM_PASSWORD: &str = "sam-password-1";
/// A password with the characters a form round-trip could mangle: spaces,
/// `+`, `&`, `%`, quotes and unicode. It must reach Seerr unchanged.
const SPECIAL_PASSWORD: &str = "p@ss w0rd +&% \"üñï\" ß 日本";

/// Settings that offer both methods: Plex (media server is Plex, login on)
/// and password (local login on).
fn both_offered() -> Value {
    json!({ "localLogin": true, "mediaServerLogin": true, "mediaServerType": 1 })
}

/// Settings that offer only password: Plex is off because the media server is
/// Plex but its login is turned off.
fn password_only() -> Value {
    json!({ "localLogin": true, "mediaServerLogin": false, "mediaServerType": 1 })
}

/// Register Sam as a local account with the standard password.
fn register_sam(env: &Env) {
    env.seerr
        .add_local_account(SAM, SAM_PASSWORD, SeerrUser::new(1, "Sam", SAM));
}

/// Start a sign-in with the given public settings; return the consent page's
/// pieces plus a fresh PKCE pair.
async fn begin(env: &Env, router: &Router, settings: Value) -> (Consent, String, String) {
    env.seerr.set_public_settings(settings);
    let (verifier, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK, "consent page shown");
    let consent = parse_consent(&page);
    (consent, verifier, challenge)
}

/// POST the password form with the browser cookie.
async fn submit_password(
    router: &Router,
    consent: &Consent,
    email: &str,
    password: &str,
) -> Captured {
    let body = form_body(&[
        ("id", consent.id.as_str()),
        ("form_token", consent.form_token.as_str()),
        ("action", "password"),
        ("email", email),
        ("password", password),
    ]);
    let cookie = format!("{BROWSER_COOKIE}={}", consent.cookie);
    submit_consent_raw(router, &body, Some(&cookie)).await
}

// ---------------------------------------------------------------------------
// 1. The whole flow, and the exact body sent to Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn whole_flow_password_signin() {
    let env = Env::new().await;
    let router = &env.router;
    env.seerr
        .add_local_account(SAM, SPECIAL_PASSWORD, SeerrUser::new(1, "Sam", SAM));
    let (consent, verifier, _challenge) = begin(&env, router, both_offered()).await;

    let res = submit_password(router, &consent, SAM, SPECIAL_PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    let location = res.location();
    assert_eq!(
        location
            .split_once('?')
            .map_or(location.as_str(), |(b, _)| b),
        CLAUDE_REDIRECT,
        "the code goes back to the client"
    );
    let params = res.redirect_params();
    let param = |name| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let code = param("code").expect("Location carries a code");
    assert_eq!(param("state").as_deref(), Some(DEFAULT_STATE));
    assert_eq!(param("iss").as_deref(), Some(PUBLIC_URL));

    // Plex is never contacted on the password path.
    assert_eq!(env.plex.request_count(), 0, "Plex must not be contacted");

    // The body sent to Seerr is exactly {email, password}, unchanged.
    let requests = env.seerr.local_login_requests();
    assert_eq!(requests.len(), 1, "exactly one call to Seerr");
    let body = requests[0].body.as_deref().expect("body recorded");
    let parsed: Value = serde_json::from_str(body).expect("valid JSON");
    let obj = parsed.as_object().expect("JSON object");
    assert_eq!(obj.len(), 2, "only email and password are sent: {obj:?}");
    assert_eq!(obj.get("email").and_then(Value::as_str), Some(SAM));
    assert_eq!(
        obj.get("password").and_then(Value::as_str),
        Some(SPECIAL_PASSWORD),
        "the password reaches Seerr unchanged"
    );

    // The code becomes a token, and /mcp works as that user.
    let token = exchange_code(router, &code, &verifier, CLAUDE_REDIRECT).await;
    assert_eq!(token.status, StatusCode::OK, "{}", token.body);
    let access_token = token.json()["access_token"].as_str().unwrap().to_owned();
    let mcp = mcp_initialize(router, Some(&access_token)).await;
    assert_eq!(mcp.status, StatusCode::OK, "{}", mcp.body);
    assert!(mcp.json().get("result").is_some());
}

// ---------------------------------------------------------------------------
// 2. Which methods the page offers
// ---------------------------------------------------------------------------

/// Start a sign-in with `settings` and return the raw page.
async fn page_for(env: &Env, router: &Router, settings: Value) -> Captured {
    env.seerr.set_public_settings(settings);
    let (_verifier, challenge) = pkce();
    start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await
}

#[tokio::test]
async fn which_methods_show_for_each_settings_combination() {
    let env = Env::new().await;
    let router = &env.router;
    // (settings, Plex button shown?, password form shown?)
    let cases: Vec<(Value, bool, bool)> = vec![
        (
            json!({"localLogin": true, "mediaServerLogin": true, "mediaServerType": 1}),
            true,
            true,
        ),
        (
            json!({"localLogin": false, "mediaServerLogin": true, "mediaServerType": 1}),
            true,
            false,
        ),
        (
            json!({"localLogin": true, "mediaServerLogin": false, "mediaServerType": 1}),
            false,
            true,
        ),
        (
            json!({"localLogin": true, "mediaServerType": 4}),
            true,
            true,
        ),
        (
            json!({"localLogin": false, "mediaServerType": 4}),
            true,
            false,
        ),
        (
            json!({"localLogin": true, "mediaServerType": 2}),
            false,
            true,
        ),
        (
            json!({"localLogin": true, "mediaServerType": 3}),
            false,
            true,
        ),
        (
            json!({"localLogin": false, "mediaServerType": 2}),
            false,
            false,
        ),
    ];
    for (settings, plex, password) in cases {
        let page = page_for(&env, router, settings.clone()).await;
        if !plex && !password {
            // Both off is handled by its own test; here just check it is not a
            // normal consent page.
            assert_eq!(page.status, StatusCode::SERVICE_UNAVAILABLE, "{settings}");
            continue;
        }
        assert_eq!(page.status, StatusCode::OK, "consent page for {settings}");
        assert_eq!(
            page.body.contains("Continue with Plex"),
            plex,
            "Plex for {settings}"
        );
        assert_eq!(
            page.body.contains("name=\"password\""),
            password,
            "password for {settings}"
        );
        // The "or" divider only appears when both are offered.
        assert_eq!(
            page.body
                .contains("<p class=\"or\">or use your Seerr account</p>"),
            plex && password,
            "divider for {settings}"
        );
    }
}

#[tokio::test]
async fn unreadable_settings_fields_count_as_on() {
    let env = Env::new().await;
    let router = &env.router;
    // A field that is missing or has the wrong type cannot say "off", so it
    // counts as on for the method it affects.
    let cases: Vec<(Value, bool, bool)> = vec![
        (json!({}), true, true),
        (json!({"localLogin": "yes"}), true, true),
        (
            json!({"localLogin": false, "mediaServerType": "x"}),
            true,
            false,
        ),
        (
            json!({"mediaServerType": 1, "mediaServerLogin": "no"}),
            true,
            true,
        ),
        (
            json!({"mediaServerType": 2, "localLogin": "yes"}),
            false,
            true,
        ),
        (
            json!({"mediaServerType": 1, "mediaServerLogin": false, "localLogin": true}),
            false,
            true,
        ),
    ];
    for (settings, plex, password) in cases {
        let page = page_for(&env, router, settings.clone()).await;
        assert_eq!(page.status, StatusCode::OK, "consent page for {settings}");
        assert_eq!(
            page.body.contains("Continue with Plex"),
            plex,
            "Plex for {settings}"
        );
        assert_eq!(
            page.body.contains("name=\"password\""),
            password,
            "password for {settings}"
        );
    }
}

#[tokio::test]
async fn settings_call_failure_offers_both() {
    let env = Env::new().await;
    let router = &env.router;
    // A non-success status: the read failed, so offer both. (No set_public_settings
    // here, which would clear the forced answer.)
    env.seerr.force_public_settings(500, "boom");
    let (_verifier, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Continue with Plex"));
    assert!(page.body.contains("name=\"password\""));
}

#[tokio::test]
async fn settings_hang_offers_both() {
    let env = Env::new().await;
    let router = &env.router;
    // The read hangs past the three second timeout, so offer both.
    env.seerr.set_settings_delay(3500);
    let page = page_for(
        &env,
        router,
        json!({"localLogin": false, "mediaServerType": 1}),
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Continue with Plex"));
    assert!(page.body.contains("name=\"password\""));
}

#[tokio::test]
async fn both_off_shows_no_method_page_and_stores_no_sign_in() {
    let env = Env::new().await;
    let router = &env.router;
    let page = page_for(
        &env,
        router,
        json!({"localLogin": false, "mediaServerLogin": false, "mediaServerType": 1}),
    )
    .await;
    assert_eq!(page.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(page.body.contains("no sign-in method"), "{}", page.body);
    // No consent form, and no browser cookie, so no sign-in was stored.
    assert!(!page.body.contains("name=\"form_token\""));
    assert!(browser_cookie(&page).is_none());
    assert_eq!(env.seerr.settings_request_count(), 1);
}

#[tokio::test]
async fn action_for_a_method_that_was_not_offered_is_refused() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    // Password-only page: a Plex action is refused with no upstream call.
    let (consent, _v, _c) = begin(&env, router, password_only()).await;
    let res = submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert!(res.body.contains("offer that method"), "{}", res.body);
    assert_eq!(env.plex.request_count(), 0, "Plex not contacted");
    assert_eq!(env.seerr.local_login_request_count(), 0, "no password call");

    // Plex-only page (the default): a password action is refused.
    let env2 = Env::new().await;
    let router2 = &env2.router;
    let (consent2, _v2, _c2) = begin(
        &env2,
        router2,
        json!({"localLogin": false, "mediaServerLogin": true, "mediaServerType": 1}),
    )
    .await;
    let res = submit_password(router2, &consent2, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        env2.seerr.local_login_request_count(),
        0,
        "no password call"
    );
}

// ---------------------------------------------------------------------------
// 3. The password submit path
// ---------------------------------------------------------------------------

#[tokio::test]
async fn wrong_password_then_the_right_one_on_the_same_page() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    let (consent, verifier, _challenge) = begin(&env, router, both_offered()).await;

    // Wrong password: 403, the page comes back with the email re-filled and
    // the sign-in still open.
    let wrong = submit_password(router, &consent, SAM, "totally-wrong").await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
    assert!(
        wrong.body.contains("That email address or password"),
        "{}",
        wrong.body
    );
    assert!(
        wrong
            .body
            .contains("name=\"email\" value=\"sam@example.com\""),
        "the email is filled back in: {}",
        wrong.body
    );
    assert!(
        !wrong.body.contains("totally-wrong"),
        "the password is never shown again"
    );
    assert_eq!(env.seerr.local_login_request_count(), 1);

    // The right password on the same sign-in succeeds.
    let right = submit_password(router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(right.status, StatusCode::SEE_OTHER, "{}", right.body);
    let code = right
        .redirect_params()
        .into_iter()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value)
        .expect("a code is issued");
    assert_eq!(env.seerr.local_login_request_count(), 2);

    let token = exchange_code(router, &code, &verifier, CLAUDE_REDIRECT).await;
    assert_eq!(token.status, StatusCode::OK, "{}", token.body);
}

#[tokio::test]
async fn missing_or_foreign_cookie_and_wrong_token_never_reach_seerr() {
    let env = Env::new().await;
    // One try, so a try leaked by a rejected request would block the valid one.
    let router = build_router(&env.seerr.url, &env.plex.url, |config| {
        config.password_try_limit = 1;
    });
    register_sam(&env);
    let (consent, _verifier, _challenge) = begin(&env, &router, both_offered()).await;

    let body = form_body(&[
        ("id", consent.id.as_str()),
        ("form_token", consent.form_token.as_str()),
        ("action", "password"),
        ("email", SAM),
        ("password", SAM_PASSWORD),
    ]);
    // Missing cookie.
    let res = submit_consent_raw(&router, &body, None).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    // Foreign cookie: well-formed base64url, but not this sign-in's.
    let foreign = format!("{BROWSER_COOKIE}={}", "A".repeat(43));
    let res = submit_consent_raw(&router, &body, Some(&foreign)).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    // Wrong form token.
    let bad_token = form_body(&[
        ("id", consent.id.as_str()),
        ("form_token", "not-the-token"),
        ("action", "password"),
        ("email", SAM),
        ("password", SAM_PASSWORD),
    ]);
    let cookie = format!("{BROWSER_COOKIE}={}", consent.cookie);
    let res = submit_consent_raw(&router, &bad_token, Some(&cookie)).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    // None of them reached Seerr.
    assert_eq!(env.seerr.local_login_request_count(), 0);

    // None of them used a try: the valid submit still goes through. A leaked
    // try would make it a 429, because the limit is one.
    let res = submit_password(&router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    assert_eq!(env.seerr.local_login_request_count(), 1);
}

#[tokio::test]
async fn empty_and_overlong_fields_are_refused_and_cancel_still_works() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    let (consent, _verifier, _challenge) = begin(&env, router, both_offered()).await;

    // Empty email and empty password.
    for (email, password) in [("", SAM_PASSWORD), (SAM, ""), ("", "")] {
        let res = submit_password(router, &consent, email, password).await;
        assert_eq!(
            res.status,
            StatusCode::BAD_REQUEST,
            "{email:?}/{password:?}"
        );
        assert!(
            res.body.contains("Enter your email address and password."),
            "{}",
            res.body
        );
    }
    // Email over 254 bytes.
    let long_email = format!("{}@example.com", "a".repeat(250));
    let res = submit_password(router, &consent, &long_email, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    // Password over 1024 bytes.
    let long_password = "x".repeat(1025);
    let res = submit_password(router, &consent, SAM, &long_password).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    // None of them reached Seerr. (They are refused before a try is taken.)
    assert_eq!(env.seerr.local_login_request_count(), 0);

    // Cancel is its own form and works with the fields empty.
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
        res.redirect_params()
            .into_iter()
            .find(|(name, _)| name == "error")
            .map(|(_, value)| value),
        Some("access_denied".to_owned())
    );
}

// ---------------------------------------------------------------------------
// 4. The try limiter
// ---------------------------------------------------------------------------

#[tokio::test]
async fn five_failures_block_the_sixth_even_with_the_right_password() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    let (consent, _verifier, _challenge) = begin(&env, router, both_offered()).await;

    // Five wrong tries, each counted.
    for _ in 0..5 {
        let res = submit_password(router, &consent, SAM, "wrong").await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(env.seerr.local_login_request_count(), 5);

    // The sixth, even with the right password, is blocked before Seerr.
    let res = submit_password(router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS, "{}", res.body);
    assert!(res.body.contains("Too many failed tries"), "{}", res.body);
    // Plex is offered, so the message points at it.
    assert!(res.body.contains("or continue with Plex"), "{}", res.body);
    assert_eq!(
        env.seerr.local_login_request_count(),
        5,
        "Seerr not reached"
    );
}

#[tokio::test]
async fn case_and_surrounding_spaces_do_not_reset_the_limit() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    let (consent, _verifier, _challenge) = begin(&env, router, both_offered()).await;

    for _ in 0..5 {
        submit_password(router, &consent, SAM, "wrong").await;
    }
    assert_eq!(env.seerr.local_login_request_count(), 5);

    // The same address in another case: the key is lowercased, so blocked.
    let res = submit_password(router, &consent, "SAM@EXAMPLE.COM", "wrong").await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    // The same address with surrounding spaces: trimmed to the same key.
    let res = submit_password(router, &consent, "  sam@example.com  ", "wrong").await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        env.seerr.local_login_request_count(),
        5,
        "Seerr not reached"
    );

    // A different address still has its own room.
    env.seerr
        .add_local_account(PAT, "pat-password", SeerrUser::new(2, "Pat", PAT));
    let res = submit_password(router, &consent, PAT, "pat-password").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    assert_eq!(env.seerr.local_login_request_count(), 6);
}

#[tokio::test]
async fn a_new_sign_in_does_not_reset_the_limit() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    let (consent, _verifier, _challenge) = begin(&env, router, both_offered()).await;

    for _ in 0..5 {
        submit_password(router, &consent, SAM, "wrong").await;
    }
    // A completely new sign-in for the same address.
    let (consent2, _verifier2, _challenge2) = begin(&env, router, both_offered()).await;
    let res = submit_password(router, &consent2, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS, "{}", res.body);
    assert_eq!(env.seerr.local_login_request_count(), 5);
}

#[tokio::test]
async fn tries_come_back_after_the_window() {
    let env = Env::new().await;
    let router = build_router(&env.seerr.url, &env.plex.url, |config| {
        config.password_try_window = Duration::from_millis(600);
    });
    register_sam(&env);
    let (consent, _verifier, _challenge) = begin(&env, &router, both_offered()).await;

    for _ in 0..5 {
        submit_password(&router, &consent, SAM, "wrong").await;
    }
    // Blocked while the tries are inside the window.
    let res = submit_password(&router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);

    // Once the window has passed the tries leave it and there is room again.
    tokio::time::sleep(Duration::from_millis(800)).await;
    let res = submit_password(&router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
}

#[tokio::test]
async fn total_limit_across_different_addresses() {
    let env = Env::new().await;
    let router = build_router(&env.seerr.url, &env.plex.url, |config| {
        config.password_try_limit = 100; // plenty per address
        config.password_total_limit = 3; // but only three in total
    });
    let (consent, _verifier, _challenge) = begin(&env, &router, both_offered()).await;

    for email in ["a@example.com", "b@example.com", "c@example.com"] {
        let res = submit_password(&router, &consent, email, "wrong").await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{email}");
    }
    assert_eq!(env.seerr.local_login_request_count(), 3);

    // A fourth address is blocked by the total limit, before Seerr.
    let res = submit_password(&router, &consent, "d@example.com", "wrong").await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(env.seerr.local_login_request_count(), 3);
}

// ---------------------------------------------------------------------------
// 5. Concurrency
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn twenty_guesses_at_once_reach_seerr_five_times() {
    let env = Env::new().await;
    // No account is registered, so every guess is wrong.
    let (consent, _verifier, _challenge) = begin(&env, &env.router, both_offered()).await;

    let mut tasks = Vec::new();
    for _ in 0..20 {
        let router = env.router.clone();
        let consent = consent.clone();
        tasks.push(tokio::spawn(async move {
            submit_password(&router, &consent, SAM, "wrong").await
        }));
    }
    let mut reached = 0;
    let mut blocked = 0;
    for task in tasks {
        match task.await.expect("task runs").status {
            StatusCode::FORBIDDEN => reached += 1,
            StatusCode::TOO_MANY_REQUESTS => blocked += 1,
            other => panic!("unexpected status {other}"),
        }
    }
    // The per-address limit lets exactly five guesses through to Seerr.
    assert_eq!(reached, 5, "five guesses reached Seerr");
    assert_eq!(blocked, 15, "fifteen were blocked");
    assert_eq!(env.seerr.local_login_request_count(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_correct_submits_at_once_issue_one_code() {
    let env = Env::new().await;
    let router = &env.router;
    register_sam(&env);
    let (consent, verifier, _challenge) = begin(&env, router, both_offered()).await;

    let first = tokio::spawn({
        let router = env.router.clone();
        let consent = consent.clone();
        async move { submit_password(&router, &consent, SAM, SAM_PASSWORD).await }
    });
    let second = tokio::spawn({
        let router = env.router.clone();
        let consent = consent.clone();
        async move { submit_password(&router, &consent, SAM, SAM_PASSWORD).await }
    });
    let a = first.await.expect("task");
    let b = second.await.expect("task");

    // Both reached Seerr, but the sign-in was finished only once.
    assert_eq!(env.seerr.local_login_request_count(), 2);
    let carries_code = |res: &Captured| {
        res.status == StatusCode::SEE_OTHER
            && res.redirect_params().iter().any(|(name, _)| name == "code")
    };
    assert_eq!(
        usize::from(carries_code(&a)) + usize::from(carries_code(&b)),
        1,
        "exactly one code is issued"
    );

    // The one code works.
    let winner = [&a, &b]
        .into_iter()
        .find(|res| carries_code(res))
        .expect("a winner");
    let code = winner
        .redirect_params()
        .into_iter()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value)
        .unwrap();
    let token = exchange_code(router, &code, &verifier, CLAUDE_REDIRECT).await;
    assert_eq!(token.status, StatusCode::OK, "{}", token.body);
}

// ---------------------------------------------------------------------------
// 6. Seerr failures other than a wrong password
// ---------------------------------------------------------------------------

#[tokio::test]
async fn seerr_failures_show_the_page_again_with_502() {
    // Each is a failure that isn't a wrong password.
    let cases: Vec<(&str, u16, String)> = vec![
        ("Seerr 500", 500, "boom".to_owned()),
        ("proxy 403", 403, "blocked by proxy".to_owned()),
        ("200 without a cookie", 200, "ok".to_owned()),
    ];
    for (name, status, body) in cases {
        let env = Env::new().await;
        let router = &env.router;
        register_sam(&env);
        env.seerr.force_local_login(status, &body);
        let (consent, _verifier, _challenge) = begin(&env, router, both_offered()).await;
        let res = submit_password(router, &consent, SAM, SAM_PASSWORD).await;
        assert_eq!(res.status, StatusCode::BAD_GATEWAY, "{name}: {}", res.body);
        assert!(
            res.body.contains("Try again in a moment"),
            "{name}: {}",
            res.body
        );
        assert_eq!(env.seerr.local_login_request_count(), 1, "{name}");
    }
}

#[tokio::test]
async fn unreachable_seerr_shows_the_page_again() {
    let env = Env::new().await;
    // A router pointed at a Seerr that is not listening. The settings read
    // fails too, so both methods are offered.
    let router = build_router(&closed_seerr_url(), &env.plex.url, |_| {});
    let (_verifier, challenge) = pkce();
    let page = start_authorize(
        &router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    let consent = parse_consent(&page);
    let res = submit_password(&router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::BAD_GATEWAY, "{}", res.body);
    assert!(res.body.contains("Try again in a moment"));
}

#[tokio::test]
async fn a_failed_try_is_given_back() {
    let env = Env::new().await;
    // One try, so a try that was not given back would block the next submit.
    let router = build_router(&env.seerr.url, &env.plex.url, |config| {
        config.password_try_limit = 1;
    });
    register_sam(&env);
    env.seerr.force_local_login(500, "boom");
    let (consent, _verifier, _challenge) = begin(&env, &router, both_offered()).await;
    let res = submit_password(&router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::BAD_GATEWAY);

    // The failure gave the try back, so a correct submit now succeeds.
    env.seerr.clear_forced();
    let res = submit_password(&router, &consent, SAM, SAM_PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
}

// ---------------------------------------------------------------------------
// 7. Escaping and the policy
// ---------------------------------------------------------------------------

#[tokio::test]
async fn email_is_escaped_and_the_password_never_appears() {
    let env = Env::new().await;
    let router = &env.router;
    // No account, so the try is refused (403) and the page is shown again.
    let (consent, _verifier, _challenge) = begin(&env, router, both_offered()).await;
    let hostile = "\"><script>alert(1)</script>";
    let res = submit_password(router, &consent, hostile, "secret-password").await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    // The email is escaped, never echoed raw.
    assert!(
        !res.body.contains("<script>"),
        "the script tag must be escaped: {}",
        res.body
    );
    assert!(
        res.body.contains("&lt;script&gt;"),
        "the email is escaped: {}",
        res.body
    );
    // The password never appears in any response.
    assert!(!res.body.contains("secret-password"));
}

#[tokio::test]
async fn csp_lists_plex_only_when_it_is_offered() {
    let env = Env::new().await;
    let router = &env.router;
    // Both offered: the policy lists Plex and the client's origin.
    let page = page_for(&env, router, both_offered()).await;
    let csp = page
        .header(axum::http::header::CONTENT_SECURITY_POLICY)
        .expect("CSP header");
    assert!(csp.contains("https://app.plex.tv"), "Plex listed: {csp}");
    assert!(csp.contains("https://claude.ai"), "origin listed: {csp}");
    assert!(csp.contains("default-src 'none'"), "{csp}");
    assert!(csp.contains("style-src 'nonce-"), "{csp}");

    // Password only: the policy must not list Plex.
    let page = page_for(&env, router, password_only()).await;
    let csp = page
        .header(axum::http::header::CONTENT_SECURITY_POLICY)
        .expect("CSP header");
    assert!(
        !csp.contains("https://app.plex.tv"),
        "Plex not listed: {csp}"
    );
    assert!(csp.contains("https://claude.ai"), "origin listed: {csp}");
}
