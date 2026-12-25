//! HTTP-level tests for the `search_media` tool: single search, batch and
//! dedupe modes. Every assertion goes through `/mcp` against the fake
//! Seerr, so each test pins down both the tool's output and what the app
//! actually sent to Seerr.

mod common;

use common::*;
use serde_json::{Value, json};

const MOVIE_ID: u64 = 550;
const SHOW_ID: u64 = 1399;
/// The requester's address inside `mediaInfo.requests`, which must never
/// reach the output at any level.
const REQUESTER_EMAIL: &str = "requester@example.com";

fn search_page(results: Value) -> Value {
    json!({ "page": 1, "totalPages": 1, "results": results })
}

/// One movie hit in a search page.
fn movie_hit(id: u64, title: &str, year: &str) -> Value {
    json!({
        "id": id,
        "mediaType": "movie",
        "title": title,
        "releaseDate": format!("{year}-03-14"),
    })
}

/// One TV hit in a search page.
fn tv_hit(id: u64, name: &str, year: &str) -> Value {
    json!({
        "id": id,
        "mediaType": "tv",
        "name": name,
        "firstAirDate": format!("{year}-03-14"),
    })
}

/// A movie's details, with the mediaInfo the test wants.
fn movie_details(id: u64, media_info: Value) -> Value {
    json!({
        "id": id,
        "title": "Fight Club",
        "releaseDate": "1999-10-15",
        "mediaInfo": media_info,
    })
}

/// A show's two seasons of episodes, with the mediaInfo the test wants.
fn show_details(media_info: Value) -> Value {
    show_with_seasons(
        json!([
            { "seasonNumber": 1, "episodeCount": 10 },
            { "seasonNumber": 2, "episodeCount": 10 },
        ]),
        media_info,
    )
}

/// A show's details with the given seasons, for season-list edge cases.
fn show_with_seasons(seasons: Value, media_info: Value) -> Value {
    json!({
        "id": SHOW_ID,
        "name": "Test Show",
        "firstAirDate": "2020-01-01",
        "seasons": seasons,
        "mediaInfo": media_info,
    })
}

/// Run dedupe mode over the given titles and return the structured output.
async fn dedupe(env: &Env, token: &str, titles: Value) -> Value {
    let captured = mcp_call_tool(
        &env.router,
        token,
        "search_media",
        json!({ "dedupeMode": true, "titles": titles }),
    )
    .await;
    let result = result_of(&captured);
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "the dedupe call itself works: {}",
        content_text(&result)
    );
    structured(&result)
}

/// Run dedupe mode over one title and return its single result.
async fn dedupe_one(env: &Env, token: &str, title: Value) -> Value {
    let output = dedupe(env, token, json!([title])).await;
    assert_eq!(output["summary"]["total"], json!(1));
    output["results"][0].clone()
}

/// The GET calls to one exact path, in order.
fn get_calls(seerr: &FakeSeerr, path: &str) -> Vec<ToolCall> {
    seerr
        .tool_calls()
        .into_iter()
        .filter(|call| call.method == "GET" && call.path == path)
        .collect()
}

/// The search calls, by their decoded `query` parameter, in order.
fn searched_queries(seerr: &FakeSeerr) -> Vec<String> {
    get_calls(seerr, "/api/v1/search")
        .iter()
        .map(|call| {
            query_params(&format!("http://fake/?{}", call.query))
                .into_iter()
                .find(|(name, _)| name == "query")
                .map(|(_, value)| value)
                .expect("every search carries its query")
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Single mode keeps its shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn single_mode_still_returns_its_page() {
    let (env, token) = signed_in("single-shape").await;
    env.seerr.set_search(search_page(json!([
        { "id": MOVIE_ID, "mediaType": "movie", "title": "Fight Club" },
    ])));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight Club", "page": 1 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        output.as_object().expect("an object").len(),
        3,
        "the single-mode fields, unchanged: {output}"
    );
    assert_eq!(output["page"], json!(1));
    assert_eq!(output["totalPages"], json!(1));
    assert_eq!(output["results"][0]["tmdbId"], json!(MOVIE_ID));
    assert_eq!(output["results"][0]["title"], json!("Fight Club"));
}

#[tokio::test]
async fn people_are_dropped_and_unreadable_entries_counted() {
    let (env, token) = signed_in("single-unreadable").await;
    env.seerr.set_search(search_page(json!([
        { "id": MOVIE_ID, "mediaType": "movie", "title": "Fight Club" },
        { "id": 9, "mediaType": "person", "name": "Brad Pitt" },
        { "mediaType": "movie", "title": "no id here" },
        { "id": SHOW_ID, "mediaType": "tv", "name": "Test Show" },
        { "id": 5, "mediaType": "person", "name": "Someone Else" },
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
    assert_eq!(results.len(), 2, "the people are dropped on purpose");
    assert_eq!(
        output["unreadable"],
        json!(1),
        "only the unreadable movie counts"
    );

    // With nothing unreadable, the count is left out.
    env.seerr.set_search(search_page(json!([
        { "id": MOVIE_ID, "mediaType": "movie", "title": "Fight Club" },
        { "id": 9, "mediaType": "person", "name": "Brad Pitt" },
    ])));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert!(
        output.get("unreadable").is_none(),
        "no unreadable entries, no count: {output}"
    );
}

#[tokio::test]
async fn an_answer_without_a_results_list_is_a_bad_response() {
    let (env, token) = signed_in("single-no-results").await;
    for answer in [
        json!({ "page": 1, "totalPages": 1 }),
        json!({ "results": null }),
        json!({ "results": "banana" }),
        json!([]),
    ] {
        env.seerr.set_search(answer.clone());
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "search_media",
            json!({ "query": "Fight Club" }),
        )
        .await;
        let result = result_of(&captured);
        assert_eq!(
            result["isError"],
            json!(true),
            "{answer} is not a search page"
        );
        assert!(
            content_text(&result).contains("doesn't understand"),
            "{answer}: {}",
            content_text(&result)
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Batch: order, partial failure, duplicates, the five-at-a-time peak
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_keeps_input_order_and_searches_duplicates_once() {
    let (env, token) = signed_in("batch-order").await;
    env.seerr.set_search(search_page(json!([movie_hit(
        MOVIE_ID,
        "Fight Club",
        "1999"
    ),])));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "queries": ["beta", "alpha", "beta", " gamma "] }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 4, "every input query gets an entry");
    let queries: Vec<&Value> = results.iter().map(|entry| &entry["query"]).collect();
    assert_eq!(
        queries,
        vec![
            &json!("beta"),
            &json!("alpha"),
            &json!("beta"),
            &json!(" gamma ")
        ],
        "the input order is kept, and the query is echoed as given"
    );
    for entry in results {
        assert_eq!(entry["results"][0]["tmdbId"], json!(MOVIE_ID));
        assert!(entry.get("error").is_none(), "every search worked");
    }
    assert_eq!(output["summary"]["total"], json!(4));
    assert_eq!(output["summary"]["succeeded"], json!(4));
    assert_eq!(output["summary"]["failed"], json!(0));

    let searched = searched_queries(&env.seerr);
    assert_eq!(
        searched,
        vec!["beta".to_owned(), "alpha".to_owned(), "gamma".to_owned()],
        "the distinct queries, in first-seen order, each searched once"
    );
}

#[tokio::test]
async fn batch_page_and_limit_apply_to_each_entry() {
    let (env, token) = signed_in("batch-page").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(1, "One", "2001"),
        movie_hit(2, "Two", "2002"),
        movie_hit(3, "Three", "2003"),
    ])));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "queries": ["a", "b"], "page": 2, "limit": 1 }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    for entry in results {
        assert_eq!(entry["results"].as_array().expect("results").len(), 1);
        assert_eq!(entry["page"], json!(1), "the answer's page, as today");
    }
    let calls = get_calls(&env.seerr, "/api/v1/search");
    assert_eq!(calls.len(), 2);
    for call in &calls {
        let pairs = query_params(&format!("http://fake/?{}", call.query));
        assert!(
            pairs.contains(&("page".to_owned(), "2".to_owned())),
            "the page reaches Seerr: {}",
            call.query
        );
    }
}

#[tokio::test]
async fn batch_one_failure_does_not_fail_the_rest() {
    let (env, token) = signed_in("batch-partial").await;
    env.seerr.set_search(search_page(json!([movie_hit(
        MOVIE_ID,
        "Fight Club",
        "1999"
    ),])));
    // An answer without a results list fails that one search, and only
    // that one.
    env.seerr
        .set_search_answer("broken", json!({ "page": 1, "totalPages": 1 }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "queries": ["Fight Club", "broken", "Fight Club"] }),
    )
    .await;
    let result = result_of(&captured);
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "the batch call itself succeeds"
    );
    let output = structured(&result);
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 3);
    assert!(results[0].get("error").is_none());
    let error = results[1]["error"].as_str().expect("the broken entry");
    assert!(
        error.contains("doesn't understand"),
        "Seerr's bad answer is passed on: {error}"
    );
    assert!(results[2].get("error").is_none());
    assert_eq!(output["summary"]["total"], json!(3));
    assert_eq!(output["summary"]["succeeded"], json!(2));
    assert_eq!(output["summary"]["failed"], json!(1));
}

#[tokio::test]
async fn batch_searches_at_most_five_at_a_time() {
    let (env, token) = signed_in("batch-concurrency").await;
    // A short delay, well under a second, so overlapping calls are visible
    // without slowing the test down. Off by default for every other test.
    env.seerr.set_search_delay(100);
    env.seerr.set_search(search_page(json!([])));
    let queries: Vec<Value> = (0..12).map(|i| json!(format!("q{i}"))).collect();

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "queries": queries }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["summary"]["succeeded"], json!(12));
    assert_eq!(
        env.seerr.max_searches_in_flight(),
        5,
        "never more than five searches at once"
    );
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 12);
    for (position, entry) in results.iter().enumerate() {
        assert_eq!(
            entry["query"],
            json!(format!("q{position}")),
            "the input order is kept"
        );
    }
}

// ---------------------------------------------------------------------------
// 3. Dedupe: the reason codes for a match
// ---------------------------------------------------------------------------

#[tokio::test]
async fn movie_reasons_follow_the_status() {
    let (env, token) = signed_in("dedupe-movie").await;
    env.seerr.set_search(search_page(json!([movie_hit(
        MOVIE_ID,
        "Fight Club",
        "1999"
    ),])));

    // Seerr's status code, the reason, whether it can be requested, and
    // the status the result reports.
    let cases: [(Value, &str, Option<bool>, &str); 8] = [
        (
            json!({ "status": 1 }),
            "AVAILABLE_FOR_REQUEST",
            Some(true),
            "not_requested",
        ),
        (
            json!({ "status": 7 }),
            "AVAILABLE_FOR_REQUEST",
            Some(true),
            "deleted",
        ),
        (
            json!({ "status": 5 }),
            "ALREADY_AVAILABLE",
            Some(false),
            "available",
        ),
        (
            json!({ "status": 2 }),
            "ALREADY_REQUESTED",
            Some(false),
            "pending",
        ),
        (
            json!({ "status": 3 }),
            "ALREADY_REQUESTED",
            Some(false),
            "processing",
        ),
        (
            json!({ "status": 4 }),
            "ALREADY_REQUESTED",
            Some(false),
            "partially_available",
        ),
        (
            json!({ "status": 6 }),
            "BLOCKLISTED",
            Some(false),
            "blocklisted",
        ),
        (json!({ "status": 99 }), "UNKNOWN", None, "unknown"),
    ];
    for (media_info, reason, can_request, status) in cases {
        env.seerr
            .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, media_info.clone()));
        env.seerr.clear_tool_calls();

        let output = dedupe(&env, &token, json!([{ "title": "Fight Club" }])).await;
        let label = media_info.to_string();
        let result = &output["results"][0];
        assert_eq!(result["reason"], json!(reason), "{label}");
        assert_eq!(result["canRequest"], json!(can_request), "{label}");
        assert_eq!(result["status"], json!(status), "{label}");
        assert_eq!(result["title"], json!("Fight Club"), "{label}");
        assert_eq!(result["tmdbId"], json!(MOVIE_ID), "{label}");
        assert_eq!(result["mediaType"], json!("movie"), "{label}");
        assert_eq!(result["matchedTitle"], json!("Fight Club"), "{label}");
        assert_eq!(result["year"], json!(1999), "{label}");
        assert!(result.get("error").is_none(), "{label}");

        let summary = &output["summary"];
        assert_eq!(summary["total"], json!(1), "{label}");
        match can_request {
            Some(true) => {
                assert_eq!(summary["canRequest"], json!(1), "{label}");
                assert_eq!(summary["cannotRequest"], json!(0), "{label}");
                assert_eq!(summary["unknown"], json!(0), "{label}");
            }
            Some(false) => {
                assert_eq!(summary["canRequest"], json!(0), "{label}");
                assert_eq!(summary["cannotRequest"], json!(1), "{label}");
                assert_eq!(summary["unknown"], json!(0), "{label}");
            }
            None => {
                assert_eq!(summary["canRequest"], json!(0), "{label}");
                assert_eq!(summary["cannotRequest"], json!(0), "{label}");
                assert_eq!(summary["unknown"], json!(1), "{label}");
            }
        }
        assert_eq!(
            get_calls(&env.seerr, &format!("/api/v1/movie/{MOVIE_ID}")).len(),
            1,
            "{label}: the chosen match gets one details call"
        );
    }
}

#[tokio::test]
async fn is4k_chooses_the_quality_status() {
    let (env, token) = signed_in("dedupe-4k").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        tv_hit(SHOW_ID, "Test Show", "2020"),
    ])));
    env.seerr.set_movie_for(
        MOVIE_ID,
        movie_details(MOVIE_ID, json!({ "status": 5, "status4k": 1 })),
    );
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "seasons": [
                { "seasonNumber": 1, "status": 5, "status4k": 1 },
            ],
        })),
    );

    // A movie that is available but never requested in 4K.
    let regular = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(regular["reason"], json!("ALREADY_AVAILABLE"));
    assert_eq!(regular["canRequest"], json!(false));
    let four_k = dedupe_one(&env, &token, json!({ "title": "Fight Club", "is4k": true })).await;
    assert_eq!(four_k["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(four_k["canRequest"], json!(true));

    // A blocklisted regular status blocks 4K too, as in request_media.
    env.seerr.set_movie_for(
        MOVIE_ID,
        movie_details(MOVIE_ID, json!({ "status": 6, "status4k": 1 })),
    );
    for is4k in [false, true] {
        let result = dedupe_one(&env, &token, json!({ "title": "Fight Club", "is4k": is4k })).await;
        assert_eq!(result["reason"], json!("BLOCKLISTED"), "is4k: {is4k}");
        assert_eq!(result["canRequest"], json!(false), "is4k: {is4k}");
    }

    // A season available in the regular quality can still be requested
    // in 4K.
    let regular = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1 }),
    )
    .await;
    assert_eq!(regular["reason"], json!("SEASON_AVAILABLE"));
    assert_eq!(regular["canRequest"], json!(false));
    let four_k = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1, "is4k": true }),
    )
    .await;
    assert_eq!(four_k["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(four_k["canRequest"], json!(true));
}

#[tokio::test]
async fn a_show_as_a_whole_uses_its_seasons() {
    let (env, token) = signed_in("dedupe-show").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));

    // Nobody requested the show: every season with episodes is left.
    env.seerr.set_tv_for(SHOW_ID, show_details(json!({})));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert_eq!(result["requestableSeasons"], json!([1, 2]));
    assert_eq!(result["status"], json!("not_requested"));

    // The whole show available: nothing to request.
    env.seerr
        .set_tv_for(SHOW_ID, show_details(json!({ "status": 5 })));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("ALREADY_AVAILABLE"));
    assert_eq!(result["canRequest"], json!(false));
    assert!(result.get("requestableSeasons").is_none());

    // Pending as a whole, but season 2 is free: the show can still be
    // requested, and says which seasons.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "status": 2,
            "seasons": [ { "seasonNumber": 1, "status": 5 } ],
        })),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert_eq!(result["requestableSeasons"], json!([2]));

    // Pending as a whole and every season covered: nothing is left.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "status": 2,
            "seasons": [
                { "seasonNumber": 1, "status": 5 },
                { "seasonNumber": 2, "status": 2 },
            ],
        })),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("ALREADY_REQUESTED"));
    assert_eq!(result["canRequest"], json!(false));

    // Partially available as a whole, nothing covered yet.
    env.seerr
        .set_tv_for(SHOW_ID, show_details(json!({ "status": 4 })));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert_eq!(result["requestableSeasons"], json!([1, 2]));

    // A deleted show can be requested again.
    env.seerr
        .set_tv_for(SHOW_ID, show_details(json!({ "status": 7 })));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));

    // An unknown status: never claim it can be requested.
    env.seerr
        .set_tv_for(SHOW_ID, show_details(json!({ "status": 99 })));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
    assert!(result.get("requestableSeasons").is_none());

    // Specials are never requestable.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([
                { "seasonNumber": 0, "episodeCount": 5 },
                { "seasonNumber": 1, "episodeCount": 10 },
            ]),
            json!({ "status": 2 }),
        ),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["requestableSeasons"], json!([1]));
}

#[tokio::test]
async fn season_reasons() {
    let (env, token) = signed_in("dedupe-season").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));
    let season_title = json!({ "title": "Test Show", "mediaType": "tv", "season": 1 });

    // A season the show doesn't have.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 2, "episodeCount": 10 }]),
            json!({}),
        ),
    );
    let missing = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1 }),
    )
    .await;
    assert_eq!(missing["reason"], json!("SEASON_NOT_FOUND"));
    assert_eq!(missing["canRequest"], json!(false));

    // Season 1 available.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "seasons": [ { "seasonNumber": 1, "status": 5 } ],
        })),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("SEASON_AVAILABLE"));
    assert_eq!(result["canRequest"], json!(false));

    // Season 1 pending: already requested.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "seasons": [ { "seasonNumber": 1, "status": 2 } ],
        })),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("SEASON_REQUESTED"));
    assert_eq!(result["canRequest"], json!(false));

    // Season 1 with no status of its own: free to request.
    env.seerr.set_tv_for(SHOW_ID, show_details(json!({})));
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));

    // An active request covers the season.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "requests": [
                { "is4k": false, "status": 2, "seasons": [ { "seasonNumber": 1 } ] },
            ],
        })),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("SEASON_REQUESTED"));
    assert_eq!(result["canRequest"], json!(false));

    // A declined request doesn't cover it.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "requests": [
                { "is4k": false, "status": 3, "seasons": [ { "seasonNumber": 1 } ] },
            ],
        })),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));

    // A 4K request doesn't cover the regular quality, and vice versa.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "requests": [
                { "is4k": true, "status": 2, "seasons": [ { "seasonNumber": 1 } ] },
            ],
        })),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    let four_k = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1, "is4k": true }),
    )
    .await;
    assert_eq!(four_k["reason"], json!("SEASON_REQUESTED"));
}

#[tokio::test]
async fn unreadable_media_info_never_claims_a_request() {
    let (env, token) = signed_in("dedupe-unreadable").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        tv_hit(SHOW_ID, "Test Show", "2020"),
    ])));

    // A mediaInfo that isn't a block Seerr shapes: unknown, never a claim.
    env.seerr
        .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, json!("banana")));
    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
    assert_eq!(result["status"], json!("unknown"));

    env.seerr.set_tv_for(SHOW_ID, show_details(json!(42)));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));

    // Even with a season: never claim it can be requested.
    let result = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1 }),
    )
    .await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));

    // A details answer without the id that was asked for is not that
    // title: an error, with no reason.
    for body in [
        json!({ "title": "Fight Club" }),
        json!({ "id": "550", "title": "Fight Club" }),
        json!({ "id": MOVIE_ID + 1, "title": "Fight Club" }),
    ] {
        env.seerr.force_movie_for(MOVIE_ID, 200, &body.to_string());
        let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
        assert_eq!(result["canRequest"], json!(null), "{body}");
        assert!(result.get("reason").is_none(), "an error has no reason");
        assert!(result.get("error").is_some(), "the answer is the error");
    }

    // The same in a batch: that title's error, and the rest still come
    // back.
    env.seerr
        .force_movie_for(MOVIE_ID, 200, r#"{ "title": "Fight Club" }"#);
    env.seerr.set_tv_for(SHOW_ID, show_details(json!({})));
    let output = dedupe(
        &env,
        &token,
        json!([
            { "title": "Fight Club" },
            { "title": "Test Show" },
        ]),
    )
    .await;
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    assert!(results[0].get("error").is_some());
    assert_eq!(results[1]["canRequest"], json!(true));
    assert_eq!(output["summary"]["unknown"], json!(1));
    assert_eq!(output["summary"]["canRequest"], json!(1));
    assert_eq!(output["summary"]["cannotRequest"], json!(0));
}

// ---------------------------------------------------------------------------
// 4. Dedupe: choosing a match without guessing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ambiguous_titles_are_not_chosen_until_the_year_resolves_them() {
    let (env, token) = signed_in("dedupe-ambiguous").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(550, "Fight Club", "1999"),
        movie_hit(603, "Fight Club", "1957"),
    ])));
    env.seerr.set_movie_for(603, movie_details(603, json!({})));

    // Two results with the same title: don't choose, list them.
    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(result["reason"], json!("AMBIGUOUS"));
    assert_eq!(result["canRequest"], json!(null));
    assert!(result.get("tmdbId").is_none(), "nothing is chosen");
    let candidates = result["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0]["tmdbId"], json!(550));
    assert_eq!(candidates[0]["mediaType"], json!("movie"));
    assert_eq!(candidates[0]["title"], json!("Fight Club"));
    assert_eq!(candidates[0]["year"], json!(1999));
    assert_eq!(candidates[1]["tmdbId"], json!(603));
    assert_eq!(candidates[1]["year"], json!(1957));
    assert!(
        get_calls(&env.seerr, "/api/v1/movie/550").is_empty()
            && get_calls(&env.seerr, "/api/v1/movie/603").is_empty(),
        "an ambiguous title gets no details call"
    );

    // The year resolves it.
    env.seerr.clear_tool_calls();
    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club", "year": 1957 })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert_eq!(result["tmdbId"], json!(603));
    assert_eq!(result["year"], json!(1957));
    assert_eq!(
        get_calls(&env.seerr, "/api/v1/movie/603").len(),
        1,
        "only the resolved match gets a details call"
    );
}

#[tokio::test]
async fn no_exact_match_offers_candidates_and_fetches_no_details() {
    let (env, token) = signed_in("dedupe-not-found").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        movie_hit(603, "Fight Clubber", "1957"),
    ])));

    // "Fights Club" matches nothing exactly: NOT_FOUND with the search
    // results of the right type as candidates, and no details call.
    let result = dedupe_one(&env, &token, json!({ "title": "Fights Club" })).await;
    assert_eq!(result["reason"], json!("NOT_FOUND"));
    assert_eq!(result["canRequest"], json!(null));
    let candidates = result["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 2, "the movies of the right type");
    assert_eq!(candidates[0]["tmdbId"], json!(MOVIE_ID));
    assert_eq!(candidates[1]["tmdbId"], json!(603));
    for call in env.seerr.tool_calls() {
        assert_eq!(call.path, "/api/v1/search", "no details call: {call:?}");
    }

    // A year with no match still offers the type's candidates.
    let result = dedupe_one(
        &env,
        &token,
        json!({ "title": "Fights Club", "year": 1980 }),
    )
    .await;
    assert_eq!(result["reason"], json!("NOT_FOUND"));
    assert_eq!(
        result["candidates"].as_array().expect("candidates").len(),
        2
    );

    // At most five candidates.
    env.seerr.set_search(search_page(json!([
        movie_hit(1, "Almost", "2001"),
        movie_hit(2, "Also", "2002"),
        movie_hit(3, "Any", "2003"),
        movie_hit(4, "All", "2004"),
        movie_hit(5, "Away", "2005"),
        movie_hit(6, "Else", "2006"),
    ])));
    let result = dedupe_one(&env, &token, json!({ "title": "Nothing" })).await;
    assert_eq!(result["reason"], json!("NOT_FOUND"));
    assert_eq!(
        result["candidates"].as_array().expect("candidates").len(),
        5,
        "at most five candidates"
    );
}

#[tokio::test]
async fn a_movie_and_a_show_with_the_same_name() {
    let (env, token) = signed_in("dedupe-same-name").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Same Name", "2000"),
        tv_hit(SHOW_ID, "Same Name", "2010"),
    ])));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, json!({})));
    env.seerr.set_tv_for(SHOW_ID, show_details(json!({})));

    // mediaType picks the one wanted.
    let movie = dedupe_one(
        &env,
        &token,
        json!({ "title": "Same Name", "mediaType": "movie" }),
    )
    .await;
    assert_eq!(movie["tmdbId"], json!(MOVIE_ID));
    assert_eq!(movie["mediaType"], json!("movie"));
    let show = dedupe_one(
        &env,
        &token,
        json!({ "title": "Same Name", "mediaType": "tv" }),
    )
    .await;
    assert_eq!(show["tmdbId"], json!(SHOW_ID));
    assert_eq!(show["mediaType"], json!("tv"));

    // Without a mediaType, both are exact matches: don't choose.
    let both = dedupe_one(&env, &token, json!({ "title": "Same Name" })).await;
    assert_eq!(both["reason"], json!("AMBIGUOUS"));
    assert_eq!(both["candidates"].as_array().expect("candidates").len(), 2);

    // A season means only TV matches count, so the show wins.
    let season = dedupe_one(&env, &token, json!({ "title": "Same Name", "season": 1 })).await;
    assert_eq!(season["tmdbId"], json!(SHOW_ID));
    assert_eq!(season["mediaType"], json!("tv"));

    // Punctuation and extra spaces don't stop a match.
    let loose = dedupe_one(
        &env,
        &token,
        json!({ "title": "  same   name!", "mediaType": "movie" }),
    )
    .await;
    assert_eq!(loose["tmdbId"], json!(MOVIE_ID));
}

// ---------------------------------------------------------------------------
// 5. Dedupe: five titles at a time, duplicates share their calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dedupe_fetches_at_most_five_titles_at_a_time() {
    let (env, token) = signed_in("dedupe-concurrency").await;
    // A short delay, well under a second, so overlapping calls are visible
    // without slowing the test down.
    env.seerr.set_search_delay(100);
    env.seerr.set_details_delay(100);
    let mut titles: Vec<Value> = Vec::new();
    for offset in 0..12u64 {
        env.seerr.set_search_answer(
            &format!("q{offset}"),
            search_page(json!([movie_hit(
                1000 + offset,
                &format!("q{offset}"),
                "2001"
            )])),
        );
        // Every match lands on a movie nobody requested.
        env.seerr
            .set_movie_for(1000 + offset, json!({ "title": "q", "mediaInfo": {} }));
        titles.push(json!({ "title": format!("q{offset}") }));
    }

    let output = dedupe(&env, &token, json!(titles)).await;
    assert_eq!(output["summary"]["canRequest"], json!(12));
    assert_eq!(
        env.seerr.max_searches_in_flight(),
        5,
        "never more than five searches at once"
    );
    assert_eq!(
        env.seerr.max_details_in_flight(),
        5,
        "never more than five details fetches at once"
    );
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 12);
    for (position, result) in results.iter().enumerate() {
        assert_eq!(result["title"], json!(format!("q{position}")));
        assert_eq!(result["tmdbId"], json!(1000 + position as u64));
    }
}

#[tokio::test]
async fn duplicates_share_their_calls() {
    let (env, token) = signed_in("dedupe-duplicates").await;
    env.seerr.set_search(search_page(json!([movie_hit(
        MOVIE_ID,
        "Fight Club",
        "1999"
    ),])));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, json!({ "status": 5 })));

    // The same title three times, once with different punctuation: one
    // search and one details call, three results in input order.
    let output = dedupe(
        &env,
        &token,
        json!([
            { "title": "Fight Club" },
            { "title": "fight  club!" },
            { "title": " Fight Club ", "mediaType": "movie" },
        ]),
    )
    .await;
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 3);
    for result in results {
        assert_eq!(result["reason"], json!("ALREADY_AVAILABLE"));
    }
    assert_eq!(output["summary"]["cannotRequest"], json!(3));
    assert_eq!(searched_queries(&env.seerr), vec!["Fight Club".to_owned()]);
    assert_eq!(
        get_calls(&env.seerr, &format!("/api/v1/movie/{MOVIE_ID}")).len(),
        1,
        "the match's details are fetched once"
    );
}

// ---------------------------------------------------------------------------
// 6. Language, GETs only, and the caller's cookie on every call
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_call_is_a_get_carrying_the_callers_cookie_and_language() {
    let (env, token) = signed_in("search-calls").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        tv_hit(SHOW_ID, "Test Show", "2020"),
    ])));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, json!({})));
    env.seerr.set_tv_for(SHOW_ID, show_details(json!({})));

    mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight Club", "language": "de" }),
    )
    .await;
    mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "queries": ["Test Show"], "language": "de" }),
    )
    .await;
    mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({
            "dedupeMode": true,
            "titles": [ { "title": "Fight Club" } ],
            "language": "de",
        }),
    )
    .await;

    let calls = env.seerr.tool_calls();
    assert!(calls.len() >= 4, "the three modes were served: {calls:?}");
    let cookie = session_cookie(&token);
    for call in &calls {
        assert_eq!(call.method, "GET", "search never writes: {call:?}");
        assert_ne!(call.path, "/api/v1/request", "search never requests");
        assert!(call.body.is_none(), "a GET carries no body");
        assert_eq!(
            call.cookie.as_deref(),
            Some(cookie.as_str()),
            "every call carries the caller's own session cookie"
        );
        let pairs = query_params(&format!("http://fake/?{}", call.query));
        assert!(
            pairs.contains(&("language".to_owned(), "de".to_owned())),
            "the language reaches every call: {}",
            call.query
        );
    }
}

// ---------------------------------------------------------------------------
// 7. The requester's email never appears, at any level
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_requesters_email_never_reaches_the_output() {
    let (env, token) = signed_in("dedupe-email").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        tv_hit(SHOW_ID, "Test Show", "2020"),
    ])));
    // A requester whose email is in the mediaInfo the decisions read.
    let request = json!({
        "is4k": false,
        "status": 2,
        "requestedBy": {
            "displayName": "Sam",
            "email": REQUESTER_EMAIL,
        },
        "seasons": [ { "seasonNumber": 1 } ],
    });
    env.seerr.set_movie_for(
        MOVIE_ID,
        movie_details(
            MOVIE_ID,
            json!({
                "status": 2,
                "requests": [request.clone()],
            }),
        ),
    );
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "status": 2,
            "requests": [request],
        })),
    );

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({
            "dedupeMode": true,
            "titles": [
                { "title": "Fight Club" },
                { "title": "Test Show" },
                { "title": "Test Show", "season": 1 },
            ],
        }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert!(
        !captured.body.contains(REQUESTER_EMAIL),
        "the requester's email leaked into the response: {}",
        captured.body
    );
    assert!(
        !output.to_string().contains("\"requests\""),
        "no requests block is output at all"
    );
    // The request still decides: the movie is already requested, and the
    // show's first season is covered.
    let results = output["results"].as_array().expect("results");
    assert_eq!(results[0]["reason"], json!("ALREADY_REQUESTED"));
    assert_eq!(results[1]["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(results[2]["reason"], json!("SEASON_REQUESTED"));
}

// ---------------------------------------------------------------------------
// 8. Bad input never calls Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_never_calls_seerr() {
    let (env, token) = signed_in("search-bad-input").await;

    struct Case {
        label: &'static str,
        arguments: Value,
        /// What the error shown to the user contains, when this server
        /// phrases it. Input the protocol layer rejects only has to error.
        expects: Option<&'static str>,
    }
    let many_queries: Vec<Value> = (0..21).map(|i| json!(format!("q{i}"))).collect();
    let many_titles: Vec<Value> = (0..21)
        .map(|i| json!({ "title": format!("t{i}") }))
        .collect();
    let cases = [
        Case {
            label: "nothing at all",
            arguments: json!({}),
            expects: Some("name one title with query, or a batch with queries"),
        },
        Case {
            label: "blank query",
            arguments: json!({ "query": "   " }),
            expects: Some("must not be empty"),
        },
        Case {
            label: "query and queries together",
            arguments: json!({ "query": "x", "queries": ["y"] }),
            expects: Some("not both"),
        },
        Case {
            label: "empty queries",
            arguments: json!({ "queries": [] }),
            expects: Some("queries must not be empty"),
        },
        Case {
            label: "blank query in a batch",
            arguments: json!({ "queries": ["x", "  "] }),
            expects: Some("blank text"),
        },
        Case {
            label: "more than 20 queries",
            arguments: json!({ "queries": many_queries }),
            expects: Some("more than 20"),
        },
        Case {
            label: "titles without dedupeMode",
            arguments: json!({ "titles": [ { "title": "Fight Club" } ] }),
            expects: Some("titles need dedupeMode: true"),
        },
        Case {
            label: "dedupeMode without titles",
            arguments: json!({ "dedupeMode": true }),
            expects: Some("dedupeMode needs titles"),
        },
        Case {
            label: "dedupeMode with query",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x" } ], "query": "y" }),
            expects: Some("not allowed"),
        },
        Case {
            label: "dedupeMode with queries",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x" } ], "queries": ["y"] }),
            expects: Some("not allowed"),
        },
        Case {
            label: "empty titles",
            arguments: json!({ "dedupeMode": true, "titles": [] }),
            expects: Some("titles must not be empty"),
        },
        Case {
            label: "more than 20 titles",
            arguments: json!({ "dedupeMode": true, "titles": many_titles }),
            expects: Some("more than 20"),
        },
        Case {
            label: "blank title",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "  " } ] }),
            expects: Some("blank text"),
        },
        Case {
            label: "zero season",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x", "season": 0 } ] }),
            expects: Some("positive"),
        },
        Case {
            label: "season on a movie",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x", "mediaType": "movie", "season": 1 } ] }),
            expects: Some("season is only for TV"),
        },
        Case {
            label: "limit with dedupeMode",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x" } ], "limit": 5 }),
            expects: Some("not allowed with dedupeMode"),
        },
        Case {
            label: "page with dedupeMode",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x" } ], "page": 1 }),
            expects: Some("not allowed with dedupeMode"),
        },
        Case {
            label: "unknown field",
            arguments: json!({ "query": "x", "userId": 1 }),
            expects: None,
        },
        Case {
            label: "unknown field in a title",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x", "userId": 1 } ] }),
            expects: None,
        },
        Case {
            label: "unknown media type in a title",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x", "mediaType": "book" } ] }),
            expects: None,
        },
        Case {
            label: "season as text",
            arguments: json!({ "dedupeMode": true, "titles": [ { "title": "x", "season": "one" } ] }),
            expects: None,
        },
        Case {
            label: "queries as text",
            arguments: json!({ "queries": "x" }),
            expects: None,
        },
    ];
    for case in cases {
        env.seerr.clear_tool_calls();
        let captured =
            mcp_call_tool(&env.router, &token, "search_media", case.arguments.clone()).await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        if let Some(expects) = case.expects {
            let error = content_text(&result);
            assert!(
                error.contains(expects),
                "{}: error was {error:?}",
                case.label
            );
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
// 9. Dedupe: unreadable search entries never hide behind a confident match
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unreadable_search_entries_block_a_confident_match() {
    let (env, token) = signed_in("dedupe-unreadable-match").await;
    // Seerr listed two Fight Clubs; the second carries a string id, so
    // the tool cannot read it. ADR 0010: the match is never chosen on
    // half a search page, and the dropped entry is counted.
    env.seerr.set_search(search_page(json!([
        { "id": MOVIE_ID, "mediaType": "movie", "title": "Fight Club", "releaseDate": "1999-03-14" },
        { "id": "603", "mediaType": "movie", "title": "Fight Club", "releaseDate": "1957-06-24" },
    ])));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, json!({})));

    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
    assert_eq!(result["unreadable"], json!(1));
    let candidates = result["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 1, "the readable match leads");
    assert_eq!(candidates[0]["tmdbId"], json!(MOVIE_ID));
    assert!(
        get_calls(&env.seerr, &format!("/api/v1/movie/{MOVIE_ID}")).is_empty(),
        "an uncertain title gets no details call"
    );
    assert_eq!(result["title"], json!("Fight Club"));
}

#[tokio::test]
async fn an_unreadable_entry_can_hide_the_only_match() {
    let (env, token) = signed_in("dedupe-unreadable-only").await;
    // The one entry that could be the title cannot be read; a different
    // title can. NOT_FOUND must not be confident while an entry is
    // unread.
    env.seerr.set_search(search_page(json!([
        { "id": "550", "mediaType": "movie", "title": "Fight Club" },
        movie_hit(603, "Fight Clubber", "1957"),
    ])));

    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
    assert_eq!(result["unreadable"], json!(1));
    assert!(result.get("tmdbId").is_none(), "nothing is chosen");
    let candidates = result["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["tmdbId"], json!(603), "the readable one");
}

#[tokio::test]
async fn ambiguous_stays_ambiguous_when_an_entry_is_unreadable() {
    let (env, token) = signed_in("dedupe-unreadable-ambiguous").await;
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        movie_hit(603, "Fight Club", "1957"),
        { "id": "700", "mediaType": "movie", "title": "Fight Club" },
    ])));

    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(result["reason"], json!("AMBIGUOUS"));
    assert_eq!(result["canRequest"], json!(null));
    assert_eq!(result["unreadable"], json!(1), "and the count says so");
    assert_eq!(
        result["candidates"].as_array().expect("candidates").len(),
        2,
        "the two readable exact matches"
    );
}

#[tokio::test]
async fn collections_and_people_are_dropped_not_counted() {
    let (env, token) = signed_in("dedupe-collections").await;
    // Seerr also returns "person" and "collection" entries. They are
    // dropped on purpose, in every mode, and never make a dedupe result
    // uncertain.
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        { "id": 9, "mediaType": "person", "name": "Brad Pitt" },
        { "id": 10, "mediaType": "collection", "name": "Some Collection" },
    ])));
    env.seerr
        .set_movie_for(MOVIE_ID, movie_details(MOVIE_ID, json!({})));

    let result = dedupe_one(&env, &token, json!({ "title": "Fight Club" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert!(result.get("unreadable").is_none());

    // Single mode counts only the odd movie or TV entries.
    env.seerr.set_search(search_page(json!([
        movie_hit(MOVIE_ID, "Fight Club", "1999"),
        { "id": 9, "mediaType": "person", "name": "Brad Pitt" },
        { "id": 10, "mediaType": "collection", "name": "Some Collection" },
        { "mediaType": "movie", "title": "no id here" },
    ])));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "query": "Fight Club" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["unreadable"], json!(1));

    // Batch mode too: the entry's page carries the count.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "search_media",
        json!({ "queries": ["Fight Club"] }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["results"][0]["unreadable"], json!(1));
}

// ---------------------------------------------------------------------------
// 10. Dedupe: unreadable seasons and coverage claim nothing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unreadable_season_status_is_unknown_not_free() {
    let (env, token) = signed_in("dedupe-season-unknown").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));
    // Seerr's code 1 already means not requested, so an unknown code
    // here means the status couldn't be read.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "seasons": [ { "seasonNumber": 1, "status": 99 } ],
        })),
    );
    let result = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1 }),
    )
    .await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));

    // A status that can't be read at all is the same.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "seasons": [ { "seasonNumber": 1, "status": "banana" } ],
        })),
    );
    let result = dedupe_one(
        &env,
        &token,
        json!({ "title": "Test Show", "mediaType": "tv", "season": 1 }),
    )
    .await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
}

#[tokio::test]
async fn a_missing_season_is_only_not_found_from_a_whole_list() {
    let (env, token) = signed_in("dedupe-season-list").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));
    let season_title = json!({ "title": "Test Show", "mediaType": "tv", "season": 1 });

    // The season list missing, not a list, or with a dropped entry: the
    // season might be on the show, so nothing is claimed.
    let cases: [(Value, &str); 3] = [
        (
            json!([{ "seasonNumber": 2, "episodeCount": 10 }]),
            "SEASON_NOT_FOUND",
        ),
        (json!("banana"), "UNKNOWN"),
        (
            json!([{ "seasonNumber": 2, "episodeCount": 10 }, 42]),
            "UNKNOWN",
        ),
    ];
    for (seasons, expected) in cases {
        env.seerr
            .set_tv_for(SHOW_ID, show_with_seasons(seasons.clone(), json!({})));
        let result = dedupe_one(&env, &token, season_title.clone()).await;
        assert_eq!(result["reason"], json!(expected), "seasons: {seasons}");
        let expected_can_request = if expected == "SEASON_NOT_FOUND" {
            json!(false)
        } else {
            json!(null)
        };
        assert_eq!(
            result["canRequest"], expected_can_request,
            "seasons: {seasons}"
        );
    }

    // The list missing altogether is the same as not a list.
    env.seerr.set_tv_for(
        SHOW_ID,
        json!({
            "id": SHOW_ID,
            "name": "Test Show",
            "mediaInfo": {},
        }),
    );
    let result = dedupe_one(&env, &token, season_title).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
}

#[tokio::test]
async fn dropped_media_info_entries_make_the_season_unknown() {
    let (env, token) = signed_in("dedupe-season-loss").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
            json!({}),
        ),
    );
    let season_title = json!({ "title": "Test Show", "mediaType": "tv", "season": 1 });

    // A dropped entry in mediaInfo.seasons: a hidden status could cover
    // the season, or show it available.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
            json!({ "seasons": [ 42 ] }),
        ),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));

    // A dropped entry in mediaInfo.requests: a hidden request could
    // cover the season.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
            json!({ "requests": [ "garbage" ] }),
        ),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));

    // A request whose own seasons couldn't be read.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
            json!({
                "requests": [
                    { "is4k": false, "status": 2, "seasons": [ { "noNumber": 1 } ] },
                ],
            }),
        ),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));

    // What can be read wins: an available season stays available, and a
    // covering request stays a request, even beside garbage.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
            json!({
                "seasons": [ { "seasonNumber": 1, "status": 5 } ],
                "requests": [ "garbage" ],
            }),
        ),
    );
    let result = dedupe_one(&env, &token, season_title.clone()).await;
    assert_eq!(result["reason"], json!("SEASON_AVAILABLE"));
    assert_eq!(result["canRequest"], json!(false));

    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([{ "seasonNumber": 1, "episodeCount": 10 }]),
            json!({
                "requests": [
                    { "is4k": false, "status": 2, "seasons": [ { "seasonNumber": 1 } ] },
                    "garbage",
                ],
            }),
        ),
    );
    let result = dedupe_one(&env, &token, season_title).await;
    assert_eq!(result["reason"], json!("SEASON_REQUESTED"));
    assert_eq!(result["canRequest"], json!(false));
}

#[tokio::test]
async fn a_whole_show_says_what_it_could_not_work_out() {
    let (env, token) = signed_in("dedupe-show-loss").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));

    // One season covered, one season's status hidden by a dropped
    // entry: nothing is known requestable, so the show is unknown, and
    // says which season it couldn't work out.
    env.seerr.set_tv_for(
        SHOW_ID,
        json!({
            "id": SHOW_ID,
            "name": "Test Show",
            "firstAirDate": "2020-01-01",
            "seasons": [
                { "seasonNumber": 1, "episodeCount": 10 },
                { "seasonNumber": 2, "episodeCount": 10 },
            ],
            "mediaInfo": { "seasons": [ { "seasonNumber": 1, "status": 5 }, 42 ] },
        }),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
    assert_eq!(result["unknownSeasons"], json!([2]));

    // One season with a readable episode count is requestable; one with
    // a count that can't be read is listed as unknown beside it.
    env.seerr.set_tv_for(
        SHOW_ID,
        json!({
            "id": SHOW_ID,
            "name": "Test Show",
            "firstAirDate": "2020-01-01",
            "seasons": [
                { "seasonNumber": 1, "episodeCount": null },
                { "seasonNumber": 2, "episodeCount": 10 },
            ],
        }),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert_eq!(result["requestableSeasons"], json!([2]));
    assert_eq!(result["unknownSeasons"], json!([1]));

    // A count that is garbage reads the same as null.
    env.seerr.set_tv_for(
        SHOW_ID,
        json!({
            "id": SHOW_ID,
            "name": "Test Show",
            "firstAirDate": "2020-01-01",
            "seasons": [
                { "seasonNumber": 1, "episodeCount": "ten" },
            ],
        }),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("UNKNOWN"));
    assert_eq!(result["canRequest"], json!(null));
    assert_eq!(result["unknownSeasons"], json!([1]));
}

#[tokio::test]
async fn a_show_with_nothing_to_request_says_so() {
    let (env, token) = signed_in("dedupe-nothing").await;
    env.seerr
        .set_search(search_page(json!([tv_hit(SHOW_ID, "Test Show", "2020"),])));

    // No seasons at all: there is nothing to request, and the tool says
    // so instead of claiming the show can be requested.
    env.seerr
        .set_tv_for(SHOW_ID, show_with_seasons(json!([]), json!({})));
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("NOTHING_TO_REQUEST"));
    assert_eq!(result["canRequest"], json!(false));

    // The same show through request_media requests nothing either: the
    // two tools agree, which is what the shared coverage rule is for.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "request_media",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "seasons": "all" }),
    )
    .await;
    let request_output = structured(&result_of(&captured));
    assert_eq!(
        request_output["requested"],
        json!(false),
        "request_media requests nothing from a show with no seasons"
    );

    // Only specials: the same, specials are never requestable.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_with_seasons(
            json!([ { "seasonNumber": 0, "episodeCount": 5 } ]),
            json!({}),
        ),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("NOTHING_TO_REQUEST"));
    assert_eq!(result["canRequest"], json!(false));

    // Regular seasons with episodes, all covered, nothing requested as
    // a whole: already requested.
    env.seerr.set_tv_for(
        SHOW_ID,
        show_details(json!({
            "seasons": [
                { "seasonNumber": 1, "status": 5 },
                { "seasonNumber": 2, "status": 5 },
            ],
        })),
    );
    let result = dedupe_one(&env, &token, json!({ "title": "Test Show" })).await;
    assert_eq!(result["reason"], json!("ALREADY_REQUESTED"));
    assert_eq!(result["canRequest"], json!(false));
}

// ---------------------------------------------------------------------------
// 11. Dedupe: titles made only of punctuation, and accents
// ---------------------------------------------------------------------------

#[tokio::test]
async fn punctuation_only_titles_match_only_themselves() {
    let (env, token) = signed_in("dedupe-punctuation").await;
    // The input is "!!!" and the search result is titled "???". They
    // are different titles, even though both normalize to nothing.
    env.seerr.set_search(search_page(json!([
        { "id": 1, "mediaType": "movie", "title": "???" },
    ])));
    env.seerr.set_movie_for(1, movie_details(1, json!({})));

    let result = dedupe_one(&env, &token, json!({ "title": "!!!" })).await;
    assert_eq!(result["reason"], json!("NOT_FOUND"));
    assert_eq!(result["canRequest"], json!(null));
    assert!(
        result.get("tmdbId").is_none(),
        "a different title was chosen: {result}"
    );

    // "$" matches "$", and nothing else.
    env.seerr.set_search(search_page(json!([
        { "id": 2, "mediaType": "movie", "title": "$" },
    ])));
    env.seerr
        .set_movie_for(2, movie_details(2, json!({ "status": 5 })));
    let result = dedupe_one(&env, &token, json!({ "title": "$" })).await;
    assert_eq!(result["reason"], json!("ALREADY_AVAILABLE"));
    assert_eq!(result["canRequest"], json!(false));
    assert_eq!(result["tmdbId"], json!(2));

    // And "!!!" still doesn't match "$".
    let result = dedupe_one(&env, &token, json!({ "title": "!!!" })).await;
    assert_eq!(result["reason"], json!("NOT_FOUND"));
}

#[tokio::test]
async fn different_punctuation_only_titles_get_their_own_searches() {
    let (env, token) = signed_in("dedupe-punctuation-searches").await;
    env.seerr.set_search(search_page(json!([])));

    dedupe(
        &env,
        &token,
        json!([
            { "title": "!!!" },
            { "title": "??" },
        ]),
    )
    .await;

    let searched = searched_queries(&env.seerr);
    // Their keys differ, so each gets its own search; they are not
    // silently merged into one.
    assert_eq!(
        searched,
        vec!["!!!".to_owned(), "??".to_owned()],
        "one search per distinct punctuation-only title: {searched:?}"
    );
}

#[tokio::test]
async fn accents_match_in_one_unicode_form_but_stay_different() {
    let (env, token) = signed_in("dedupe-accents").await;
    // The result title uses the precomposed é (U+00E9); the input uses
    // the decomposed e + combining acute (U+0065 U+0301). Same title,
    // same look.
    env.seerr.set_search(search_page(json!([
        { "id": 1, "mediaType": "movie", "title": "Caf\u{e9}x" },
    ])));
    env.seerr.set_movie_for(1, movie_details(1, json!({})));

    let result = dedupe_one(&env, &token, json!({ "title": "Cafe\u{0301}x" })).await;
    assert_eq!(result["reason"], json!("AVAILABLE_FOR_REQUEST"));
    assert_eq!(result["canRequest"], json!(true));
    assert_eq!(result["tmdbId"], json!(1));

    // Accents are not stripped: "Cafe" and "Café" stay different.
    let result = dedupe_one(&env, &token, json!({ "title": "Cafex" })).await;
    assert_eq!(result["reason"], json!("NOT_FOUND"));
    assert_eq!(result["canRequest"], json!(null));
}

#[tokio::test]
async fn non_latin_titles_match_ignoring_case() {
    let (env, token) = signed_in("dedupe-non-latin").await;
    env.seerr.set_search(search_page(json!([
        { "id": 1, "mediaType": "movie", "title": "Тёмный рыцарь" },
        { "id": 2, "mediaType": "movie", "title": "君の名前" },
    ])));
    env.seerr.set_movie_for(1, movie_details(1, json!({})));
    env.seerr.set_movie_for(2, movie_details(2, json!({})));

    let cyrillic = dedupe_one(&env, &token, json!({ "title": "тёмный рыцарь" })).await;
    assert_eq!(cyrillic["tmdbId"], json!(1), "{cyrillic}");
    let cjk = dedupe_one(&env, &token, json!({ "title": "君の名前" })).await;
    assert_eq!(cjk["tmdbId"], json!(2), "{cjk}");
}
