//! HTTP-level tests for the `search_media` and `request_media` tools. Every
//! assertion goes through `/mcp` against the fake Seerr, so each test pins
//! down both the tool's output and what the app actually sent to Seerr.
//! See `docs/tools.md` for the behaviour behind each case.

mod common;

use common::*;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

const MOVIE_ID: u64 = 550;
const SHOW_ID: u64 = 1399;
const RESERVED_QUERY: &str = "What's up, Doc? & more";

fn movie(media_info: Value) -> Value {
    json!({
        "id": MOVIE_ID,
        "title": "Fight Club",
        "releaseDate": "1999-10-15",
        "mediaInfo": media_info,
    })
}

fn show(seasons: Value, media_info: Value) -> Value {
    json!({
        "id": SHOW_ID,
        "name": "Game of Thrones",
        "firstAirDate": "2011-04-17",
        "seasons": seasons,
        "mediaInfo": media_info,
    })
}

fn search_page(results: Value) -> Value {
    json!({ "page": 1, "totalPages": 1, "results": results })
}

/// The POSTs to `/api/v1/request` recorded so far.
fn request_posts(seerr: &FakeSeerr) -> Vec<ToolCall> {
    seerr
        .tool_calls()
        .into_iter()
        .filter(|call| call.method == "POST" && call.path == "/api/v1/request")
        .collect()
}

fn posted_body(post: &ToolCall) -> Value {
    serde_json::from_str(post.body.as_deref().expect("POST body")).expect("POST body is JSON")
}

// --- get_media_requests fixtures -------------------------------------------

/// A Seerr user object carrying every field the tool must not pass on. The
/// `leak-` tokens make it obvious if any of them reach the output.
fn leaky_user(display_name: Value) -> Value {
    json!({
        "id": 10,
        "displayName": display_name,
        "email": "leak-email@example.com",
        "plexUsername": "leak-plex",
        "username": "leak-username",
        "avatar": "/leak-avatar.png",
    })
}

/// A Seerr request object as the single endpoint shapes it: no profileName,
/// which only the list endpoint carries. Override parts with `merge`.
fn base_request(id: u64) -> Value {
    json!({
        "id": id,
        "status": 1,
        "type": "movie",
        "is4k": false,
        "media": { "tmdbId": MOVIE_ID, "status": 2, "status4k": 1 },
        "requestedBy": leaky_user(json!("Sam")),
        "modifiedBy": null,
        "createdAt": "2026-01-01T00:00:00.000Z",
        "updatedAt": "2026-01-02T00:00:00.000Z",
        "seasons": [],
        "serverId": 1,
        "profileId": 2,
        "rootFolder": "/media",
    })
}

/// A request as the list endpoint shapes it: `base_request` plus the
/// profileName only the list carries.
fn listed(id: u64) -> Value {
    merge(base_request(id), json!({ "profileName": "HD-1080p" }))
}

/// Shallow-merge `patch`'s top-level keys into `base`.
fn merge(base: Value, patch: Value) -> Value {
    let mut base = base;
    if let (Some(target), Some(patch)) = (base.as_object_mut(), patch.as_object()) {
        for (key, value) in patch {
            target.insert(key.clone(), value.clone());
        }
    }
    base
}

/// A Seerr request-list page: `pageInfo.results` is the total, `results` the
/// page itself.
fn request_page(results: Value, total: u64) -> Value {
    json!({
        "pageInfo": { "pages": 1, "pageSize": 20, "results": total, "page": 1 },
        "results": results,
    })
}

/// The GET calls to one exact path, in order.
fn get_calls(seerr: &FakeSeerr, path: &str) -> Vec<ToolCall> {
    seerr
        .tool_calls()
        .into_iter()
        .filter(|call| call.method == "GET" && call.path == path)
        .collect()
}

/// The decoded query parameters of one recorded call.
fn call_query(call: &ToolCall) -> Vec<(String, String)> {
    query_params(&format!("http://fake/?{}", call.query))
}

/// The value of one query parameter, if present.
fn query_value<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

// ---------------------------------------------------------------------------
// 1. Dry run never posts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dry_run_never_posts() {
    let (env, token) = signed_in("dry-run").await;
    // Would succeed if a POST ever leaked through.
    env.seerr.set_request(json!({ "id": 1 }));

    env.seerr.set_movie(movie(json!({ "status": 1 })));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "dryRun": true }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false), "movie dry run");
    assert!(
        request_posts(&env.seerr).is_empty(),
        "movie dry run reached /request"
    );
    env.seerr.clear_tool_calls();

    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
        json!({}),
    ));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all", "dryRun": true }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false), "TV dry run");
    assert!(
        request_posts(&env.seerr).is_empty(),
        "TV dry run reached /request"
    );
    env.seerr.clear_tool_calls();

    // Over the confirmation threshold: a dry run still doesn't ask, and
    // still doesn't post.
    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 1, "episodeCount": 30 }]),
        json!({}),
    ));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all", "dryRun": true }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false), "big TV dry run");
    assert_eq!(
        output.get("needsConfirmation"),
        None,
        "a dry run doesn't ask for confirmation"
    );
    assert!(
        request_posts(&env.seerr).is_empty(),
        "big TV dry run reached /request"
    );
}

// ---------------------------------------------------------------------------
// 2. A movie request posts exactly the right body, with the caller's cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn movie_request_posts_the_exact_body_with_the_callers_cookie() {
    let (env, token) = signed_in("movie-201").await;
    env.seerr.set_movie(movie(json!({ "status": 1 })));
    env.seerr.set_request(json!({
        "id": 42,
        "status": 2,
        "requestedBy": { "displayName": "Sam", "email": "sam@example.com" },
    }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1, "exactly one POST");
    let post = &posts[0];
    assert_eq!(post.path, "/api/v1/request");
    assert_eq!(
        posted_body(post),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": false }),
        "the body is exactly mediaType, mediaId and is4k, with no userId"
    );
    assert_eq!(
        post.cookie.as_deref(),
        Some(session_cookie(&token).as_str()),
        "the POST carries the caller's own session cookie"
    );

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(output["title"], json!("Fight Club"));
    assert_eq!(output["year"], json!(1999));
    assert_eq!(output["tmdbId"], json!(MOVIE_ID));
    assert_eq!(output["requestId"], json!(42));
    assert_eq!(output["requestStatus"], json!("approved"));
    assert_eq!(output["requestedBy"], json!("Sam"));
    assert!(
        !captured.body.contains("sam@example.com"),
        "no email appears anywhere in the response"
    );
}

// ---------------------------------------------------------------------------
// 3. TV "all" skips specials, empty and covered seasons
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tv_all_requests_only_uncovered_seasons() {
    let (env, token) = signed_in("tv-all").await;
    env.seerr.set_tv(show(
        json!([
            { "seasonNumber": 0, "episodeCount": 5 },
            { "seasonNumber": 1, "episodeCount": 10 },
            { "seasonNumber": 2, "episodeCount": 10 },
            { "seasonNumber": 3, "episodeCount": 8 },
            { "seasonNumber": 4, "episodeCount": 0 },
        ]),
        json!({ "seasons": [{ "seasonNumber": 2, "status": 5 }] }),
    ));
    env.seerr.set_request(json!({ "id": 7, "status": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posted_body(&posts[0])["seasons"],
        json!([1, 3]),
        "specials, the empty season and the covered one are left out"
    );

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(output["seasons"], json!([1, 3]));
    assert_eq!(output["skippedSeasons"], json!([2]));
    assert_eq!(output["episodes"], json!(18));
}

// ---------------------------------------------------------------------------
// 4. is4k posts the 4K version even when the regular one is available
// ---------------------------------------------------------------------------

#[tokio::test]
async fn is4k_posts_the_4k_version_even_when_the_regular_one_is_available() {
    let (env, token) = signed_in("is4k").await;
    env.seerr
        .set_movie(movie(json!({ "status": 5, "status4k": 1 })));
    env.seerr.set_request(json!({ "id": 9, "status": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": true }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1, "the 4K request goes through");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": true })
    );

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(output["is4k"], json!(true));
}

// ---------------------------------------------------------------------------
// 5. Confirmation only over 24 episodes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn confirmation_only_for_requests_over_24_episodes() {
    let (env, token) = signed_in("confirm").await;
    env.seerr.set_request(json!({ "id": 3, "status": 1 }));
    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 1, "episodeCount": 30 }]),
        json!({}),
    ));

    // Over the threshold, unconfirmed: asks first, posts nothing.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false));
    assert_eq!(output["needsConfirmation"], json!(true));
    assert!(request_posts(&env.seerr).is_empty(), "unconfirmed posted");
    env.seerr.clear_tool_calls();

    // Confirmed: exactly one POST.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all", "confirmed": true }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(request_posts(&env.seerr).len(), 1, "confirmed posted");
    env.seerr.clear_tool_calls();

    // Exactly 24 episodes: no confirmation needed.
    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 1, "episodeCount": 24 }]),
        json!({}),
    ));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(output.get("needsConfirmation"), None);
    assert_eq!(request_posts(&env.seerr).len(), 1, "24 episodes posted");
}

// ---------------------------------------------------------------------------
// 6. Titles that can't be requested post nothing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unrequestable_titles_post_nothing() {
    let (env, token) = signed_in("statuses").await;
    env.seerr.set_request(json!({ "id": 1 }));

    let cases = [
        (
            "available",
            movie(json!({ "status": 5 })),
            false,
            "already available",
        ),
        (
            "pending",
            movie(json!({ "status": 2 })),
            false,
            "waiting for approval",
        ),
        (
            "blocklisted",
            movie(json!({ "status": 6 })),
            false,
            "blocklisted",
        ),
        (
            "blocklisted 4k",
            movie(json!({ "status": 1, "status4k": 6 })),
            true,
            "blocklisted",
        ),
        (
            "regular version blocklisted, 4K requested",
            movie(json!({ "status": 6, "status4k": 1 })),
            true,
            "blocklisted",
        ),
    ];
    for (label, details, is_4k, reason_contains) in cases {
        env.seerr.set_movie(details);
        env.seerr.clear_tool_calls();
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "request_media",
            json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": is_4k }),
        )
        .await;
        let output = structured(&result_of(&captured));
        assert_eq!(output["requested"], json!(false), "{label}");
        let reason = output["reason"].as_str().expect("{label} has a reason");
        assert!(
            reason.contains(reason_contains),
            "{label}: reason was {reason:?}"
        );
        assert!(request_posts(&env.seerr).is_empty(), "{label} posted");
    }
}

// ---------------------------------------------------------------------------
// 7. Answers to the POST are reported, and never retried
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_answers_are_reported_without_retrying() {
    struct Case {
        label: &'static str,
        status: u16,
        body: &'static str,
        is_error: bool,
        /// What the user sees: Seerr's own message, or the warning that
        /// the request may have gone through.
        sees: &'static str,
    }
    let cases = [
        Case {
            label: "202 keeps Seerr's message",
            status: 202,
            body: r#"{"message":"No seasons left to request"}"#,
            is_error: false,
            sees: "No seasons left to request",
        },
        Case {
            label: "409 keeps Seerr's message",
            status: 409,
            body: r#"{"message":"A request for this title already exists"}"#,
            is_error: false,
            sees: "A request for this title already exists",
        },
        Case {
            label: "403 is an error",
            status: 403,
            body: r#"{"message":"You have reached your request quota"}"#,
            is_error: true,
            sees: "You have reached your request quota",
        },
        Case {
            label: "500 is an error",
            status: 500,
            body: r#"{"message":"boom"}"#,
            is_error: true,
            sees: "may still have gone through",
        },
        Case {
            label: "502 with HTML is an error",
            status: 502,
            body: "<html><body>Bad Gateway</body></html>",
            is_error: true,
            sees: "may still have gone through",
        },
        Case {
            label: "201 with a non-JSON body is an error",
            status: 201,
            body: "<html>created</html>",
            is_error: true,
            sees: "may still have gone through",
        },
    ];
    for case in cases {
        let (env, token) = signed_in(&format!("post-{}", case.status)).await;
        env.seerr.set_movie(movie(json!({ "status": 1 })));
        env.seerr.force_request(case.status, case.body);

        let captured = mcp_call_tool(
            &env.router,
            &token,
            "request_media",
            json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
        )
        .await;

        assert_eq!(
            request_posts(&env.seerr).len(),
            1,
            "{}: the POST is never retried",
            case.label
        );

        let result = result_of(&captured);
        if case.is_error {
            assert_eq!(result["isError"], json!(true), "{}", case.label);
            let text = content_text(&result);
            assert!(
                text.contains(case.sees),
                "{}: text was {text:?}",
                case.label
            );
        } else {
            assert_ne!(
                result.get("isError"),
                Some(&json!(true)),
                "{}: not an error",
                case.label
            );
            let output = structured(&result);
            assert_eq!(output["requested"], json!(false), "{}", case.label);
            assert_eq!(output["reason"], json!(case.sees), "{}", case.label);
        }
    }
}

// ---------------------------------------------------------------------------
// 8. Bad input never calls Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_never_calls_seerr() {
    let (env, token) = signed_in("bad-input").await;

    struct Case {
        label: &'static str,
        arguments: Value,
        /// What the error shown to the user contains.
        expects: &'static str,
    }
    let cases = [
        Case {
            label: "movie with seasons",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "seasons": [1] }),
            expects: "seasons are only for TV shows",
        },
        Case {
            label: "TV without seasons",
            arguments: json!({ "mediaType": "tv", "mediaId": SHOW_ID }),
            expects: "seasons are required for TV shows",
        },
        Case {
            label: "empty seasons list",
            arguments: json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": [] }),
            expects: "the seasons list is empty",
        },
        Case {
            label: "userId present",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "userId": 1 }),
            expects: "unknown field `userId`",
        },
        Case {
            label: "seasons everything",
            arguments: json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "everything" }),
            expects: "failed to deserialize parameters",
        },
    ];
    for case in cases {
        env.seerr.clear_tool_calls();
        let captured =
            mcp_call_tool(&env.router, &token, "request_media", case.arguments.clone()).await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        let error = content_text(&result);
        assert!(
            error.contains(case.expects),
            "{}: error was {error:?}",
            case.label
        );
        assert!(
            env.seerr.tool_calls().is_empty(),
            "{}: called Seerr with {:?}",
            case.label,
            env.seerr.tool_calls()
        );
    }
}

// ---------------------------------------------------------------------------
// 9. Search: GETs only, encoding, cleaning, limit, status source
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_encodes_reserved_characters_and_decodes_back() {
    let (env, token) = signed_in("search-encode").await;
    env.seerr.set_search(search_page(json!([])));

    mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": RESERVED_QUERY }),
    )
    .await;

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].path, "/api/v1/search");
    assert!(
        calls[0].query.contains("%27") && !calls[0].query.contains('\''),
        "the query arrived percent-encoded: {}",
        calls[0].query
    );
    let pairs = query_params(&format!("http://fake/?{}", calls[0].query));
    let query = pairs
        .iter()
        .find(|(name, _)| name == "query")
        .map(|(_, value)| value.as_str());
    assert_eq!(query, Some(RESERVED_QUERY), "decodes to the original");
}

#[tokio::test]
async fn search_only_uses_gets() {
    let (env, token) = signed_in("search-gets").await;
    env.seerr.set_search(search_page(json!([
        { "id": 550, "mediaType": "movie", "title": "Fight Club" },
    ])));

    mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight Club" }),
    )
    .await;

    let calls = env.seerr.tool_calls();
    assert!(!calls.is_empty(), "the search was made");
    for call in &calls {
        assert_eq!(call.method, "GET", "search never POSTs: {call:?}");
        assert_ne!(call.path, "/api/v1/request");
    }
}

#[tokio::test]
async fn search_drops_people_and_malformed_results() {
    let (env, token) = signed_in("search-drop").await;
    env.seerr.set_search(search_page(json!([
        { "id": 550, "mediaType": "movie", "title": "Fight Club", "releaseDate": "1999-10-15" },
        { "id": 9, "mediaType": "person", "name": "Brad Pitt" },
        { "mediaType": "movie", "title": "no id here" },
        { "id": 1399, "mediaType": "tv", "name": "Game of Thrones", "firstAirDate": "2011-04-17" },
    ])));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(
        results.len(),
        2,
        "the person and the malformed one are dropped"
    );
    assert_eq!(results[0]["tmdbId"], json!(550));
    assert_eq!(results[0]["mediaType"], json!("movie"));
    assert_eq!(results[1]["tmdbId"], json!(1399));
    assert_eq!(results[1]["mediaType"], json!("tv"));
}

#[tokio::test]
async fn search_limit_truncates_the_results() {
    let (env, token) = signed_in("search-limit").await;
    env.seerr.set_search(search_page(json!([
        { "id": 1, "mediaType": "movie", "title": "One" },
        { "id": 2, "mediaType": "movie", "title": "Two" },
        { "id": 3, "mediaType": "movie", "title": "Three" },
    ])));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "x", "limit": 2 }),
    )
    .await;

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["tmdbId"], json!(1));
    assert_eq!(results[1]["tmdbId"], json!(2));
}

#[tokio::test]
async fn search_status_comes_from_media_info() {
    let (env, token) = signed_in("search-status").await;
    env.seerr.set_search(search_page(json!([
        {
            "id": 550,
            "mediaType": "movie",
            "title": "Fight Club",
            "status": 5,
            "mediaInfo": { "status": 2, "status4k": 6 },
        },
        { "id": 1399, "mediaType": "tv", "name": "No media info here" },
    ])));

    let captured =
        mcp_call_tool(&env.router, &token, "search_media", json!({ "query": "x" })).await;

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(
        results[0]["status"],
        json!("pending"),
        "top-level status ignored"
    );
    assert_eq!(results[0]["status4k"], json!("blocklisted"));
    assert_eq!(results[1]["status"], json!("not_requested"));
    assert_eq!(results[1]["status4k"], json!("not_requested"));
}

#[tokio::test]
async fn search_empty_query_is_an_error_without_calling_seerr() {
    let (env, token) = signed_in("search-empty").await;

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "   " }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("must not be empty"));
    assert!(
        env.seerr.tool_calls().is_empty(),
        "/search was never called: {:?}",
        env.seerr.tool_calls()
    );
}

// ---------------------------------------------------------------------------
// 10. Search retries a brief failure, gives up on a permanent one
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_retries_a_brief_failure_then_succeeds() {
    let (env, token) = signed_in("search-retry").await;
    env.seerr.queue_search(vec![
        (500, r#"{"message":"briefly down"}"#),
        (
            200,
            r#"{"page":1,"totalPages":1,"results":[{"id":550,"mediaType":"movie","title":"Fight Club"}]}"#,
        ),
    ]);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight Club" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["results"].as_array().expect("results").len(), 1);
    let searches = env
        .seerr
        .tool_calls()
        .into_iter()
        .filter(|call| call.path == "/api/v1/search")
        .count();
    assert_eq!(searches, 2, "the first 500 was retried once");
}

#[tokio::test]
async fn search_permanent_failure_is_an_error() {
    let (env, token) = signed_in("search-down").await;
    env.seerr
        .force_search(500, r#"{"message":"Seerr is down"}"#);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight Club" }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("Seerr is down"));
    let searches = env
        .seerr
        .tool_calls()
        .into_iter()
        .filter(|call| call.path == "/api/v1/search")
        .count();
    assert_eq!(searches, 3, "three attempts, then it gives up");
}

// ---------------------------------------------------------------------------
// 11. Two users: each request carries only their own cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn each_users_request_carries_only_their_own_cookie() {
    let (env, alice) = signed_in("alice-token").await;
    let bob = sign_in(&env, &env.router, "bob-token").await;
    env.seerr.set_movie(movie(json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 5, "status": 1 }));

    mcp_call_tool(
        &env.router,
        &alice,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    mcp_call_tool(
        &env.router,
        &bob,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 2, "one POST per user");
    let alice_cookie = session_cookie(&alice);
    let bob_cookie = session_cookie(&bob);
    assert_ne!(alice_cookie, bob_cookie, "the two sessions differ");
    assert_eq!(posts[0].cookie.as_deref(), Some(alice_cookie.as_str()));
    assert_eq!(posts[1].cookie.as_deref(), Some(bob_cookie.as_str()));
}

// ---------------------------------------------------------------------------
// 12. Episode counts that would overflow still ask for confirmation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn huge_episode_counts_still_ask_for_confirmation() {
    let (env, token) = signed_in("saturate").await;
    env.seerr.set_request(json!({ "id": 1 }));
    // u32::MAX + 1 wraps to 0 unless the sum saturates, which would skip
    // the confirmation step.
    env.seerr.set_tv(show(
        json!([
            { "seasonNumber": 1, "episodeCount": u32::MAX },
            { "seasonNumber": 2, "episodeCount": 1 },
        ]),
        json!({}),
    ));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false));
    assert_eq!(output["needsConfirmation"], json!(true));
    assert!(request_posts(&env.seerr).is_empty());
}

// ---------------------------------------------------------------------------
// 13. Odd fields in the details don't sink the call
// ---------------------------------------------------------------------------

#[tokio::test]
async fn weird_detail_fields_do_not_sink_a_movie_request() {
    let (env, token) = signed_in("weird-movie").await;
    env.seerr.set_request(json!({ "id": 2, "status": 1 }));
    env.seerr.set_movie(movie(json!({
        "status": "banana",
        "status4k": true,
    })));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(
        output["requested"],
        json!(true),
        "an unreadable status is Unknown, which never blocks a request"
    );
    assert_eq!(request_posts(&env.seerr).len(), 1);
}

#[tokio::test]
async fn weird_detail_fields_do_not_sink_a_tv_request() {
    let (env, token) = signed_in("weird-tv").await;
    env.seerr.set_request(json!({ "id": 3, "status": 1 }));
    env.seerr.set_tv(show(
        json!([
            { "seasonNumber": 1, "episodeCount": 10 },
            { "seasonNumber": "two", "episodeCount": 10 },
            { "episodeCount": 10 },
            { "seasonNumber": 3, "episodeCount": 10 },
        ]),
        json!({
            "status": 1,
            "seasons": [
                { "seasonNumber": 3, "status": "ready" },
                { "status": 5 },
            ],
            "requests": [
                { "status": {}, "seasons": [{ "seasonNumber": 9 }] },
            ],
        }),
    ));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(
        output["seasons"],
        json!([1, 3]),
        "the garbage entries are gone"
    );
    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1);
    assert_eq!(posted_body(&posts[0])["seasons"], json!([1, 3]));
}

#[tokio::test]
async fn season_with_unreadable_episode_count_can_be_requested_by_number() {
    let (env, token) = signed_in("weird-count").await;
    env.seerr.set_request(json!({ "id": 4, "status": 1 }));
    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 1, "episodeCount": "lots" }]),
        json!({}),
    ));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        // The unreadable count asks for confirmation first, so this
        // carries confirmed: true; the season is still requestable by
        // number.
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": [1], "confirmed": true }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1);
    assert_eq!(posted_body(&posts[0])["seasons"], json!([1]));
}

#[tokio::test]
async fn unreadable_request_status_still_covers_its_season() {
    let (env, token) = signed_in("cover-unknown").await;
    env.seerr.set_request(json!({ "id": 5, "status": 1 }));
    env.seerr.set_tv(show(
        json!([
            { "seasonNumber": 1, "episodeCount": 10 },
            { "seasonNumber": 2, "episodeCount": 10 },
        ]),
        json!({
            "requests": [
                { "status": "banana", "seasons": [{ "seasonNumber": 1 }] },
            ],
        }),
    ));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(
        output["skippedSeasons"],
        json!([1]),
        "an unreadable status is Unknown, which covers its season"
    );
    let posts = request_posts(&env.seerr);
    assert_eq!(posted_body(&posts[0])["seasons"], json!([2]));
}

// ---------------------------------------------------------------------------
// 14. A show with nothing to request gets its own message
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shows_with_no_requestable_seasons_get_their_own_message() {
    let (env, token) = signed_in("no-seasons").await;

    // Only specials.
    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 0, "episodeCount": 5 }]),
        json!({}),
    ));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false));
    assert_eq!(
        output["reason"],
        json!("This show has no seasons with episodes to request")
    );
    assert!(request_posts(&env.seerr).is_empty());

    // No seasons at all.
    env.seerr.set_tv(show(json!([]), json!({})));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        output["reason"],
        json!("This show has no seasons with episodes to request")
    );
    assert!(request_posts(&env.seerr).is_empty());

    // Everything covered: the skipped message now names partially
    // available seasons too.
    env.seerr.set_tv(show(
        json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
        json!({ "seasons": [{ "seasonNumber": 1, "status": 4 }] }),
    ));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false));
    assert_eq!(
        output["reason"],
        json!(
            "Every season is already requested, available or partially available, so nothing was requested"
        )
    );
    assert_eq!(output["skippedSeasons"], json!([1]));
    assert!(request_posts(&env.seerr).is_empty());
}

// ---------------------------------------------------------------------------
// 15. A dropped connection is not retried
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_dropped_connection_is_not_retried() {
    let (env, token) = signed_in("dropped").await;
    env.seerr.set_movie(movie(json!({ "status": 1 })));
    env.seerr.drop_request_connection();

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;

    assert_eq!(
        request_posts(&env.seerr).len(),
        1,
        "the POST is never retried, even when the connection fails"
    );
    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("may still have gone through"));
}

// ---------------------------------------------------------------------------
// 16. Redirects are never followed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn redirects_are_never_followed() {
    let (env, token) = signed_in("redirect").await;
    let second = FakeSeerr::start().await;
    // A path the second server records, so a followed redirect is visible.
    let target = format!("{}/api/v1/search", second.url);

    // A GET that answers with a redirect to the second server.
    env.seerr.redirect_movie(&target);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    let result = result_of(&captured);
    assert_eq!(
        result["isError"],
        json!(true),
        "a 302 is not a details answer"
    );
    assert!(
        second.tool_calls().is_empty(),
        "the second server was not contacted"
    );
    assert_eq!(
        env.seerr.tool_calls().len(),
        1,
        "the redirect was not followed"
    );

    env.seerr.clear_tool_calls();

    // A POST that answers with a redirect to the second server.
    env.seerr.set_movie(movie(json!({ "status": 1 })));
    env.seerr.redirect_request(&target);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(
        second.tool_calls().is_empty(),
        "the second server was not contacted"
    );
    assert_eq!(
        request_posts(&env.seerr).len(),
        1,
        "the POST was not retried"
    );
}

// ---------------------------------------------------------------------------
// get_media_requests: one request
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_returns_one_request_with_its_title_and_the_callers_cookie() {
    let (env, token) = signed_in("requests-get").await;
    env.seerr
        .set_request_one(merge(base_request(7), json!({ "status": 2 })));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 7 }),
    )
    .await;

    // The single request and its title lookup, both GETs with the caller's cookie.
    let single = get_calls(&env.seerr, "/api/v1/request/7");
    assert_eq!(single.len(), 1, "exactly one GET /request/7");
    let title = get_calls(&env.seerr, "/api/v1/movie/550");
    assert_eq!(title.len(), 1, "exactly one title lookup");
    let cookie = session_cookie(&token);
    for call in single.iter().chain(title.iter()) {
        assert_eq!(call.method, "GET");
        assert_eq!(call.cookie.as_deref(), Some(cookie.as_str()));
    }

    let request = structured(&result_of(&captured))["request"].clone();
    assert_eq!(request["requestId"], json!(7));
    assert_eq!(request["mediaType"], json!("movie"));
    assert_eq!(request["tmdbId"], json!(MOVIE_ID));
    assert_eq!(request["title"], json!("Fight Club"));
    assert_eq!(request["year"], json!(1999));
    assert_eq!(request["status"], json!("approved"));
    assert_eq!(
        request["mediaStatus"],
        json!("pending"),
        "status, not status4k, for a non-4k request"
    );
    assert_eq!(request["requestedBy"], json!("Sam"));
    assert_eq!(request["is4k"], json!(false));
    assert!(request.get("seasons").is_none(), "a movie has no seasons");
    assert!(request.get("createdAt").is_none(), "compact is minimal");
    assert!(request.get("serverId").is_none());
}

// ---------------------------------------------------------------------------
// get_media_requests: list defaults reach Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_defaults_reach_seerr_and_shape_the_output() {
    let (env, token) = signed_in("requests-list-defaults").await;
    env.seerr
        .set_request_list(request_page(json!([listed(1)]), 1));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list" }),
    )
    .await;

    let list = get_calls(&env.seerr, "/api/v1/request");
    assert_eq!(list.len(), 1);
    let params = call_query(&list[0]);
    assert_eq!(query_value(&params, "filter"), Some("all"));
    assert_eq!(query_value(&params, "sort"), Some("added"));
    assert_eq!(
        query_value(&params, "take"),
        Some("20"),
        "Seerr's own default page size is 10, so take is always sent"
    );
    assert_eq!(query_value(&params, "skip"), Some("0"));
    assert_eq!(
        list[0].cookie.as_deref(),
        Some(session_cookie(&token).as_str())
    );
    for call in env.seerr.tool_calls() {
        assert_eq!(call.method, "GET", "get_media_requests only ever reads");
    }

    let output = structured(&result_of(&captured));
    assert_eq!(output["total"], json!(1));
    assert_eq!(output["skip"], json!(0));
    assert_eq!(output["take"], json!(20));
    assert_eq!(output["hasMore"], json!(false));
    assert_eq!(output["requests"].as_array().expect("requests").len(), 1);
    assert!(output.get("unreadable").is_none());
}

// ---------------------------------------------------------------------------
// get_media_requests: every filter value reaches Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_filter_value_reaches_seerr() {
    let (env, token) = signed_in("requests-filters").await;
    env.seerr.set_request_list(request_page(json!([]), 0));
    for filter in [
        "all",
        "pending",
        "approved",
        "available",
        "processing",
        "unavailable",
        "failed",
    ] {
        env.seerr.clear_tool_calls();
        mcp_call_tool(
            &env.router,
            &token,
            "get_media_requests",
            json!({ "action": "list", "filter": filter }),
        )
        .await;
        let list = get_calls(&env.seerr, "/api/v1/request");
        assert_eq!(list.len(), 1, "{filter}");
        let params = call_query(&list[0]);
        assert_eq!(query_value(&params, "filter"), Some(filter), "{filter}");
    }
}

// ---------------------------------------------------------------------------
// get_media_requests: paging and hasMore
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_pages_and_reports_has_more() {
    let (env, token) = signed_in("requests-paging").await;
    env.seerr.set_movie(movie(json!({})));

    // First page: 2 of 5, so there is more.
    env.seerr
        .set_request_list(request_page(json!([listed(1), listed(2)]), 5));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "take": 2, "skip": 0 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["total"], json!(5));
    assert_eq!(output["hasMore"], json!(true));
    assert_eq!(output["requests"].as_array().expect("requests").len(), 2);

    // Last page: skip 4 with one result left, so no more.
    env.seerr.clear_tool_calls();
    env.seerr
        .set_request_list(request_page(json!([listed(5)]), 5));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "take": 2, "skip": 4 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["skip"], json!(4));
    assert_eq!(
        output["hasMore"],
        json!(false),
        "skip 4 + 1 result is not below the total of 5"
    );
    let params = call_query(&get_calls(&env.seerr, "/api/v1/request")[0]);
    assert_eq!(query_value(&params, "take"), Some("2"));
    assert_eq!(query_value(&params, "skip"), Some("4"));

    // A full page counts as the whole page even when some entries are
    // unreadable: skip 5 plus 20 returned reaches the total of 25.
    env.seerr.clear_tool_calls();
    let entries: Vec<Value> = (6..=25)
        .map(|id| {
            if id >= 21 {
                json!({ "id": id })
            } else {
                listed(id)
            }
        })
        .collect();
    env.seerr.set_request_list(request_page(json!(entries), 25));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "take": 20, "skip": 5 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["total"], json!(25));
    assert_eq!(
        output["hasMore"],
        json!(false),
        "hasMore counts what Seerr returned, not what parsed"
    );
    assert_eq!(output["requests"].as_array().expect("requests").len(), 15);
    assert_eq!(output["unreadable"], json!(5));
}

// ---------------------------------------------------------------------------
// get_media_requests: 4K reads status4k
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_4k_request_reads_status4k() {
    let (env, token) = signed_in("requests-4k").await;
    env.seerr.set_request_one(merge(
        base_request(3),
        json!({
            "is4k": true,
            "media": { "tmdbId": MOVIE_ID, "status": 5, "status4k": 2 },
        }),
    ));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 3 }),
    )
    .await;

    let request = structured(&result_of(&captured))["request"].clone();
    assert_eq!(request["is4k"], json!(true));
    assert_eq!(
        request["mediaStatus"],
        json!("pending"),
        "status4k (2), not status (5, available)"
    );
}

// ---------------------------------------------------------------------------
// get_media_requests: no user details leak, in any format
// ---------------------------------------------------------------------------

#[tokio::test]
async fn no_user_details_leak_in_any_format() {
    let (env, token) = signed_in("requests-leak").await;
    env.seerr.set_request_one(merge(
        base_request(4),
        json!({ "modifiedBy": leaky_user(json!("Riley")) }),
    ));
    env.seerr.set_movie(movie(json!({})));

    for format in ["compact", "standard", "full"] {
        env.seerr.clear_tool_calls();
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "get_media_requests",
            json!({ "action": "get", "requestId": 4, "format": format }),
        )
        .await;
        for leak in [
            "leak-email@example.com",
            "leak-plex",
            "leak-username",
            "/leak-avatar.png",
        ] {
            assert!(
                !captured.body.contains(leak),
                "{format} leaked {leak}: {}",
                captured.body
            );
        }
        let request = structured(&result_of(&captured))["request"].clone();
        assert_eq!(request["requestedBy"], json!("Sam"));
        if format == "compact" {
            assert!(request.get("modifiedBy").is_none());
        } else {
            assert_eq!(request["modifiedBy"], json!("Riley"));
        }
    }
}

// ---------------------------------------------------------------------------
// get_media_requests: a display name that is an email address
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_email_display_name_becomes_unknown_user() {
    let (env, token) = signed_in("requests-email-name").await;
    env.seerr.set_request_one(merge(
        base_request(8),
        json!({ "requestedBy": leaky_user(json!("noname@example.com")) }),
    ));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 8 }),
    )
    .await;

    let request = structured(&result_of(&captured))["request"].clone();
    assert_eq!(request["requestedBy"], json!("Unknown user"));
    assert!(
        !captured.body.contains("noname@example.com"),
        "the email fallback is not passed on"
    );
}

// ---------------------------------------------------------------------------
// get_media_requests: formats add the documented fields
// ---------------------------------------------------------------------------

#[tokio::test]
async fn formats_add_the_documented_fields() {
    let (env, token) = signed_in("requests-format").await;
    env.seerr.set_request_one(merge(
        base_request(6),
        json!({ "modifiedBy": leaky_user(json!("Riley")) }),
    ));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 6 }),
    )
    .await;
    let compact = structured(&result_of(&captured))["request"].clone();
    assert!(compact.get("createdAt").is_none());
    assert!(compact.get("modifiedBy").is_none());
    assert!(compact.get("serverId").is_none());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 6, "format": "standard" }),
    )
    .await;
    let standard = structured(&result_of(&captured))["request"].clone();
    assert_eq!(standard["createdAt"], json!("2026-01-01T00:00:00.000Z"));
    assert_eq!(standard["updatedAt"], json!("2026-01-02T00:00:00.000Z"));
    assert_eq!(standard["modifiedBy"], json!("Riley"));
    assert!(
        standard.get("serverId").is_none(),
        "standard has no serverId"
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 6, "format": "full" }),
    )
    .await;
    let full = structured(&result_of(&captured))["request"].clone();
    assert_eq!(full["serverId"], json!(1));
    assert_eq!(full["profileId"], json!(2));
    assert!(
        full.get("profileName").is_none(),
        "the single endpoint doesn't send profileName, so it is left out"
    );
    assert_eq!(full["rootFolder"], json!("/media"));
    assert_eq!(
        full["modifiedBy"],
        json!("Riley"),
        "full keeps standard's fields"
    );
}

// ---------------------------------------------------------------------------
// get_media_requests: profileName appears only when Seerr sends it
// ---------------------------------------------------------------------------

#[tokio::test]
async fn profile_name_appears_only_when_seerr_sends_it() {
    let (env, token) = signed_in("requests-profile-name").await;
    env.seerr.set_request_one(base_request(21));
    env.seerr
        .set_request_list(request_page(json!([listed(22)]), 1));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 21, "format": "full" }),
    )
    .await;
    let request = structured(&result_of(&captured))["request"].clone();
    assert!(
        request.get("profileName").is_none(),
        "Seerr didn't send it for a single request, so it is not null"
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "format": "full" }),
    )
    .await;
    let request = &structured(&result_of(&captured))["requests"][0];
    assert_eq!(request["profileName"], json!("HD-1080p"));
}

// ---------------------------------------------------------------------------
// get_media_requests: a TV request carries its seasons
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_tv_request_carries_its_season_numbers() {
    let (env, token) = signed_in("requests-tv").await;
    env.seerr.set_request_one(merge(
        base_request(11),
        json!({
            "type": "tv",
            "seasons": [
                { "seasonNumber": 1 },
                { "seasonNumber": 2 },
                { "noNumber": 3 },
            ],
            "media": { "tmdbId": SHOW_ID, "status": 3, "status4k": 1 },
        }),
    ));
    env.seerr.set_tv(show(json!([]), json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 11 }),
    )
    .await;

    assert_eq!(
        get_calls(&env.seerr, "/api/v1/tv/1399").len(),
        1,
        "the show's name comes from GET /tv"
    );
    let request = structured(&result_of(&captured))["request"].clone();
    assert_eq!(request["mediaType"], json!("tv"));
    assert_eq!(request["title"], json!("Game of Thrones"));
    assert_eq!(request["year"], json!(2011));
    assert_eq!(
        request["seasons"],
        json!([1, 2]),
        "the entry without a season number is dropped"
    );
    assert_eq!(request["mediaStatus"], json!("processing"));
}

// ---------------------------------------------------------------------------
// get_media_requests: a failed title lookup doesn't sink the request
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_failed_title_lookup_does_not_sink_the_request() {
    let (env, token) = signed_in("requests-title-fail").await;
    env.seerr.set_request_one(base_request(9));
    env.seerr.force_movie(404, r#"{"error":"not on TMDB"}"#);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 9 }),
    )
    .await;

    let result = result_of(&captured);
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "the request is still returned over a bad title"
    );
    let request = structured(&result)["request"].clone();
    assert_eq!(request["requestId"], json!(9));
    assert_eq!(request["title"], json!(null));
    assert_eq!(request["year"], json!(null));
    assert_eq!(request["requestedBy"], json!("Sam"));
    assert_eq!(
        get_calls(&env.seerr, "/api/v1/movie/550").len(),
        1,
        "a 404 title lookup is not retried"
    );
}

// ---------------------------------------------------------------------------
// get_media_requests: one lookup per distinct title
// ---------------------------------------------------------------------------

#[tokio::test]
async fn each_distinct_title_is_looked_up_once() {
    let (env, token) = signed_in("requests-dedupe").await;
    // Two requests for the same movie, one for a show.
    env.seerr.set_request_list(request_page(
        json!([
            listed(1),
            listed(2),
            merge(
                listed(3),
                json!({
                    "type": "tv",
                    "seasons": [{ "seasonNumber": 1 }],
                    "media": { "tmdbId": SHOW_ID, "status": 2, "status4k": 1 },
                })
            ),
        ]),
        3,
    ));
    env.seerr.set_movie(movie(json!({})));
    env.seerr.set_tv(show(json!([]), json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list" }),
    )
    .await;

    assert_eq!(
        get_calls(&env.seerr, "/api/v1/movie/550").len(),
        1,
        "the two movie requests share one lookup"
    );
    assert_eq!(get_calls(&env.seerr, "/api/v1/tv/1399").len(), 1);

    let requests = structured(&result_of(&captured))["requests"]
        .as_array()
        .expect("requests")
        .clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["title"], json!("Fight Club"));
    assert_eq!(requests[1]["title"], json!("Fight Club"));
    assert_eq!(requests[2]["title"], json!("Game of Thrones"));
    assert_eq!(requests[2]["seasons"], json!([1]));
}

// ---------------------------------------------------------------------------
// get_media_requests: summary counts and completeness
// ---------------------------------------------------------------------------

#[tokio::test]
async fn summary_counts_by_status_and_reports_incomplete() {
    let (env, token) = signed_in("requests-summary").await;
    // 1500 total, but only 3 read: pending, approved, completed.
    env.seerr.set_request_list(request_page(
        json!([
            merge(listed(1), json!({ "status": 1 })),
            merge(listed(2), json!({ "status": 2 })),
            merge(listed(3), json!({ "status": 5 })),
        ]),
        1500,
    ));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "summary": true }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["total"], json!(1500));
    assert_eq!(output["counted"], json!(3));
    assert_eq!(
        output["complete"],
        json!(false),
        "total exceeds what was read"
    );
    assert_eq!(output["byStatus"]["pending"], json!(1));
    assert_eq!(output["byStatus"]["approved"], json!(1));
    assert_eq!(output["byStatus"]["completed"], json!(1));
    assert_eq!(output["byStatus"]["declined"], json!(0));
    assert_eq!(output["byStatus"]["failed"], json!(0));
    assert_eq!(output["byStatus"]["unknown"], json!(0));

    // One call, reading up to 1000, and no title lookups for a summary.
    let list = get_calls(&env.seerr, "/api/v1/request");
    assert_eq!(list.len(), 1);
    let params = call_query(&list[0]);
    assert_eq!(query_value(&params, "take"), Some("1000"));
    assert_eq!(query_value(&params, "skip"), Some("0"));
    assert_eq!(query_value(&params, "filter"), Some("all"));
    assert!(get_calls(&env.seerr, "/api/v1/movie/550").is_empty());
    assert!(get_calls(&env.seerr, "/api/v1/tv/1399").is_empty());
}

#[tokio::test]
async fn summary_respects_the_filter() {
    let (env, token) = signed_in("requests-summary-filter").await;
    env.seerr.set_request_list(request_page(json!([]), 0));

    mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "summary": true, "filter": "pending" }),
    )
    .await;

    let list = get_calls(&env.seerr, "/api/v1/request");
    assert_eq!(list.len(), 1);
    let params = call_query(&list[0]);
    assert_eq!(query_value(&params, "filter"), Some("pending"));
    assert_eq!(query_value(&params, "take"), Some("1000"));
}

// ---------------------------------------------------------------------------
// get_media_requests: bad input makes zero calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_request_input_makes_zero_calls() {
    let (env, token) = signed_in("requests-bad-input").await;

    let cases: Vec<(Value, &str)> = vec![
        (json!({ "action": "get" }), "requestId is required for get"),
        (
            json!({ "action": "get", "requestId": 0 }),
            "requestId must be a positive number",
        ),
        (
            json!({ "action": "list", "requestId": 5 }),
            "requestId is only for get",
        ),
        (
            json!({ "action": "get", "requestId": 5, "filter": "pending" }),
            "filter is only for list",
        ),
        (
            json!({ "action": "get", "requestId": 5, "take": 10 }),
            "take is only for list",
        ),
        (
            json!({ "action": "list", "take": 0 }),
            "take must be between 1 and 100",
        ),
        (
            json!({ "action": "list", "take": 101 }),
            "take must be between 1 and 100",
        ),
        (
            json!({ "action": "list", "summary": true, "take": 10 }),
            "take and skip are not allowed with summary",
        ),
        (
            json!({ "action": "list", "summary": true, "skip": 5 }),
            "take and skip are not allowed with summary",
        ),
        (
            json!({ "action": "list", "userId": 1 }),
            "unknown field `userId`",
        ),
        (
            json!({ "action": "nope" }),
            "failed to deserialize parameters",
        ),
    ];

    for (arguments, expects) in cases {
        env.seerr.clear_tool_calls();
        let captured =
            mcp_call_tool(&env.router, &token, "get_media_requests", arguments.clone()).await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{arguments}");
        let error = content_text(&result);
        assert!(error.contains(expects), "{arguments}: error was {error:?}");
        assert!(
            env.seerr.tool_calls().is_empty(),
            "{arguments} called Seerr: {:?}",
            env.seerr.tool_calls()
        );
    }
}

// ---------------------------------------------------------------------------
// get_media_requests: Seerr errors are passed on
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_403_passes_seerrs_message_on() {
    let (env, token) = signed_in("requests-403").await;
    env.seerr.force_request_one(
        403,
        r#"{"message":"You do not have permission to view this request."}"#,
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 12 }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("You do not have permission to view this request."));
    assert_eq!(
        get_calls(&env.seerr, "/api/v1/request/12").len(),
        1,
        "a 403 is not retried"
    );
}

#[tokio::test]
async fn a_missing_request_is_not_found() {
    let (env, token) = signed_in("requests-404").await;
    env.seerr
        .force_request_one(404, r#"{"message":"Request not found."}"#);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "get", "requestId": 13 }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("couldn't find"));
}

// ---------------------------------------------------------------------------
// get_media_requests: a malformed entry is dropped, not fatal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_malformed_entry_is_dropped_and_counted() {
    let (env, token) = signed_in("requests-malformed").await;
    env.seerr.set_request_list(request_page(
        json!([
            listed(1),
            { "id": 2 },
            "not even an object",
        ]),
        3,
    ));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(
        output["requests"].as_array().expect("requests").len(),
        1,
        "only the well-shaped request survives"
    );
    assert_eq!(
        output["unreadable"],
        json!(2),
        "the two bad entries are counted"
    );
    assert_eq!(
        output["total"],
        json!(3),
        "the total is Seerr's, not the parsed count"
    );
}

#[tokio::test]
async fn an_answer_without_a_request_list_is_an_error() {
    let (env, token) = signed_in("requests-no-list").await;
    for (answer, arguments) in [
        (json!({}), json!({ "action": "list" })),
        (json!({ "results": [] }), json!({ "action": "list" })),
        (json!({}), json!({ "action": "list", "summary": true })),
    ] {
        env.seerr.set_request_list(answer);
        let captured =
            mcp_call_tool(&env.router, &token, "get_media_requests", arguments.clone()).await;
        assert_eq!(
            result_of(&captured)["isError"],
            json!(true),
            "{arguments}: an unreadable answer must not look like no requests"
        );
    }
}

#[tokio::test]
async fn a_long_list_looks_up_every_title_once() {
    let (env, token) = signed_in("requests-many-titles").await;
    let requests: Vec<Value> = (1..=12)
        .map(|id| {
            merge(
                listed(id),
                json!({ "media": { "tmdbId": id, "status": 2 } }),
            )
        })
        .collect();
    env.seerr
        .set_request_list(request_page(json!(requests), 12));
    env.seerr.set_movie(movie(json!({})));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list" }),
    )
    .await;

    let output = structured(&result_of(&captured));
    for (index, id) in (1..=12).enumerate() {
        assert_eq!(
            get_calls(&env.seerr, &format!("/api/v1/movie/{id}")).len(),
            1
        );
        let request = &output["requests"][index];
        assert_eq!(request["requestId"], json!(id), "Seerr's order is kept");
        assert_eq!(request["title"], json!("Fight Club"));
    }
}

// ---------------------------------------------------------------------------
// get_media_requests: title lookups run five at a time
// ---------------------------------------------------------------------------

#[tokio::test]
async fn title_lookups_run_five_at_a_time() {
    let (env, token) = signed_in("requests-concurrency").await;
    env.seerr.set_details_delay(100);
    let requests: Vec<Value> = (1..=12)
        .map(|id| {
            merge(
                listed(id),
                json!({ "media": { "tmdbId": id, "status": 2 } }),
            )
        })
        .collect();
    env.seerr
        .set_request_list(request_page(json!(requests), 12));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list" }),
    )
    .await;

    assert_eq!(
        env.seerr.max_details_in_flight(),
        5,
        "never more than five detail calls in progress at once"
    );
    let output = structured(&result_of(&captured));
    assert_eq!(
        output["requests"].as_array().expect("requests").len(),
        12,
        "every request is still returned"
    );
    assert!(output.get("note").is_none(), "nothing was cut short");
}

// ---------------------------------------------------------------------------
// get_media_requests: a summary that read everything is complete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_summary_that_read_everything_is_complete() {
    let (env, token) = signed_in("requests-summary-complete").await;
    env.seerr
        .set_request_list(request_page(json!([listed(1), listed(2), listed(3)]), 3));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_requests",
        json!({ "action": "list", "summary": true }),
    )
    .await;

    let output = structured(&result_of(&captured));
    assert_eq!(output["total"], json!(3));
    assert_eq!(output["counted"], json!(3));
    assert_eq!(
        output["complete"],
        json!(true),
        "total equals what was read, so nothing is missing"
    );
}
