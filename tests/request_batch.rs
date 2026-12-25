//! Integration tests for the batch form of `request_media`. Every test
//! counts the recorded POSTs and checks their exact bodies, because a wrong
//! or repeated POST is the worst possible bug here.

mod common;

use common::*;
use serde_json::{Value, json};

const MOVIE_ID: u64 = 550;
const SHOW_ID: u64 = 1399;

/// A movie details answer for one id.
fn movie_json(id: u64, media_info: Value) -> Value {
    json!({
        "id": id,
        "title": format!("Movie {id}"),
        "releaseDate": "1999-10-15",
        "mediaInfo": media_info,
    })
}

/// A show details answer for one id, with one season of `episodes`
/// episodes.
fn show_json(id: u64, episodes: u32, media_info: Value) -> Value {
    json!({
        "id": id,
        "name": format!("Show {id}"),
        "firstAirDate": "2011-04-17",
        "seasons": [{ "seasonNumber": 1, "episodeCount": episodes }],
        "mediaInfo": media_info,
    })
}

/// A show details answer for one id, with the given season entries.
fn show_with_seasons(id: u64, seasons: Value, media_info: Value) -> Value {
    json!({
        "id": id,
        "name": format!("Show {id}"),
        "firstAirDate": "2011-04-17",
        "seasons": seasons,
        "mediaInfo": media_info,
    })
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

/// The summary's counts must add up to the total, `wouldRequest` counted
/// when it is there.
fn assert_summary_adds_up(summary: &Value) {
    let total = summary["total"].as_u64().expect("total");
    let mut sum = 0;
    for key in ["requested", "skipped", "failed", "unclear", "notAttempted"] {
        sum += summary[key]
            .as_u64()
            .unwrap_or_else(|| panic!("summary is missing {key}: {summary}"));
    }
    if let Some(would) = summary.get("wouldRequest") {
        sum += would.as_u64().expect("wouldRequest is a number");
    }
    assert_eq!(sum, total, "the summary does not add up: {summary}");
}

// ---------------------------------------------------------------------------
// 1. Mixed movies and shows post in input order, exactly once each
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mixed_items_post_in_order_exactly_once() {
    let (env, token) = signed_in("batch-order").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr
        .set_movie_for(551, movie_json(551, json!({ "status": 1 })));
    env.seerr
        .set_tv_for(SHOW_ID, show_json(SHOW_ID, 10, json!({})));
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" },
            { "mediaType": "movie", "mediaId": 551, "is4k": true },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 3, "exactly three POSTs, no repeats");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": false })
    );
    assert_eq!(
        posted_body(&posts[1]),
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "is4k": false, "seasons": [1] })
    );
    assert_eq!(
        posted_body(&posts[2]),
        json!({ "mediaType": "movie", "mediaId": 551, "is4k": true })
    );
    for post in &posts {
        assert_eq!(
            post.cookie.as_deref(),
            Some(session_cookie(&token).as_str()),
            "the POSTs carry the caller's own session cookie"
        );
    }

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["tmdbId"], json!(MOVIE_ID));
    assert_eq!(results[1]["tmdbId"], json!(SHOW_ID));
    assert_eq!(results[2]["tmdbId"], json!(551));
    for result in results {
        assert_eq!(result["requested"], json!(true));
    }
    assert_eq!(
        output["summary"],
        json!({
            "total": 3, "requested": 3, "skipped": 0, "failed": 0,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 2. A dry run posts nothing, and shows what would be requested
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dry_run_posts_nothing_and_shows_the_plan() {
    let (env, token) = signed_in("batch-dry").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr
        .set_tv_for(SHOW_ID, show_json(SHOW_ID, 10, json!({})));
    // Would succeed if a POST ever leaked through.
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" },
        ], "dryRun": true }),
    )
    .await;

    assert!(
        request_posts(&env.seerr).is_empty(),
        "the dry run reached /request"
    );
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(false));
    assert_eq!(
        results[0]["reason"],
        json!("Dry run: nothing was requested")
    );
    assert_eq!(results[1]["requested"], json!(false));
    assert_eq!(
        results[1]["reason"],
        json!("Dry run: nothing was requested. This would request 10 episodes")
    );
    assert_eq!(
        output["summary"],
        json!({
            "total": 2, "requested": 0, "skipped": 0, "failed": 0,
            "unclear": 0, "notAttempted": 0, "wouldRequest": 2,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 3. Confirmation covers the whole call, movies included
// ---------------------------------------------------------------------------

/// Three shows of 10 episodes each plus one movie: 30 episodes over the
/// whole call, so nothing posts until the user confirms.
#[tokio::test]
async fn three_shows_over_the_total_need_confirmation_and_post_nothing() {
    let (env, token) = signed_in("batch-confirm").await;
    env.seerr.set_tv_for(101, show_json(101, 10, json!({})));
    env.seerr.set_tv_for(102, show_json(102, 10, json!({})));
    env.seerr.set_tv_for(103, show_json(103, 10, json!({})));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    let items = json!({ "items": [
        { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
        { "mediaType": "tv", "mediaId": 102, "seasons": "all" },
        { "mediaType": "tv", "mediaId": 103, "seasons": "all" },
        { "mediaType": "movie", "mediaId": MOVIE_ID },
    ] });

    // Unconfirmed: nothing posts, not even for the movie.
    let captured = mcp_call_tool(&env.router, &token, "request_media", items.clone()).await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["needsConfirmation"], json!(true));
    let reason = output["reason"].as_str().expect("reason");
    assert!(
        reason.contains("30"),
        "the reason gives the total: {reason}"
    );
    assert!(
        request_posts(&env.seerr).is_empty(),
        "an unconfirmed batch posted something"
    );
    assert_eq!(
        output["summary"],
        json!({
            "total": 4, "requested": 0, "skipped": 0, "failed": 0,
            "unclear": 0, "notAttempted": 0, "wouldRequest": 4,
        })
    );
    assert_summary_adds_up(&output["summary"]);

    // Confirmed: everything posts, in input order, exactly once.
    let mut confirmed = items.clone();
    confirmed["confirmed"] = json!(true);
    let captured = mcp_call_tool(&env.router, &token, "request_media", confirmed).await;
    let output = structured(&result_of(&captured));
    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 4, "confirmed: four POSTs, no repeats");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "tv", "mediaId": 101, "is4k": false, "seasons": [1] })
    );
    assert_eq!(
        posted_body(&posts[1]),
        json!({ "mediaType": "tv", "mediaId": 102, "is4k": false, "seasons": [1] })
    );
    assert_eq!(
        posted_body(&posts[2]),
        json!({ "mediaType": "tv", "mediaId": 103, "is4k": false, "seasons": [1] })
    );
    assert_eq!(
        posted_body(&posts[3]),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": false })
    );
    assert_eq!(output.get("needsConfirmation"), None);
    assert_eq!(
        output["summary"],
        json!({
            "total": 4, "requested": 4, "skipped": 0, "failed": 0,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 4. One covered item is skipped while the others go through
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_covered_item_is_skipped_while_others_post() {
    let (env, token) = signed_in("batch-covered").await;
    // Show 101: season 1 is already pending, so there is nothing to ask for.
    env.seerr.set_tv_for(
        101,
        show_json(
            101,
            10,
            json!({ "seasons": [{ "seasonNumber": 1, "status": 2 }] }),
        ),
    );
    env.seerr.set_tv_for(102, show_json(102, 10, json!({})));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
            { "mediaType": "tv", "mediaId": 102, "seasons": "all" },
            { "mediaType": "movie", "mediaId": MOVIE_ID },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 2, "the covered show posts nothing");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "tv", "mediaId": 102, "is4k": false, "seasons": [1] })
    );
    assert_eq!(
        posted_body(&posts[1]),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": false })
    );

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(false));
    assert!(
        results[0]["reason"]
            .as_str()
            .expect("reason")
            .contains("already requested"),
        "{}",
        results[0]
    );
    assert_eq!(results[1]["requested"], json!(true));
    assert_eq!(results[2]["requested"], json!(true));
    assert_eq!(
        output["summary"],
        json!({
            "total": 3, "requested": 2, "skipped": 1, "failed": 0,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 5. A failed lookup never posts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_failed_lookup_is_never_posted() {
    let (env, token) = signed_in("batch-lookup-fail").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    // A 404 is Seerr's own answer, so the read is not retried.
    env.seerr
        .force_movie_for(551, 404, r#"{"error":"not found"}"#);
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "movie", "mediaId": 551 },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1, "only the found movie posts");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": false })
    );

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(true));
    assert_eq!(results[1]["requested"], json!(false));
    assert!(
        results[1]["error"]
            .as_str()
            .expect("error")
            .contains("couldn't find"),
        "{}",
        results[1]
    );
    assert_eq!(
        output["summary"],
        json!({
            "total": 2, "requested": 1, "skipped": 0, "failed": 1,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 6. Answers in the middle of a batch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_refusal_in_the_middle_does_not_stop_the_batch() {
    let (env, token) = signed_in("batch-403").await;
    env.seerr
        .set_movie_for(1, movie_json(1, json!({ "status": 1 })));
    env.seerr
        .set_movie_for(2, movie_json(2, json!({ "status": 1 })));
    env.seerr
        .set_movie_for(3, movie_json(3, json!({ "status": 1 })));
    env.seerr.queue_request(vec![
        (403, r#"{"message":"You have reached your request quota"}"#),
        (201, r#"{"id": 2}"#),
        (201, r#"{"id": 3}"#),
    ]);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": 1 },
            { "mediaType": "movie", "mediaId": 2 },
            { "mediaType": "movie", "mediaId": 3 },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 3, "the refusal does not stop the batch");
    assert_eq!(posted_body(&posts[0])["mediaId"], json!(1));
    assert_eq!(posted_body(&posts[1])["mediaId"], json!(2));
    assert_eq!(posted_body(&posts[2])["mediaId"], json!(3));

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(false));
    assert!(
        results[0]["error"]
            .as_str()
            .expect("error")
            .contains("request quota"),
        "Seerr's refusal is passed on: {}",
        results[0]
    );
    assert_eq!(results[1]["requested"], json!(true));
    assert_eq!(results[2]["requested"], json!(true));
    assert_eq!(
        output["summary"],
        json!({
            "total": 3, "requested": 2, "skipped": 0, "failed": 1,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

#[tokio::test]
async fn a_500_in_the_middle_is_unclear_posted_once_and_continues() {
    let (env, token) = signed_in("batch-500").await;
    env.seerr
        .set_movie_for(1, movie_json(1, json!({ "status": 1 })));
    env.seerr
        .set_movie_for(2, movie_json(2, json!({ "status": 1 })));
    env.seerr
        .set_movie_for(3, movie_json(3, json!({ "status": 1 })));
    env.seerr.queue_request(vec![
        (201, r#"{"id": 1}"#),
        (500, r#"{"message":"boom"}"#),
        (201, r#"{"id": 3}"#),
    ]);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": 1 },
            { "mediaType": "movie", "mediaId": 2 },
            { "mediaType": "movie", "mediaId": 3 },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 3, "the 500 is not retried and does not stop");
    assert_eq!(posted_body(&posts[1])["mediaId"], json!(2));

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(true));
    assert_eq!(
        results[1]["requested"],
        json!(Value::Null),
        "unclear is null, not false"
    );
    assert!(
        results[1]["error"]
            .as_str()
            .expect("error")
            .contains("may still have gone through"),
        "{}",
        results[1]
    );
    assert_eq!(results[2]["requested"], json!(true));
    assert_eq!(
        output["summary"],
        json!({
            "total": 3, "requested": 2, "skipped": 0, "failed": 0,
            "unclear": 1, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

#[tokio::test]
async fn a_dropped_connection_on_the_second_post_stops_the_batch() {
    let (env, token) = signed_in("batch-drop").await;
    for id in [1, 2, 3, 4] {
        env.seerr
            .set_movie_for(id, movie_json(id, json!({ "status": 1 })));
    }
    env.seerr.set_request(json!({ "id": 1 }));
    env.seerr.drop_request_on_call(2);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": 1 },
            { "mediaType": "movie", "mediaId": 2 },
            { "mediaType": "movie", "mediaId": 3 },
            { "mediaType": "movie", "mediaId": 4 },
        ] }),
    )
    .await;

    // Both POSTs reached Seerr: the first answered, the second was
    // recorded and then dropped. Nothing after it.
    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 2, "the batch stopped after the dropped POST");

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(true));
    assert_eq!(results[1]["requested"], json!(Value::Null));
    assert!(
        results[1]["error"]
            .as_str()
            .expect("error")
            .contains("may still have gone through"),
        "{}",
        results[1]
    );
    assert_eq!(results[2]["requested"], json!(false));
    assert_eq!(results[2]["notAttempted"], json!(true));
    assert_eq!(results[3]["notAttempted"], json!(true));
    assert_eq!(
        output["summary"],
        json!({
            "total": 4, "requested": 1, "skipped": 0, "failed": 0,
            "unclear": 1, "notAttempted": 2,
        })
    );
    assert_summary_adds_up(&output["summary"]);
    let note = output["note"].as_object().expect("note");
    assert!(
        note["message"]
            .as_str()
            .expect("message")
            .contains("notAttempted"),
        "the note says the notAttempted titles were not requested"
    );
}

// ---------------------------------------------------------------------------
// 7. Planning runs at most five lookups at a time
// ---------------------------------------------------------------------------

#[tokio::test]
async fn planning_runs_at_most_five_lookups_at_a_time() {
    let (env, token) = signed_in("batch-inflight").await;
    for id in 1..=7 {
        env.seerr
            .set_movie_for(id, movie_json(id, json!({ "status": 1 })));
    }
    env.seerr.set_details_delay(150);
    env.seerr.set_request(json!({ "id": 1 }));

    let items: Vec<Value> = (1..=7)
        .map(|id| json!({ "mediaType": "movie", "mediaId": id }))
        .collect();
    mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": items }),
    )
    .await;

    let peak = env.seerr.max_details_in_flight();
    assert!(
        (1..=5).contains(&peak),
        "at most five lookups at once, but {peak} were in flight"
    );
    assert_eq!(request_posts(&env.seerr).len(), 7, "all seven post");
}

// ---------------------------------------------------------------------------
// 8. Bad input makes zero calls to Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_makes_zero_calls() {
    let (env, token) = signed_in("batch-bad-input").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    let movie = json!({ "mediaType": "movie", "mediaId": MOVIE_ID });
    let show = json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" });
    let mut oversized = Vec::new();
    for id in 1..=21 {
        oversized.push(json!({ "mediaType": "movie", "mediaId": id }));
    }

    struct Case {
        label: &'static str,
        arguments: Value,
    }
    let cases = [
        Case {
            label: "neither form",
            arguments: json!({}),
        },
        Case {
            label: "both forms",
            arguments: json!({
                "mediaType": "movie", "mediaId": MOVIE_ID,
                "items": [movie],
            }),
        },
        Case {
            label: "mediaType without mediaId",
            arguments: json!({ "mediaType": "movie" }),
        },
        Case {
            label: "mediaId without mediaType",
            arguments: json!({ "mediaId": MOVIE_ID }),
        },
        Case {
            label: "seasons next to items",
            arguments: json!({
                "items": [movie], "seasons": "all",
            }),
        },
        Case {
            label: "is4k next to items",
            arguments: json!({
                "items": [movie], "is4k": true,
            }),
        },
        Case {
            label: "mediaId 0 for one title",
            arguments: json!({
                "mediaType": "movie", "mediaId": 0,
            }),
        },
        Case {
            label: "mediaId 0 in items",
            arguments: json!({
                "items": [movie, { "mediaType": "movie", "mediaId": 0 }],
            }),
        },
        Case {
            label: "unknown field for one title",
            arguments: json!({
                "mediaType": "movie", "mediaId": MOVIE_ID, "userId": 1,
            }),
        },
        Case {
            label: "unknown field in an item",
            arguments: json!({
                "items": [{ "mediaType": "movie", "mediaId": MOVIE_ID, "serverId": 1 }],
            }),
        },
        Case {
            label: "empty items",
            arguments: json!({ "items": [] }),
        },
        Case {
            label: "oversized items",
            arguments: json!({ "items": oversized }),
        },
        Case {
            label: "duplicate items",
            arguments: json!({
                "items": [movie, movie],
            }),
        },
        Case {
            label: "movie with seasons in items",
            arguments: json!({
                "items": [{ "mediaType": "movie", "mediaId": MOVIE_ID, "seasons": [1] }],
            }),
        },
        Case {
            label: "TV without seasons in items",
            arguments: json!({
                "items": [{ "mediaType": "tv", "mediaId": SHOW_ID }],
            }),
        },
        Case {
            label: "empty seasons list in items",
            arguments: json!({
                "items": [{ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": [] }],
            }),
        },
        Case {
            label: "a seasons word other than all",
            arguments: json!({
                "items": [{ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "everything" }],
            }),
        },
    ];

    for case in cases {
        env.seerr.clear_tool_calls();
        let captured =
            mcp_call_tool(&env.router, &token, "request_media", case.arguments.clone()).await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        assert!(
            env.seerr.tool_calls().is_empty(),
            "{}: called Seerr with {:?}",
            case.label,
            env.seerr.tool_calls()
        );
    }

    // The duplicate error tells the caller to combine the seasons.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [show, show] }),
    )
    .await;
    let error = content_text(&result_of(&captured));
    assert!(
        error.contains("combine"),
        "the duplicate error says to combine: {error}"
    );
    assert!(env.seerr.tool_calls().is_empty());
}

// ---------------------------------------------------------------------------
// 9. The same title at two qualities is not a duplicate
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_same_title_at_two_qualities_is_allowed() {
    let (env, token) = signed_in("batch-two-qualities").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": true },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 2);
    assert_eq!(posted_body(&posts[0])["is4k"], json!(false));
    assert_eq!(posted_body(&posts[1])["is4k"], json!(true));
}

// ---------------------------------------------------------------------------
// 10. Two users' cookies are kept apart
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_users_cookies_are_kept_apart() {
    let env = Env::new().await;
    let token_a = sign_in(&env, &env.router, "cookies-a").await;
    let token_b = sign_in(&env, &env.router, "cookies-b").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr
        .set_movie_for(551, movie_json(551, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    mcp_call_tool(
        &env.router,
        &token_a,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "movie", "mediaId": 551 },
        ] }),
    )
    .await;
    mcp_call_tool(
        &env.router,
        &token_b,
        "request_media",
        json!({ "items": [{ "mediaType": "movie", "mediaId": MOVIE_ID }] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 3, "both users' batches posted");
    for post in &posts[..2] {
        assert_eq!(
            post.cookie.as_deref(),
            Some(session_cookie(&token_a).as_str()),
            "the first user's POSTs carry their own cookie"
        );
    }
    assert_eq!(
        posts[2].cookie.as_deref(),
        Some(session_cookie(&token_b).as_str()),
        "the second user's POST carries their own cookie"
    );
    assert_ne!(
        session_cookie(&token_a),
        session_cookie(&token_b),
        "the two users hold different sessions"
    );
}

// ---------------------------------------------------------------------------
// 11. An email display name is hidden in both forms
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_email_display_name_is_hidden_in_both_forms() {
    let (env, token) = signed_in("batch-email").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    // Seerr's displayName can fall back to the email address.
    env.seerr.set_request(json!({
        "id": 5,
        "status": 1,
        "requestedBy": { "displayName": "sam@example.com", "email": "sam@example.com" },
    }));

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
        "the single form posted once"
    );
    let output = structured(&result_of(&captured));
    assert_eq!(output["requestedBy"], json!("Unknown user"));
    assert!(
        !captured.body.contains("sam@example.com"),
        "no email appears anywhere in the response"
    );

    env.seerr.clear_tool_calls();
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [{ "mediaType": "movie", "mediaId": MOVIE_ID }] }),
    )
    .await;
    assert_eq!(
        request_posts(&env.seerr).len(),
        1,
        "the batch form posted once"
    );
    let output = structured(&result_of(&captured));
    assert_eq!(output["results"][0]["requestedBy"], json!("Unknown user"));
    assert!(
        !captured.body.contains("sam@example.com"),
        "no email appears anywhere in the batch response"
    );
}

// ---------------------------------------------------------------------------
// 12. The summary always adds up
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_summary_always_adds_up() {
    let (env, token) = signed_in("batch-summary").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_tv_for(101, show_json(101, 30, json!({})));
    env.seerr.set_tv_for(102, show_json(102, 10, json!({})));
    env.seerr
        .force_movie_for(551, 404, r#"{"error":"not found"}"#);
    env.seerr.set_request(json!({ "id": 1 }));

    // A dry run over a mix that includes a failure and a big show: the
    // movie and the show would be requested, the failed lookup is not.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
            { "mediaType": "movie", "mediaId": 551 },
        ], "dryRun": true }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["summary"]["wouldRequest"], json!(2));
    assert_summary_adds_up(&output["summary"]);
    assert_eq!(request_posts(&env.seerr).len(), 0);

    // An unconfirmed batch over the same mix: nothing posts, and the same
    // two titles would be requested once the user confirms.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
            { "mediaType": "movie", "mediaId": 551 },
        ] }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["needsConfirmation"], json!(true));
    assert_eq!(output["summary"]["wouldRequest"], json!(2));
    assert_summary_adds_up(&output["summary"]);
    assert_eq!(request_posts(&env.seerr).len(), 0);

    // A confirmed batch that drops on the second POST.
    env.seerr.clear_tool_calls();
    env.seerr.drop_request_on_call(2);
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "tv", "mediaId": 102, "seasons": "all" },
            { "mediaType": "movie", "mediaId": 551 },
        ], "confirmed": true }),
    )
    .await;
    let output = structured(&result_of(&captured));
    // The drop lands on the show's POST: the movie posted, the show is
    // unclear, and the movie with the failed lookup was never posted.
    assert_eq!(request_posts(&env.seerr).len(), 2);
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 13. An unreadable episode count is not a zero (items 1-3 apply to both
//     forms, so these cover the single-title form as well as batches)
// ---------------------------------------------------------------------------

/// One readable season of 10 episodes and one season whose count Seerr
/// made unreadable: the known total is 10, but the real total may be
/// higher, so the call needs confirmation whatever the known total is.
#[tokio::test]
async fn an_unreadable_episode_count_needs_confirmation_even_under_the_total() {
    let (env, token) = signed_in("confirm-unknown-single").await;
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            SHOW_ID,
            json!([
                { "seasonNumber": 1, "episodeCount": 10 },
                { "seasonNumber": 2, "episodeCount": "lots" },
            ]),
            json!({}),
        ),
    );
    env.seerr.set_request(json!({ "id": 1 }));

    // Unconfirmed: nothing posts, whatever the known total.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    assert!(request_posts(&env.seerr).is_empty());
    let output = structured(&result_of(&captured));
    assert_eq!(output["needsConfirmation"], json!(true));
    assert_eq!(output["episodes"], json!(Value::Null));
    let reason = output["reason"].as_str().expect("reason");
    assert!(reason.contains("10"), "the known total: {reason}");
    assert!(
        reason.contains("1 seasons have an unknown episode count"),
        "the unknown count: {reason}"
    );
    assert!(reason.contains("may be higher"), "{reason}");

    // Confirmed: both seasons post, the unreadable one included.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({
            "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all", "confirmed": true,
        }),
    )
    .await;
    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1, "exactly one POST");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "is4k": false, "seasons": [1, 2] })
    );
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(true));
    assert_eq!(output["episodes"], json!(Value::Null));
}

/// The same rule over a batch: one unknown count asks for confirmation
/// for the whole call, movies included.
#[tokio::test]
async fn a_batch_with_an_unreadable_count_needs_confirmation_and_posts_nothing() {
    let (env, token) = signed_in("confirm-unknown-batch").await;
    env.seerr.set_tv_for(
        101,
        show_with_seasons(
            101,
            json!([
                { "seasonNumber": 1, "episodeCount": 10 },
                { "seasonNumber": 2, "episodeCount": null },
            ]),
            json!({}),
        ),
    );
    env.seerr.set_tv_for(102, show_json(102, 10, json!({})));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    let items = json!({ "items": [
        { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
        { "mediaType": "tv", "mediaId": 102, "seasons": "all" },
        { "mediaType": "movie", "mediaId": MOVIE_ID },
    ] });

    // The known total is 20, under the limit, but one season's count is
    // unreadable: nothing posts until the user confirms.
    let captured = mcp_call_tool(&env.router, &token, "request_media", items.clone()).await;
    assert!(request_posts(&env.seerr).is_empty());
    let output = structured(&result_of(&captured));
    assert_eq!(output["needsConfirmation"], json!(true));
    let reason = output["reason"].as_str().expect("reason");
    assert!(reason.contains("20"), "the known total: {reason}");
    assert!(
        reason.contains("1 seasons have an unknown episode count"),
        "{reason}"
    );
    assert_eq!(output["summary"]["wouldRequest"], json!(3));
    assert_summary_adds_up(&output["summary"]);

    // Confirmed: everything posts, in input order, exactly once.
    let mut confirmed = items.clone();
    confirmed["confirmed"] = json!(true);
    let captured = mcp_call_tool(&env.router, &token, "request_media", confirmed).await;
    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 3);
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "tv", "mediaId": 101, "is4k": false, "seasons": [1, 2] })
    );
    assert_eq!(
        posted_body(&posts[1]),
        json!({ "mediaType": "tv", "mediaId": 102, "is4k": false, "seasons": [1] })
    );
    assert_eq!(posted_body(&posts[2])["mediaId"], json!(MOVIE_ID));
    let output = structured(&result_of(&captured));
    assert_eq!(
        output["summary"],
        json!({
            "total": 3, "requested": 3, "skipped": 0, "failed": 0,
            "unclear": 0, "notAttempted": 0,
        })
    );
}

/// "all" leaves out only a real 0: a season whose count is unreadable
/// stays a candidate.
#[tokio::test]
async fn only_a_real_zero_is_left_out_of_all() {
    let (env, token) = signed_in("zero-vs-unknown").await;
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            SHOW_ID,
            json!([
                { "seasonNumber": 1, "episodeCount": 0 },
                { "seasonNumber": 2, "episodeCount": "lots" },
            ]),
            json!({}),
        ),
    );
    env.seerr.set_request(json!({ "id": 1 }));

    mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({
            "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all", "confirmed": true,
        }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posted_body(&posts[0])["seasons"],
        json!([2]),
        "the real 0 is left out, the unreadable count is not"
    );
}

/// The dry-run wording is as honest as the confirmation wording: an
/// unreadable count never becomes "0 episodes".
#[tokio::test]
async fn dry_run_wording_is_honest_about_unreadable_counts() {
    let (env, token) = signed_in("dry-unknown").await;
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            SHOW_ID,
            json!([
                { "seasonNumber": 1, "episodeCount": 10 },
                { "seasonNumber": 2, "episodeCount": "lots" },
            ]),
            json!({}),
        ),
    );
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    // The single form.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all", "dryRun": true }),
    )
    .await;
    assert!(request_posts(&env.seerr).is_empty());
    let output = structured(&result_of(&captured));
    assert_eq!(output.get("needsConfirmation"), None);
    assert_eq!(output["episodes"], json!(Value::Null));
    assert_eq!(
        output["reason"],
        json!(
            "Dry run: nothing was requested. This would request at least 10 episodes, \
                and 1 seasons have an unknown episode count, so the real total may be higher"
        )
    );

    // The batch form: the same wording per item, and no confirmation.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" },
            { "mediaType": "movie", "mediaId": MOVIE_ID },
        ], "dryRun": true }),
    )
    .await;
    assert!(request_posts(&env.seerr).is_empty());
    let output = structured(&result_of(&captured));
    assert_eq!(output.get("needsConfirmation"), None);
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["episodes"], json!(Value::Null));
    assert_eq!(
        results[0]["reason"],
        json!(
            "Dry run: nothing was requested. This would request at least 10 episodes, \
                and 1 seasons have an unknown episode count, so the real total may be higher"
        )
    );
    assert_eq!(
        results[1]["reason"],
        json!("Dry run: nothing was requested")
    );
    assert_eq!(output["summary"]["wouldRequest"], json!(2));
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 14. The details answer must be the title that was asked for (item 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_answer_that_is_not_the_asked_title_never_posts() {
    let (env, token) = signed_in("wrong-id").await;
    env.seerr.set_request(json!({ "id": 1 }));

    struct Case {
        label: &'static str,
        arguments: Value,
        /// How the fake Seerr answers the one lookup the call makes.
        answer: (u64, u16, &'static str),
    }
    let cases = [
        Case {
            label: "a movie answer with another movie's id",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
            answer: (MOVIE_ID, 200, r#"{"id": 999, "title": "Another movie"}"#),
        },
        Case {
            label: "a movie answer without an id",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
            answer: (MOVIE_ID, 200, r#"{"title": "Fight Club"}"#),
        },
        Case {
            label: "a movie answer with a string id",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
            answer: (MOVIE_ID, 200, r#"{"id": "550", "title": "Fight Club"}"#),
        },
        Case {
            label: "a TV answer with another show's id",
            arguments: json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
            answer: (
                SHOW_ID,
                200,
                r#"{"id": 999, "name": "Another show", "seasons": []}"#,
            ),
        },
        Case {
            label: "a TV answer without an id",
            arguments: json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
            answer: (SHOW_ID, 200, r#"{"name": "Show", "seasons": []}"#),
        },
    ];

    for case in cases {
        env.seerr.clear_tool_calls();
        env.seerr
            .force_movie_for(case.answer.0, case.answer.1, case.answer.2);
        env.seerr
            .force_tv_for(case.answer.0, case.answer.1, case.answer.2);
        let captured =
            mcp_call_tool(&env.router, &token, "request_media", case.arguments.clone()).await;

        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        let calls = env.seerr.tool_calls();
        assert_eq!(
            calls.len(),
            1,
            "{}: exactly the one lookup, no POST: {:?}",
            case.label,
            calls
        );
        assert_eq!(calls[0].method, "GET");
        assert!(request_posts(&env.seerr).is_empty(), "{}", case.label);
    }
}

/// In a batch, a title whose answer is not the asked title fails on its
/// own; the rest still plan and post, and the failed title is never
/// posted.
#[tokio::test]
async fn a_batch_item_with_a_wrong_id_fails_on_its_own() {
    let (env, token) = signed_in("wrong-id-batch").await;
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    // The answer for 551 carries another title's id.
    env.seerr
        .force_movie_for(551, 200, r#"{"id": 999, "title": "Another movie"}"#);
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": MOVIE_ID },
            { "mediaType": "movie", "mediaId": 551 },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 1, "only the matching title posts");
    assert_eq!(
        posted_body(&posts[0]),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "is4k": false })
    );

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(true));
    assert_eq!(results[1]["requested"], json!(false));
    assert!(
        results[1]["error"].is_string(),
        "the wrong id is an error: {}",
        results[1]
    );
    assert_eq!(results[1].get("notAttempted"), None);
    assert_eq!(
        output["summary"],
        json!({
            "total": 2, "requested": 1, "skipped": 0, "failed": 1,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 15. Unreadable seasons in the details answer (item 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_tv_answer_whose_seasons_are_not_a_list_fails_the_lookup() {
    let (env, token) = signed_in("seasons-not-a-list").await;
    env.seerr.set_request(json!({ "id": 1 }));

    struct Case {
        label: &'static str,
        /// The body for `GET /tv/{id}`, with the matching id but no
        /// readable seasons list.
        body: &'static str,
    }
    let cases = [
        Case {
            label: "seasons missing",
            body: r#"{"id": 1399, "name": "Show"}"#,
        },
        Case {
            label: "seasons null",
            body: r#"{"id": 1399, "name": "Show", "seasons": null}"#,
        },
        Case {
            label: "seasons not a list",
            body: r#"{"id": 1399, "name": "Show", "seasons": "lots"}"#,
        },
    ];

    for case in cases {
        env.seerr.clear_tool_calls();
        env.seerr.force_tv_for(SHOW_ID, 200, case.body);

        // The single form fails the call.
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "request_media",
            json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
        )
        .await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        assert!(request_posts(&env.seerr).is_empty(), "{}", case.label);

        // In a batch, the title fails on its own and nothing posts for it.
        env.seerr.clear_tool_calls();
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "request_media",
            json!({ "items": [
                { "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" },
            ] }),
        )
        .await;
        let output = structured(&result_of(&captured));
        let results = output["results"].as_array().expect("results");
        assert_eq!(results[0]["requested"], json!(false), "{}", case.label);
        assert!(
            results[0]["error"].is_string(),
            "{}: {}",
            case.label,
            results[0]
        );
        assert!(request_posts(&env.seerr).is_empty(), "{}", case.label);
    }
}

/// A season named by number that isn't among the readable ones: the error
/// says it couldn't be found because some of the show's seasons couldn't
/// be read.
#[tokio::test]
async fn a_named_season_among_unreadable_ones_says_it_could_not_be_found() {
    let (env, token) = signed_in("named-unreadable").await;
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            SHOW_ID,
            json!([
                { "seasonNumber": 1, "episodeCount": 10 },
                { "seasonNumber": "two", "episodeCount": 10 },
            ]),
            json!({}),
        ),
    );
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": [1, 7] }),
    )
    .await;

    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    let error = content_text(&result);
    assert!(error.contains('7'), "{error}");
    assert!(
        error.contains("couldn't be read"),
        "the error names the unreadable seasons: {error}"
    );
    assert!(request_posts(&env.seerr).is_empty());
}

/// "all" goes ahead with the readable seasons, and the output counts the
/// unreadable entries; with none, the field stays out.
#[tokio::test]
async fn all_goes_ahead_with_readable_seasons_and_counts_the_unreadable() {
    let (env, token) = signed_in("unreadable-seasons-count").await;
    env.seerr.set_tv_for(
        101,
        show_with_seasons(
            101,
            json!([
                { "seasonNumber": 1, "episodeCount": 10 },
                { "episodeCount": 5 },
                null,
            ]),
            json!({}),
        ),
    );
    // A show without unreadable entries: the field stays out.
    env.seerr.set_tv_for(102, show_json(102, 10, json!({})));
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
            { "mediaType": "tv", "mediaId": 102, "seasons": "all" },
        ] }),
    )
    .await;

    let posts = request_posts(&env.seerr);
    assert_eq!(posts.len(), 2, "both shows post");
    assert_eq!(
        posted_body(&posts[0])["seasons"],
        json!([1]),
        "only the readable season is requested"
    );
    assert_eq!(posted_body(&posts[1])["seasons"], json!([1]),);

    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(
        results[0]["unreadableSeasons"],
        json!(2),
        "the two unreadable entries are counted"
    );
    assert_eq!(
        results[1].get("unreadableSeasons"),
        None,
        "left out when zero"
    );
    assert_eq!(
        output["summary"],
        json!({
            "total": 2, "requested": 2, "skipped": 0, "failed": 0,
            "unclear": 0, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

/// "all" with nothing to request while some seasons couldn't be read: the
/// reason must not claim every season is covered or that there are none.
#[tokio::test]
async fn all_with_nothing_to_request_and_unreadable_seasons_says_so() {
    let (env, token) = signed_in("nothing-readable").await;
    // Only unreadable entries, plus a covered readable season: nothing is
    // left to request, but the unreadable ones hide what else there is.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            SHOW_ID,
            json!([
                { "seasonNumber": 1, "episodeCount": 10 },
                { "episodeCount": 5 },
            ]),
            json!({ "seasons": [{ "seasonNumber": 1, "status": 2 }] }),
        ),
    );
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;

    assert!(request_posts(&env.seerr).is_empty());
    let output = structured(&result_of(&captured));
    assert_eq!(output["requested"], json!(false));
    let reason = output["reason"].as_str().expect("reason");
    assert!(reason.contains("couldn't be read"), "{reason}");
    assert!(
        !reason.contains("Every season"),
        "it must not claim every season is covered: {reason}"
    );
    assert!(
        !reason.contains("no seasons"),
        "it must not claim there are none: {reason}"
    );
    assert_eq!(output["unreadableSeasons"], json!(1));
}

// ---------------------------------------------------------------------------
// 16. After an early stop, only titles that would have been posted are
//     notAttempted (item 5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn after_an_early_stop_only_unposted_titles_are_not_attempted() {
    let (env, token) = signed_in("stop-kinds").await;
    for id in [1, 2, 3] {
        env.seerr
            .set_movie_for(id, movie_json(id, json!({ "status": 1 })));
    }
    // A show whose only season is already pending: nothing to request.
    env.seerr.set_tv_for(
        101,
        show_json(
            101,
            10,
            json!({ "seasons": [{ "seasonNumber": 1, "status": 2 }] }),
        ),
    );
    // Movie 4's lookup fails.
    env.seerr
        .force_movie_for(4, 404, r#"{"error":"not found"}"#);
    env.seerr.set_request(json!({ "id": 1 }));
    env.seerr.drop_request_on_call(2);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": 1 },
            { "mediaType": "movie", "mediaId": 2 },
            { "mediaType": "movie", "mediaId": 3 },
            { "mediaType": "movie", "mediaId": 4 },
            { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
        ] }),
    )
    .await;

    // Movie 1 posted; movie 2's POST was recorded and then dropped.
    assert_eq!(
        request_posts(&env.seerr).len(),
        2,
        "the batch stopped early"
    );
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");

    assert_eq!(results[0]["requested"], json!(true));
    assert_eq!(results[1]["requested"], json!(Value::Null));
    // Movie 3 would have been posted: notAttempted.
    assert_eq!(results[2]["requested"], json!(false));
    assert_eq!(results[2]["notAttempted"], json!(true));
    // The failed lookup counts as failed, not notAttempted.
    assert_eq!(results[3]["requested"], json!(false));
    assert!(results[3]["error"].is_string(), "{}", results[3]);
    assert_eq!(results[3].get("notAttempted"), None);
    // The covered show counts as skipped, not notAttempted.
    assert_eq!(results[4]["requested"], json!(false));
    assert!(
        results[4]["reason"].is_string(),
        "the covered show keeps its reason: {}",
        results[4]
    );
    assert_eq!(results[4].get("notAttempted"), None);

    assert_eq!(
        output["summary"],
        json!({
            "total": 5, "requested": 1, "skipped": 1, "failed": 1,
            "unclear": 1, "notAttempted": 1,
        })
    );
    assert_summary_adds_up(&output["summary"]);
    let note = output["note"].as_object().expect("note");
    assert!(
        note["message"]
            .as_str()
            .expect("message")
            .contains("notAttempted"),
        "a title was left unposted, so the note stands"
    );

    // With no title left that would have been posted, there is no note:
    // the drop lands on the second POST, and only a failed lookup follows.
    // A fresh environment, because the fake counts POST calls across the
    // whole server.
    let (env2, token2) = signed_in("stop-kinds-2").await;
    for id in [1, 2] {
        env2.seerr
            .set_movie_for(id, movie_json(id, json!({ "status": 1 })));
    }
    env2.seerr
        .force_movie_for(4, 404, r#"{"error":"not found"}"#);
    env2.seerr.set_request(json!({ "id": 1 }));
    env2.seerr.drop_request_on_call(2);

    let captured = mcp_call_tool(
        &env2.router,
        &token2,
        "request_media",
        json!({ "items": [
            { "mediaType": "movie", "mediaId": 1 },
            { "mediaType": "movie", "mediaId": 2 },
            { "mediaType": "movie", "mediaId": 4 },
        ] }),
    )
    .await;

    assert_eq!(request_posts(&env2.seerr).len(), 2);
    let output = structured(&result_of(&captured));
    assert_eq!(output.get("note"), None, "no title was left unposted");
    assert_eq!(
        output["summary"],
        json!({
            "total": 3, "requested": 1, "skipped": 0, "failed": 1,
            "unclear": 1, "notAttempted": 0,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}

// ---------------------------------------------------------------------------
// 17. A dry run counts a covered show as skipped, not wouldRequest (item 6)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_dry_run_counts_a_covered_show_as_skipped() {
    let (env, token) = signed_in("dry-covered").await;
    // Show 101: season 1 is already pending, so there is nothing to ask
    // for. The movie would be requested.
    env.seerr.set_tv_for(
        101,
        show_json(
            101,
            10,
            json!({ "seasons": [{ "seasonNumber": 1, "status": 2 }] }),
        ),
    );
    env.seerr
        .set_movie_for(MOVIE_ID, movie_json(MOVIE_ID, json!({ "status": 1 })));
    env.seerr.set_request(json!({ "id": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "items": [
            { "mediaType": "tv", "mediaId": 101, "seasons": "all" },
            { "mediaType": "movie", "mediaId": MOVIE_ID },
        ], "dryRun": true }),
    )
    .await;

    assert!(request_posts(&env.seerr).is_empty());
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["requested"], json!(false));
    assert!(
        results[0]["reason"]
            .as_str()
            .expect("reason")
            .contains("already requested"),
        "{}",
        results[0]
    );
    assert_eq!(
        output["summary"],
        json!({
            "total": 2, "requested": 0, "skipped": 1, "failed": 0,
            "unclear": 0, "notAttempted": 0, "wouldRequest": 1,
        })
    );
    assert_summary_adds_up(&output["summary"]);
}
