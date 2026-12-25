//! HTTP-level tests for the `get_services` tool. Every assertion goes
//! through `/mcp` against the fake Seerr, so each test pins down both the
//! tool's output and what the app actually sent to Seerr. See
//! `docs/tools.md` for the behaviour behind each case.

mod common;

use common::*;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

/// One Radarr server as Seerr's list endpoint shapes it.
fn radarr_server(id: u64, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "is4k": false,
        "isDefault": true,
        "activeDirectory": "/media/movies",
        "activeProfileId": 1,
        "activeTags": [2, 3],
    })
}

/// One Sonarr server as Seerr's list endpoint shapes it. Seerr's list always
/// sends an empty `activeTags` here, even when tags are set.
fn sonarr_server(id: u64, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "is4k": true,
        "isDefault": false,
        "activeDirectory": "/media/tv",
        "activeProfileId": 4,
        "activeTags": [],
        "activeAnimeDirectory": "/media/anime",
        "activeAnimeProfileId": 5,
        "activeLanguageProfileId": 6,
        "activeAnimeLanguageProfileId": 7,
    })
}

// ---------------------------------------------------------------------------
// 1. Both types: Radarr first, then Sonarr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn both_types_list_radarr_first() {
    let (env, token) = signed_in("services-both").await;
    env.seerr
        .set_service_radarr(json!([radarr_server(1, "Radarr")]));
    env.seerr
        .set_service_sonarr(json!([sonarr_server(2, "Sonarr")]));

    let captured = mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    let output = structured(&result_of(&captured));
    let servers = output["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 2);
    assert_eq!(
        servers[0],
        json!({
            "serviceType": "radarr",
            "serverId": 1,
            "name": "Radarr",
            "is4k": false,
            "isDefault": true,
            "activeDirectory": "/media/movies",
            "activeProfileId": 1,
            "activeTags": [2, 3],
        }),
        "the Radarr server, field for field"
    );
    assert_eq!(
        servers[1],
        json!({
            "serviceType": "sonarr",
            "serverId": 2,
            "name": "Sonarr",
            "is4k": true,
            "isDefault": false,
            "activeDirectory": "/media/tv",
            "activeProfileId": 4,
            "activeAnimeDirectory": "/media/anime",
            "activeAnimeProfileId": 5,
            "activeLanguageProfileId": 6,
            "activeAnimeLanguageProfileId": 7,
        }),
        "the Sonarr server, field for field"
    );
    assert!(output.get("errors").is_none(), "nothing failed");

    let calls = env.seerr.tool_calls();
    let mut paths: Vec<&str> = calls.iter().map(|call| call.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(paths, ["/api/v1/service/radarr", "/api/v1/service/sonarr"]);
    for call in &calls {
        assert_eq!(call.method, "GET");
        assert!(call.query.is_empty(), "no query: {call:?}");
    }
}

// ---------------------------------------------------------------------------
// 2. One type asked for: only its own endpoint is called
// ---------------------------------------------------------------------------

#[tokio::test]
async fn radarr_alone_calls_only_the_radarr_endpoint() {
    let (env, token) = signed_in("services-radarr-only").await;
    env.seerr
        .set_service_radarr(json!([radarr_server(1, "Radarr")]));
    // Sonarr is left unconfigured, so a stray call would answer 404.

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "radarr" }),
    )
    .await;

    let result = result_of(&captured);
    assert_ne!(result.get("isError"), Some(&json!(true)), "the call worked");
    let output = structured(&result);
    assert_eq!(output["servers"].as_array().expect("servers").len(), 1);
    assert!(output.get("errors").is_none());

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 1, "exactly one call");
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].path, "/api/v1/service/radarr");
}

#[tokio::test]
async fn sonarr_alone_calls_only_the_sonarr_endpoint() {
    let (env, token) = signed_in("services-sonarr-only").await;
    env.seerr
        .set_service_sonarr(json!([sonarr_server(2, "Sonarr")]));
    // Radarr is left unconfigured, so a stray call would answer 404.

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "sonarr" }),
    )
    .await;

    let result = result_of(&captured);
    assert_ne!(result.get("isError"), Some(&json!(true)), "the call worked");
    let output = structured(&result);
    assert_eq!(output["servers"].as_array().expect("servers").len(), 1);

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 1, "exactly one call");
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].path, "/api/v1/service/sonarr");
}

// ---------------------------------------------------------------------------
// 3. Server id 0 is a server, and the flags pass through
// ---------------------------------------------------------------------------

#[tokio::test]
async fn server_id_zero_is_a_server_and_flags_pass_through() {
    let (env, token) = signed_in("services-zero").await;
    env.seerr.set_service_radarr(json!([{
        "id": 0,
        "name": "Radarr 4K",
        "is4k": true,
        "isDefault": false,
        "activeDirectory": "/media/4k",
        "activeProfileId": 0,
        "activeTags": [],
    }]));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "radarr" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    let servers = output["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 1, "id 0 is a server, not a missing one");
    assert_eq!(servers[0]["serverId"], json!(0));
    assert_eq!(servers[0]["is4k"], json!(true));
    assert_eq!(servers[0]["isDefault"], json!(false));
    assert_eq!(servers[0]["activeProfileId"], json!(0));
}

// ---------------------------------------------------------------------------
// 4. The Sonarr tags trap: never output tags for Sonarr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sonarr_servers_have_no_tags_in_the_output() {
    let (env, token) = signed_in("services-sonarr-tags").await;

    // As Seerr really answers: an empty activeTags, whatever the tags are.
    env.seerr
        .set_service_sonarr(json!([sonarr_server(1, "Sonarr")]));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "sonarr" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let server = &output["servers"].as_array().expect("servers")[0];
    assert!(
        server.get("activeTags").is_none(),
        "Seerr's empty Sonarr activeTags must not be output: {server}"
    );

    // Even a non-empty activeTags must not leak: the tool never outputs
    // Sonarr tags here. get_service_details shows them.
    env.seerr.set_service_sonarr(json!([{
        "id": 1,
        "name": "Sonarr",
        "is4k": false,
        "isDefault": true,
        "activeDirectory": "/media/tv",
        "activeProfileId": 4,
        "activeTags": [9, 10],
    }]));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "sonarr" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let server = &output["servers"].as_array().expect("servers")[0];
    assert!(
        server.get("activeTags").is_none(),
        "Sonarr tags must not be output: {server}"
    );
}

#[tokio::test]
async fn missing_sonarr_settings_are_left_out() {
    let (env, token) = signed_in("services-sonarr-missing").await;
    env.seerr.set_service_sonarr(json!([{
        "id": 3,
        "name": "Sonarr",
        "is4k": false,
        "isDefault": true,
        "activeDirectory": "/media/tv",
        "activeProfileId": 2,
        "activeTags": [],
    }]));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "sonarr" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    let server = &output["servers"].as_array().expect("servers")[0];
    for field in [
        "activeAnimeDirectory",
        "activeAnimeProfileId",
        "activeLanguageProfileId",
        "activeAnimeLanguageProfileId",
    ] {
        assert!(server.get(field).is_none(), "{field} must be left out");
    }
}

// ---------------------------------------------------------------------------
// 5. Failures: one side failing keeps the other; both failing is an error
// ---------------------------------------------------------------------------

#[tokio::test]
async fn one_failing_side_still_reports_the_other() {
    let (env, token) = signed_in("services-one-fails").await;
    env.seerr
        .set_service_sonarr(json!([sonarr_server(2, "Sonarr")]));
    env.seerr
        .force_service_radarr(403, r#"{"message":"Radarr listing refused"}"#);

    let captured = mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    let result = result_of(&captured);
    assert_ne!(result.get("isError"), Some(&json!(true)), "partly worked");
    let output = structured(&result);
    let servers = output["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 1, "the Sonarr servers survived");
    assert_eq!(servers[0]["serviceType"], json!("sonarr"));
    let errors = output["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["serviceType"], json!("radarr"));
    assert_eq!(
        errors[0]["error"],
        json!("Seerr refused this: Radarr listing refused")
    );
    // Both endpoints were still asked.
    assert_eq!(env.seerr.tool_calls().len(), 2);
}

#[tokio::test]
async fn both_failing_is_an_error() {
    let (env, token) = signed_in("services-both-fail").await;
    env.seerr
        .force_service_radarr(403, r#"{"message":"Radarr listing refused"}"#);
    env.seerr
        .force_service_sonarr(403, r#"{"message":"Sonarr listing refused"}"#);

    let captured = mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    let text = content_text(&result);
    assert!(text.contains("Radarr listing refused"), "{text}");
    assert!(text.contains("Sonarr listing refused"), "{text}");
    assert_eq!(env.seerr.tool_calls().len(), 2, "both were still asked");
}

#[tokio::test]
async fn a_refusal_message_is_passed_on() {
    let (env, token) = signed_in("services-403").await;
    env.seerr.force_service_radarr(
        403,
        r#"{"message":"You do not have permission to access this endpoint"}"#,
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "radarr" }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    let text = content_text(&result);
    assert!(
        text.contains("You do not have permission to access this endpoint"),
        "{text}"
    );
    assert_eq!(
        env.seerr.tool_calls().len(),
        1,
        "a 403 is a refusal, not a failure to retry"
    );
}

// ---------------------------------------------------------------------------
// 6. Empty lists are a normal answer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn empty_lists_are_a_normal_answer() {
    let (env, token) = signed_in("services-empty").await;
    env.seerr.set_service_radarr(json!([]));
    env.seerr.set_service_sonarr(json!([]));

    let captured = mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    let result = result_of(&captured);
    assert_ne!(result.get("isError"), Some(&json!(true)), "nothing failed");
    let output = structured(&result);
    assert_eq!(output["servers"], json!([]), "nothing is configured");
    assert!(output.get("unreadable").is_none());
    assert!(output.get("errors").is_none());
}

// ---------------------------------------------------------------------------
// 7. Malformed entries are dropped, not fatal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn malformed_entries_are_dropped() {
    let (env, token) = signed_in("services-malformed").await;
    env.seerr.set_service_radarr(json!([
        radarr_server(1, "Radarr"),
        { "name": "no id" },
        { "id": "zero", "name": "string id" },
        "garbage",
    ]));
    env.seerr.set_service_sonarr(json!([]));

    let captured = mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    let result = result_of(&captured);
    assert_ne!(result.get("isError"), Some(&json!(true)), "the call worked");
    let output = structured(&result);
    let servers = output["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 1, "only the well-formed server survives");
    assert_eq!(servers[0]["serverId"], json!(1));
    assert_eq!(
        output["unreadable"],
        json!(3),
        "the dropped ones are counted"
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "radarr" }),
    )
    .await;
    assert_eq!(
        structured(&result_of(&captured))["unreadable"],
        json!(3),
        "also when only one kind is listed"
    );
}

#[tokio::test]
async fn a_server_with_odd_settings_is_still_listed() {
    let (env, token) = signed_in("services-odd-settings").await;
    env.seerr.set_service_radarr(json!([{
        "id": 2,
        "name": "Radarr 2",
        "is4k": false,
        "isDefault": "yes",
        "activeDirectory": null,
        "activeTags": null,
    }]));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "radarr" }),
    )
    .await;

    assert_eq!(
        structured(&result_of(&captured))["servers"],
        json!([{
            "serviceType": "radarr",
            "serverId": 2,
            "name": "Radarr 2",
            "is4k": false,
            "isDefault": null,
            "activeDirectory": null,
            "activeProfileId": null,
            "activeTags": [],
        }])
    );
}

#[tokio::test]
async fn an_answer_that_is_not_a_list_is_an_error() {
    let (env, token) = signed_in("services-not-a-list").await;
    env.seerr.set_service_radarr(json!({ "servers": [] }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_services",
        json!({ "serviceType": "radarr" }),
    )
    .await;

    assert_eq!(
        result_of(&captured)["isError"],
        json!(true),
        "an unreadable answer must not look like no servers"
    );
}

// ---------------------------------------------------------------------------
// 8. Bad input makes zero calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_makes_zero_calls() {
    let (env, token) = signed_in("services-bad-input").await;

    let cases = [
        json!({ "serviceType": "plex" }),
        json!({ "serviceType": "RADARR" }),
        json!({ "userId": 1 }),
        json!({ "serverId": 1 }),
    ];
    for arguments in cases {
        env.seerr.clear_tool_calls();
        let captured = mcp_call_tool(&env.router, &token, "get_services", arguments.clone()).await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{arguments}");
        assert!(
            env.seerr.tool_calls().is_empty(),
            "{arguments} called Seerr: {:?}",
            env.seerr.tool_calls()
        );
    }
}

// ---------------------------------------------------------------------------
// 9. Seerr's secrets never reach the output
// ---------------------------------------------------------------------------

#[tokio::test]
async fn seerr_secrets_never_reach_the_output() {
    let (env, token) = signed_in("services-secrets").await;
    env.seerr.set_service_radarr(json!([{
        "id": 1,
        "name": "Radarr",
        "is4k": false,
        "isDefault": true,
        "activeDirectory": "/media/movies",
        "activeProfileId": 1,
        "activeTags": [],
        "apiKey": "secret-radarr-key",
        "hostname": "radarr.internal.example",
    }]));
    env.seerr.set_service_sonarr(json!([{
        "id": 1,
        "name": "Sonarr",
        "is4k": false,
        "isDefault": true,
        "activeDirectory": "/media/tv",
        "activeProfileId": 1,
        "activeTags": [],
        "apiKey": "secret-sonarr-key",
        "hostname": "sonarr.internal.example",
    }]));

    let captured = mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    for secret in [
        "secret-radarr-key",
        "secret-sonarr-key",
        "radarr.internal.example",
        "sonarr.internal.example",
    ] {
        assert!(
            !captured.body.contains(secret),
            "{secret} leaked into the response: {}",
            captured.body
        );
    }
}

// ---------------------------------------------------------------------------
// 10. Every call carries the caller's own cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_call_carries_the_callers_cookie() {
    let (env, token) = signed_in("services-cookie").await;
    env.seerr
        .set_service_radarr(json!([radarr_server(1, "Radarr")]));
    env.seerr
        .set_service_sonarr(json!([sonarr_server(2, "Sonarr")]));

    mcp_call_tool(&env.router, &token, "get_services", json!({})).await;

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 2);
    let expected = session_cookie(&token);
    for call in &calls {
        assert_eq!(
            call.cookie.as_deref(),
            Some(expected.as_str()),
            "{} must carry the caller's cookie",
            call.path
        );
    }
}
