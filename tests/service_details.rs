//! HTTP-level tests for the `get_service_details` tool. Every assertion goes
//! through `/mcp` against the fake Seerr, so each test pins down both the
//! tool's output and what the app actually sent to Seerr. See `docs/tools.md`
//! for the behaviour behind each case.

mod common;

use common::*;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

/// A Radarr server block as Seerr's details answer shapes it.
fn radarr_server(id: u64) -> Value {
    json!({
        "id": id,
        "name": "Sam's Radarr",
        "is4k": false,
        "isDefault": true,
        "activeDirectory": "/movies",
        "activeProfileId": 3,
        "activeTags": [1, 2],
    })
}

/// A full Radarr answer. Seerr sends no language profiles for Radarr.
fn radarr_answer() -> Value {
    json!({
        "server": radarr_server(1),
        "profiles": [
            { "id": 3, "name": "HD-1080p" },
            { "id": 4, "name": "Ultra-HD" },
        ],
        "rootFolders": [
            { "id": 1, "path": "/movies", "freeSpace": 1000, "totalSpace": 2000 },
        ],
        "tags": [
            { "id": 1, "label": "4k" },
            { "id": 2, "label": "sam@example.com" },
        ],
    })
}

/// A full Sonarr answer, with the anime and language settings Seerr sends
/// for Sonarr, and language profiles from an older Sonarr version.
fn sonarr_answer() -> Value {
    json!({
        "server": {
            "id": 2,
            "name": "Sam's Sonarr",
            "is4k": true,
            "isDefault": false,
            "activeDirectory": "/tv",
            "activeProfileId": 5,
            "activeAnimeProfileId": 6,
            "activeAnimeDirectory": "/anime",
            "activeLanguageProfileId": 7,
            "activeAnimeLanguageProfileId": 8,
            "activeTags": [3],
            "activeAnimeTags": [4],
        },
        "profiles": [{ "id": 5, "name": "Series" }],
        "rootFolders": [
            { "id": 2, "path": "/tv", "freeSpace": 3000, "totalSpace": 4000 },
        ],
        "languageProfiles": [{ "id": 7, "name": "English" }],
        "tags": [{ "id": 3, "label": "anime" }],
    })
}

/// The GETs to the service details endpoint recorded so far.
fn detail_calls(seerr: &FakeSeerr) -> Vec<ToolCall> {
    seerr
        .tool_calls()
        .into_iter()
        .filter(|call| call.path.starts_with("/api/v1/service/"))
        .collect()
}

// ---------------------------------------------------------------------------
// 1. A Radarr answer, shaped and called exactly once
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_radarr_answer_is_shaped_explicitly() {
    let (env, token) = signed_in("radarr-shape").await;
    env.seerr.set_service_details(radarr_answer());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let expected = json!({
        "server": {
            "serviceType": "radarr",
            "serverId": 1,
            "name": "Sam's Radarr",
            "is4k": false,
            "isDefault": true,
            "activeDirectory": "/movies",
            "activeProfileId": 3,
            "activeTags": [1, 2],
        },
        "profiles": [
            { "id": 3, "name": "HD-1080p" },
            { "id": 4, "name": "Ultra-HD" },
        ],
        "rootFolders": [
            { "id": 1, "path": "/movies", "freeSpace": 1000, "totalSpace": 2000 },
        ],
        "tags": [
            { "id": 1, "label": "4k" },
            { "id": 2, "label": "Hidden (contains an email address)" },
        ],
    });
    assert_eq!(structured(&result_of(&captured)), expected);

    let calls = detail_calls(&env.seerr);
    assert_eq!(calls.len(), 1, "exactly one call");
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].path, "/api/v1/service/radarr/1");
    assert_eq!(calls[0].query, "", "the call carries no query");
    assert_eq!(
        calls[0].cookie.as_deref(),
        Some(session_cookie(&token).as_str()),
        "the call carries the caller's own session cookie"
    );
    assert_eq!(calls[0].body, None, "a GET carries no body");
}

// ---------------------------------------------------------------------------
// 2. A Sonarr answer carries the anime and language fields too
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_sonarr_answer_includes_the_anime_and_language_fields() {
    let (env, token) = signed_in("sonarr-shape").await;
    env.seerr.set_service_details(sonarr_answer());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;

    let expected = json!({
        "server": {
            "serviceType": "sonarr",
            "serverId": 2,
            "name": "Sam's Sonarr",
            "is4k": true,
            "isDefault": false,
            "activeDirectory": "/tv",
            "activeProfileId": 5,
            "activeTags": [3],
            "activeAnimeDirectory": "/anime",
            "activeAnimeProfileId": 6,
            "activeAnimeTags": [4],
            "activeLanguageProfileId": 7,
            "activeAnimeLanguageProfileId": 8,
        },
        "profiles": [{ "id": 5, "name": "Series" }],
        "rootFolders": [
            { "id": 2, "path": "/tv", "freeSpace": 3000, "totalSpace": 4000 },
        ],
        "languageProfiles": [{ "id": 7, "name": "English" }],
        "tags": [{ "id": 3, "label": "anime" }],
    });
    assert_eq!(structured(&result_of(&captured)), expected);

    let calls = detail_calls(&env.seerr);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].path, "/api/v1/service/sonarr/2");
    assert_eq!(calls[0].query, "");
}

// ---------------------------------------------------------------------------
// 3. The server id reaches Seerr: 0 by default, and whatever else is asked
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_server_id_reaches_seerr_in_the_path() {
    let (env, token) = signed_in("server-id").await;
    env.seerr.set_service_details(radarr_answer());

    // No serverId: 0 is a real server, the default one.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr" }),
    )
    .await;
    assert_eq!(
        structured(&result_of(&captured))["server"]["serverId"],
        json!(0)
    );

    // An explicit, non-zero id.
    mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 7 }),
    )
    .await;

    let calls = detail_calls(&env.seerr);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].path, "/api/v1/service/radarr/0");
    assert_eq!(calls[1].path, "/api/v1/service/sonarr/7");
}

// ---------------------------------------------------------------------------
// 4. languageProfiles: present when a list, left out for null or missing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn language_profiles_is_left_out_when_seerr_sends_null_or_nothing() {
    let (env, token) = signed_in("language-profiles").await;

    // Sonarr 4 and later: Seerr sends null.
    let mut answer = sonarr_answer();
    answer["languageProfiles"] = Value::Null;
    env.seerr.set_service_details(answer);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        output.get("languageProfiles"),
        None,
        "a null languageProfiles is left out"
    );

    // A Sonarr answer without the field at all.
    let mut answer = sonarr_answer();
    answer.as_object_mut().unwrap().remove("languageProfiles");
    env.seerr.set_service_details(answer);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        output.get("languageProfiles"),
        None,
        "a missing languageProfiles is left out"
    );
}

// ---------------------------------------------------------------------------
// 5. A tag label that is an email address is hidden, and never leaks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_tag_label_that_is_an_email_address_is_hidden() {
    let (env, token) = signed_in("email-tag").await;
    env.seerr.set_service_details(radarr_answer());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let output = structured(&result_of(&captured));
    let tags = output["tags"].as_array().expect("tags");
    assert_eq!(tags[1]["id"], json!(2), "the tag keeps its id");
    assert_eq!(
        tags[1]["label"],
        json!("Hidden (contains an email address)")
    );
    assert!(
        !captured.body.contains("sam@example.com"),
        "no email appears anywhere in the response"
    );
}

// ---------------------------------------------------------------------------
// 6. Space values that are missing or null stay null
// ---------------------------------------------------------------------------

#[tokio::test]
async fn missing_space_values_stay_null() {
    let (env, token) = signed_in("null-space").await;
    let mut answer = radarr_answer();
    answer["rootFolders"] = json!([
        { "id": 1, "path": "/movies", "freeSpace": null, "totalSpace": 500 },
        { "id": 2, "path": "/backup" },
    ]);
    env.seerr.set_service_details(answer);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let output = structured(&result_of(&captured));
    let folders = output["rootFolders"].as_array().expect("rootFolders");
    assert_eq!(folders[0]["freeSpace"], Value::Null);
    assert_eq!(
        folders[0]["totalSpace"],
        json!(500),
        "the readable one stays"
    );
    assert_eq!(folders[1]["freeSpace"], Value::Null);
    assert_eq!(folders[1]["totalSpace"], Value::Null);
}

// ---------------------------------------------------------------------------
// 7. Malformed list entries are dropped, not fatal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn malformed_list_entries_are_dropped() {
    let (env, token) = signed_in("malformed-lists").await;
    env.seerr.set_service_details(json!({
        "server": radarr_server(1),
        "profiles": [
            { "id": 3, "name": "HD-1080p" },
            { "name": "no id here" },
            42,
            null,
        ],
        "rootFolders": [
            { "id": 1, "path": "/movies", "freeSpace": 5, "totalSpace": 10 },
            { "path": "/no-id" },
            "garbage",
        ],
        "tags": [
            { "id": 1, "label": "4k" },
            { "label": "no id here" },
            { "id": "two", "label": "bad id" },
        ],
    }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let result = result_of(&captured);
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "the call still works"
    );
    let output = structured(&result);
    assert_eq!(output["profiles"], json!([{ "id": 3, "name": "HD-1080p" }]));
    assert_eq!(
        output["rootFolders"],
        json!([{ "id": 1, "path": "/movies", "freeSpace": 5, "totalSpace": 10 }])
    );
    assert_eq!(output["tags"], json!([{ "id": 1, "label": "4k" }]));
    assert_eq!(
        output["unreadable"],
        json!({ "profiles": 3, "rootFolders": 2, "tags": 2 }),
        "the dropped entries are counted per list"
    );
}

// ---------------------------------------------------------------------------
// 8. Odd server fields don't sink the call
// ---------------------------------------------------------------------------

#[tokio::test]
async fn odd_server_fields_do_not_sink_the_call() {
    let (env, token) = signed_in("odd-server").await;
    env.seerr.set_service_details(json!({
        "server": {
            "name": 42,
            "is4k": "yes",
            "activeDirectory": null,
            "activeProfileId": "three",
            "activeTags": [1, "two", null],
        },
        "profiles": [],
        "rootFolders": [],
        "tags": [],
    }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let result = result_of(&captured);
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "the call still works"
    );
    let output = structured(&result);
    let server = output["server"].clone();
    assert_eq!(server["serviceType"], json!("radarr"));
    assert_eq!(server["serverId"], json!(1));
    for field in [
        "name",
        "is4k",
        "isDefault",
        "activeDirectory",
        "activeProfileId",
    ] {
        assert_eq!(server[field], json!(null), "{field} must not be a guess");
        assert!(server.get(field).is_some(), "{field} is still shown");
    }
    assert_eq!(
        server["activeTags"],
        json!([1]),
        "unreadable ids are dropped"
    );
    assert_eq!(
        output["unreadable"],
        json!({ "activeTags": 2 }),
        "the dropped ids are counted"
    );
}

// ---------------------------------------------------------------------------
// 9. Lists that are missing, null or not a list become null, not empty
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lists_that_are_missing_null_or_not_a_list_become_null() {
    let (env, token) = signed_in("list-states").await;

    // One field per odd shape: not a list, null in the answer, missing,
    // and a number inside the server block.
    let mut answer = radarr_answer();
    answer["profiles"] = json!("banana");
    answer["rootFolders"] = Value::Null;
    answer.as_object_mut().unwrap().remove("tags");
    answer["server"]["activeTags"] = json!(42);
    env.seerr.set_service_details(answer);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["profiles"], Value::Null);
    assert_eq!(output["rootFolders"], Value::Null);
    assert_eq!(output["tags"], Value::Null);
    assert_eq!(output["server"]["activeTags"], Value::Null);
    assert_eq!(
        output.get("unreadable"),
        None,
        "a list that isn't a list lost no entries to count"
    );
}

// ---------------------------------------------------------------------------
// 10. A real empty list stays an empty list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_real_empty_list_stays_empty() {
    let (env, token) = signed_in("empty-lists").await;

    let mut answer = radarr_answer();
    answer["profiles"] = json!([]);
    answer["rootFolders"] = json!([]);
    answer["tags"] = json!([]);
    answer["server"]["activeTags"] = json!([]);
    env.seerr.set_service_details(answer);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["profiles"], json!([]));
    assert_eq!(output["rootFolders"], json!([]));
    assert_eq!(output["tags"], json!([]));
    assert_eq!(output["server"]["activeTags"], json!([]));
    assert_eq!(output.get("unreadable"), None);
}

// ---------------------------------------------------------------------------
// 11. Sonarr's languageProfiles and activeAnimeTags follow their own rules
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sonarr_lists_that_are_not_lists_become_null_or_are_left_out() {
    let (env, token) = signed_in("sonarr-list-states").await;

    // Not a list: null in the output.
    let mut answer = sonarr_answer();
    answer["languageProfiles"] = json!("banana");
    answer["server"]["activeAnimeTags"] = json!(7);
    env.seerr.set_service_details(answer);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["languageProfiles"], Value::Null);
    assert_eq!(output["server"]["activeAnimeTags"], Value::Null);
    assert_eq!(output.get("unreadable"), None);

    // Missing: left out entirely.
    let mut answer = sonarr_answer();
    answer.as_object_mut().unwrap().remove("languageProfiles");
    answer["server"]
        .as_object_mut()
        .unwrap()
        .remove("activeAnimeTags");
    env.seerr.set_service_details(answer);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output.get("languageProfiles"), None);
    assert_eq!(output["server"].get("activeAnimeTags"), None);
    assert_eq!(output.get("unreadable"), None);

    // Entries that can't be read are dropped and counted.
    let mut answer = sonarr_answer();
    answer["languageProfiles"] = json!([
        { "id": 7, "name": "English" },
        { "name": "no id" },
    ]);
    answer["server"]["activeAnimeTags"] = json!([4, "five"]);
    env.seerr.set_service_details(answer);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        output["languageProfiles"],
        json!([{ "id": 7, "name": "English" }])
    );
    assert_eq!(output["server"]["activeAnimeTags"], json!([4]));
    assert_eq!(
        output["unreadable"],
        json!({ "languageProfiles": 1, "activeAnimeTags": 1 })
    );
}

// ---------------------------------------------------------------------------
// 12. An answer without a readable server object is a bad response
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_answer_without_a_server_object_is_a_bad_response() {
    let (env, token) = signed_in("no-server-object").await;

    for body in [
        r#"{"profiles":[],"rootFolders":[],"tags":[]}"#,
        r#"{"server":null}"#,
        r#"{"server":42}"#,
        r#"[]"#,
    ] {
        env.seerr.force_service_details(200, body);
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "get_service_details",
            json!({ "serviceType": "radarr", "serverId": 1 }),
        )
        .await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{body}");
        assert!(
            content_text(&result).contains("Seerr sent a response this server doesn't understand"),
            "{body}: text was {:?}",
            content_text(&result)
        );
    }
    assert_eq!(
        detail_calls(&env.seerr).len(),
        4,
        "one call per answer, none of them retried"
    );
}

// ---------------------------------------------------------------------------
// 13. A 404 points the user at get_services
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_missing_server_gets_a_message_pointing_at_get_services() {
    let (env, token) = signed_in("missing-server").await;
    env.seerr.force_service_details(
        404,
        r#"{"message":"Radarr server with provided ID 3 does not exist."}"#,
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 3 }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    let text = content_text(&result);
    assert!(
        text.contains("no radarr server with id 3 exists"),
        "text was {text:?}"
    );
    assert!(text.contains("get_services"), "text was {text:?}");
    assert_eq!(detail_calls(&env.seerr).len(), 1, "a 404 is not retried");
}

// ---------------------------------------------------------------------------
// 14. A 500 passes Seerr's own message on
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_500_passes_seerr_message_on() {
    let (env, token) = signed_in("unreachable-server").await;
    env.seerr
        .force_service_details(500, r#"{"message":"couldn't reach the Sonarr server"}"#);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "sonarr", "serverId": 2 }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    let text = content_text(&result);
    assert!(
        text.contains("couldn't reach the Sonarr server"),
        "text was {text:?}"
    );
    assert_eq!(
        detail_calls(&env.seerr).len(),
        3,
        "reads are retried up to three times"
    );
}

// ---------------------------------------------------------------------------
// 15. Bad input never calls Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_never_calls_seerr() {
    let (env, token) = signed_in("service-bad-input").await;

    struct Case {
        label: &'static str,
        arguments: Value,
        /// What the error shown to the user contains, when it is predictable.
        expects: Option<&'static str>,
    }
    let cases = [
        Case {
            label: "serviceType missing",
            arguments: json!({}),
            expects: None,
        },
        Case {
            label: "serviceType unknown",
            arguments: json!({ "serviceType": "plex" }),
            expects: None,
        },
        Case {
            label: "serverId negative",
            arguments: json!({ "serviceType": "radarr", "serverId": -1 }),
            expects: None,
        },
        Case {
            label: "userId present",
            arguments: json!({ "serviceType": "radarr", "userId": 1 }),
            expects: Some("unknown field `userId`"),
        },
        Case {
            label: "serverId in snake_case",
            arguments: json!({ "serviceType": "radarr", "server_id": 1 }),
            expects: Some("unknown field `server_id`"),
        },
    ];
    for case in cases {
        env.seerr.clear_tool_calls();
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "get_service_details",
            case.arguments.clone(),
        )
        .await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        if let Some(expects) = case.expects {
            let text = content_text(&result);
            assert!(text.contains(expects), "{}: text was {text:?}", case.label);
        }
        assert!(
            env.seerr.tool_calls().is_empty(),
            "{}: called Seerr with {:?}",
            case.label,
            env.seerr.tool_calls()
        );
    }
}

// ---------------------------------------------------------------------------
// 16. Secrets in Seerr's answer never reach the output
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unexpected_secrets_in_the_answer_never_appear_in_the_output() {
    let (env, token) = signed_in("secrets").await;
    let mut answer = radarr_answer();
    answer["server"]["apiKey"] = json!("secret-api-key");
    answer["server"]["hostname"] = json!("radarr.internal");
    answer["profiles"][0]["apiKey"] = json!("secret-api-key");
    answer["tags"][0]["hostname"] = json!("radarr.internal");
    env.seerr.set_service_details(answer);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let result = result_of(&captured);
    assert_ne!(result.get("isError"), Some(&json!(true)));
    let output = structured(&result);
    let text = output.to_string();
    assert!(
        !text.contains("secret-api-key"),
        "the api key leaked: {text}"
    );
    assert!(
        !text.contains("radarr.internal"),
        "the hostname leaked: {text}"
    );
}

// ---------------------------------------------------------------------------
// 17. Two users: each call carries only their own cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn each_users_call_carries_only_their_own_cookie() {
    let (env, alice) = signed_in("cookie-alice").await;
    let bob = sign_in(&env, &env.router, "cookie-bob").await;
    env.seerr.set_service_details(radarr_answer());

    mcp_call_tool(
        &env.router,
        &alice,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;
    mcp_call_tool(
        &env.router,
        &bob,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 1 }),
    )
    .await;

    let calls = detail_calls(&env.seerr);
    assert_eq!(calls.len(), 2, "one call per user");
    let alice_cookie = session_cookie(&alice);
    let bob_cookie = session_cookie(&bob);
    assert_ne!(alice_cookie, bob_cookie, "the two sessions differ");
    assert_eq!(calls[0].cookie.as_deref(), Some(alice_cookie.as_str()));
    assert_eq!(calls[1].cookie.as_deref(), Some(bob_cookie.as_str()));
}

#[tokio::test]
async fn a_404_from_a_proxy_does_not_mean_the_server_is_missing() {
    let (env, token) = signed_in("proxy-404").await;
    env.seerr
        .force_service_details(404, "<html>404 Not Found</html>");

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_service_details",
        json!({ "serviceType": "radarr", "serverId": 3 }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    let error = content_text(&result);
    assert!(error.contains("404"), "{error}");
    assert!(!error.contains("exists"), "{error}");
}
