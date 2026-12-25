//! HTTP-level tests for the `get_media_details` tool. Every assertion goes
//! through `/mcp` against the fake Seerr, so each test pins down both the
//! tool's output and what the app actually sent to Seerr. The fake Seerr
//! answers `GET /movie/{id}` and `GET /tv/{id}` from one configured answer
//! each, whatever the id.

mod common;

use common::*;
use serde_json::{Value, json};

const MOVIE_ID: u64 = 550;
const SHOW_ID: u64 = 1399;
/// The requester's address inside `mediaInfo.requests`, which must never
/// reach the output at any level.
const REQUESTER_EMAIL: &str = "requester@example.com";

/// A movie with enough of Seerr's shape to fill every field.
fn movie() -> Value {
    json!({
        "id": MOVIE_ID,
        "title": "Fight Club",
        "originalTitle": "Fight Club",
        "originalLanguage": "en",
        "overview": "A ticking bomb of a movie.",
        "releaseDate": "1999-10-15",
        "status": "Released",
        "tagline": "Mischief. Mayhem. Soap.",
        "runtime": 139,
        "voteAverage": 8.4,
        "imdbId": "tt0137523",
        "externalIds": { "imdbId": "tt0137523", "tvdbId": 723817 },
        "genres": [
            { "id": 18, "name": "Drama" },
            { "id": 53, "name": "Thriller" },
        ],
        "keywords": [ { "id": 818, "name": "based on a novel" } ],
        "credits": {
            "cast": [
                { "name": "Jordan Lee", "character": "The Narrator" },
                { "name": "Casey Morgan", "character": "The Driver" },
            ],
            "crew": [
                { "name": "Chris Writer", "job": "Writer" },
                { "name": "Alex Director", "job": "Director" },
            ],
        },
        "mediaInfo": {
            "status": 5,
            "status4k": 2,
            "requests": [
                {
                    "is4k": false,
                    "status": 2,
                    "requestedBy": {
                        "displayName": "Sam",
                        "email": REQUESTER_EMAIL,
                    },
                    "seasons": [],
                },
            ],
        },
    })
}

/// A show with enough of Seerr's shape to fill every field.
fn show() -> Value {
    json!({
        "id": SHOW_ID,
        "name": "Game of Thrones",
        "originalName": "Game of Thrones",
        "originalLanguage": "en",
        "overview": "Nine noble families fight for control.",
        "firstAirDate": "2011-04-17",
        "status": "Returning Series",
        "tagline": "Winter is coming.",
        "voteAverage": 8.5,
        "numberOfSeasons": 2,
        "numberOfEpisodes": 20,
        "externalIds": { "imdbId": "tt0944947", "tvdbId": 1213617 },
        "genres": [ { "id": 10765, "name": "Sci-Fi & Fantasy" } ],
        "keywords": [ { "id": 362298, "name": "dragon" } ],
        "networks": [ { "id": 3186, "name": "HBO" } ],
        "createdBy": [ { "id": 9801, "name": "Alex Director" } ],
        "credits": {
            "cast": [ { "name": "Jordan Lee", "character": "The Queen" } ],
            "crew": [],
        },
        "seasons": [
            {
                "seasonNumber": 1,
                "name": "Season 1",
                "episodeCount": 10,
                "airDate": "2011-04-17",
            },
            {
                "seasonNumber": 2,
                "name": "Season 2",
                "episodeCount": 10,
                "airDate": "2012-04-01",
            },
        ],
        "mediaInfo": {
            "status": 5,
            "status4k": 1,
            "seasons": [ { "seasonNumber": 1, "status": 5, "status4k": 1 } ],
            "requests": [
                {
                    "is4k": false,
                    "status": 2,
                    "requestedBy": {
                        "displayName": "Sam",
                        "email": REQUESTER_EMAIL,
                    },
                    "seasons": [ { "seasonNumber": 1 } ],
                },
            ],
        },
    })
}

/// An object's keys, sorted, so a test can pin the exact field set.
fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}
// ---------------------------------------------------------------------------
// 1. The three levels, for a movie and a show
// ---------------------------------------------------------------------------

#[tokio::test]
async fn movie_levels_carry_the_documented_fields() {
    let (env, token) = signed_in("levels-movie").await;
    env.seerr.set_movie(movie());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "basic" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        keys(&output),
        ["mediaType", "status", "status4k", "title", "tmdbId", "year"],
        "basic fields only, plus the always fields"
    );
    assert_eq!(output["mediaType"], json!("movie"));
    assert_eq!(output["tmdbId"], json!(MOVIE_ID));
    assert_eq!(output["title"], json!("Fight Club"));
    assert_eq!(output["year"], json!(1999));
    // The availability status comes from mediaInfo, not the release text.
    assert_eq!(output["status"], json!("available"));
    assert_eq!(output["status4k"], json!("pending"));

    env.seerr.clear_tool_calls();
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        keys(&output),
        [
            "genres",
            "mediaType",
            "overview",
            "rating",
            "releaseDate",
            "releaseStatus",
            "runtime",
            "status",
            "status4k",
            "title",
            "tmdbId",
            "year",
        ],
        "the default level is standard"
    );
    assert_eq!(output["overview"], json!("A ticking bomb of a movie."));
    assert_eq!(output["genres"], json!(["Drama", "Thriller"]));
    assert_eq!(output["releaseDate"], json!("1999-10-15"));
    // The top-level status is release text, kept apart from `status`.
    assert_eq!(output["releaseStatus"], json!("Released"));
    assert_eq!(output["rating"], json!(8.4));
    assert_eq!(output["runtime"], json!(139));
    assert!(
        output.get("numberOfSeasons").is_none(),
        "season counts don't apply to a movie"
    );

    env.seerr.clear_tool_calls();
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "full" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        keys(&output),
        [
            "cast",
            "directors",
            "genres",
            "imdbId",
            "keywords",
            "mediaType",
            "originalLanguage",
            "originalTitle",
            "overview",
            "rating",
            "releaseDate",
            "releaseStatus",
            "runtime",
            "status",
            "status4k",
            "tagline",
            "title",
            "tmdbId",
            "year",
        ],
        "full fields, minus the TV-only ones"
    );
    assert_eq!(output["originalTitle"], json!("Fight Club"));
    assert_eq!(output["originalLanguage"], json!("en"));
    assert_eq!(output["tagline"], json!("Mischief. Mayhem. Soap."));
    assert_eq!(output["imdbId"], json!("tt0137523"));
    assert_eq!(
        output["directors"],
        json!(["Alex Director"]),
        "only the crew entry with job Director"
    );
    assert_eq!(
        output["cast"],
        json!([
            { "name": "Jordan Lee", "character": "The Narrator" },
            { "name": "Casey Morgan", "character": "The Driver" },
        ])
    );
    assert_eq!(output["keywords"], json!(["based on a novel"]));
}

#[tokio::test]
async fn show_levels_carry_the_documented_fields() {
    let (env, token) = signed_in("levels-show").await;
    env.seerr.set_tv(show());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "level": "basic" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        keys(&output),
        ["mediaType", "status", "status4k", "title", "tmdbId", "year"],
        "basic fields only, plus the always fields"
    );
    assert_eq!(output["mediaType"], json!("tv"));
    assert_eq!(output["tmdbId"], json!(SHOW_ID));
    assert_eq!(output["title"], json!("Game of Thrones"));
    assert_eq!(output["year"], json!(2011));
    assert_eq!(output["status"], json!("available"));
    assert_eq!(output["status4k"], json!("not_requested"));

    env.seerr.clear_tool_calls();
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        keys(&output),
        [
            "genres",
            "mediaType",
            "numberOfEpisodes",
            "numberOfSeasons",
            "overview",
            "rating",
            "releaseDate",
            "releaseStatus",
            "status",
            "status4k",
            "title",
            "tmdbId",
            "year",
        ],
        "the default level is standard"
    );
    assert_eq!(output["numberOfSeasons"], json!(2));
    assert_eq!(output["numberOfEpisodes"], json!(20));
    assert_eq!(output["releaseDate"], json!("2011-04-17"));
    assert_eq!(output["releaseStatus"], json!("Returning Series"));
    assert_eq!(output["rating"], json!(8.5));
    assert!(
        output.get("runtime").is_none(),
        "runtime doesn't apply to a show"
    );

    env.seerr.clear_tool_calls();
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "level": "full" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(
        keys(&output),
        [
            "cast",
            "creators",
            "genres",
            "imdbId",
            "keywords",
            "mediaType",
            "networks",
            "numberOfEpisodes",
            "numberOfSeasons",
            "originalLanguage",
            "originalTitle",
            "overview",
            "rating",
            "releaseDate",
            "releaseStatus",
            "seasons",
            "status",
            "status4k",
            "tagline",
            "title",
            "tmdbId",
            "year",
        ],
        "full fields, minus the movie-only ones"
    );
    assert_eq!(output["originalTitle"], json!("Game of Thrones"));
    assert_eq!(output["creators"], json!(["Alex Director"]));
    assert_eq!(output["networks"], json!(["HBO"]));
    // The imdb id comes from externalIds for a show.
    assert_eq!(output["imdbId"], json!("tt0944947"));
    assert_eq!(
        output["seasons"],
        json!([
            {
                "seasonNumber": 1,
                "name": "Season 1",
                "episodeCount": 10,
                "airDate": "2011-04-17",
                "status": "available",
                "status4k": "not_requested",
            },
            {
                "seasonNumber": 2,
                "name": "Season 2",
                "episodeCount": 10,
                "airDate": "2012-04-01",
                "status": "not_requested",
                "status4k": "not_requested",
            },
        ])
    );
    assert!(
        output.get("directors").is_none(),
        "directors don't apply to a show"
    );
}

#[tokio::test]
async fn cast_is_capped_at_ten() {
    let (env, token) = signed_in("cast-cap").await;
    let cast: Vec<Value> = (0..12)
        .map(|i| json!({ "name": format!("Person {i}"), "character": format!("Role {i}") }))
        .collect();
    env.seerr.set_movie(json!({
        "id": MOVIE_ID,
        "title": "Crowd",
        "credits": { "cast": cast },
    }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "full" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let cast = output["cast"].as_array().expect("cast");
    assert_eq!(cast.len(), 10, "only the first ten cast members");
    assert_eq!(cast[0]["name"], json!("Person 0"));
    assert_eq!(cast[9]["name"], json!("Person 9"));
}

// ---------------------------------------------------------------------------
// 2. fields overrides level
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fields_override_the_level() {
    let (env, token) = signed_in("fields-override").await;
    env.seerr.set_movie(movie());
    env.seerr.set_tv(show());

    // A narrow selection beats a full level.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "mediaType": "movie",
            "mediaId": MOVIE_ID,
            "level": "full",
            "fields": ["title", "year"],
        }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(keys(&output), ["mediaType", "title", "tmdbId", "year"]);
    assert_eq!(output["title"], json!("Fight Club"));
    assert_eq!(output["year"], json!(1999));

    // Repeated names are only returned once.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "mediaType": "movie",
            "mediaId": MOVIE_ID,
            "fields": ["title", "title", "genres"],
        }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(keys(&output), ["genres", "mediaType", "title", "tmdbId"]);

    // The always fields can be named, and still appear alone.
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "mediaType": "tv",
            "mediaId": SHOW_ID,
            "fields": ["mediaType"],
        }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(keys(&output), ["mediaType", "tmdbId"]);
}

// ---------------------------------------------------------------------------
// 3. Language reaches Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn language_is_always_sent_and_defaults_to_english() {
    let (env, token) = signed_in("language").await;
    env.seerr.set_movie(movie());

    mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 1);
    let pairs = query_params(&format!("http://fake/?{}", calls[0].query));
    assert_eq!(
        pairs,
        vec![("language".to_owned(), "en".to_owned())],
        "the default language reaches Seerr"
    );

    env.seerr.clear_tool_calls();
    mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "language": "de" }),
    )
    .await;
    let calls = env.seerr.tool_calls();
    let pairs = query_params(&format!("http://fake/?{}", calls[0].query));
    assert_eq!(
        pairs,
        vec![("language".to_owned(), "de".to_owned())],
        "the chosen language reaches Seerr"
    );
}

// ---------------------------------------------------------------------------
// 4. Batches: order, partial failure, duplicates fetched once
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_keeps_input_order_and_fetches_duplicates_once() {
    let (env, token) = signed_in("batch-order").await;
    env.seerr.set_movie(movie());
    env.seerr.set_tv(show());

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "items": [
                { "mediaType": "movie", "mediaId": MOVIE_ID },
                { "mediaType": "tv", "mediaId": SHOW_ID },
                { "mediaType": "movie", "mediaId": 603 },
                { "mediaType": "movie", "mediaId": MOVIE_ID },
            ],
        }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 4, "every input item gets a result");
    assert_eq!(results[0]["mediaType"], json!("movie"));
    assert_eq!(results[0]["tmdbId"], json!(MOVIE_ID));
    assert_eq!(results[1]["mediaType"], json!("tv"));
    assert_eq!(results[1]["tmdbId"], json!(SHOW_ID));
    assert_eq!(results[2]["mediaType"], json!("movie"));
    assert_eq!(results[2]["tmdbId"], json!(603));
    assert_eq!(results[3]["mediaType"], json!("movie"));
    assert_eq!(results[3]["tmdbId"], json!(MOVIE_ID));
    assert_eq!(output["summary"]["total"], json!(4));
    assert_eq!(output["summary"]["succeeded"], json!(4));
    assert_eq!(output["summary"]["failed"], json!(0));

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 3, "only the distinct titles are fetched");
    let fetched_once = calls
        .iter()
        .filter(|call| call.path == "/api/v1/movie/550")
        .count();
    assert_eq!(fetched_once, 1, "the duplicate title is fetched once");
    for call in &calls {
        assert_eq!(call.method, "GET", "a batch only GETs: {call:?}");
    }
}

#[tokio::test]
async fn batch_one_failure_does_not_fail_the_rest() {
    let (env, token) = signed_in("batch-partial").await;
    env.seerr.set_tv(show());
    env.seerr.force_movie(403, SEERR_FORBIDDEN_BODY);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "items": [
                { "mediaType": "tv", "mediaId": SHOW_ID },
                { "mediaType": "movie", "mediaId": MOVIE_ID },
                { "mediaType": "tv", "mediaId": 2 },
            ],
        }),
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
    assert_eq!(results[0]["mediaType"], json!("tv"));
    assert!(results[0].get("error").is_none());
    assert_eq!(results[1]["mediaType"], json!("movie"));
    assert_eq!(results[1]["tmdbId"], json!(MOVIE_ID));
    let error = results[1]["error"].as_str().expect("the movie's error");
    assert!(
        error.contains("You do not have permission"),
        "Seerr's refusal is passed on: {error}"
    );
    assert_eq!(results[2]["mediaType"], json!("tv"));
    assert!(results[2].get("error").is_none());
    assert_eq!(output["summary"]["total"], json!(3));
    assert_eq!(output["summary"]["succeeded"], json!(2));
    assert_eq!(output["summary"]["failed"], json!(1));
}

#[tokio::test]
async fn a_single_title_failure_is_the_tool_error() {
    let (env, token) = signed_in("single-failure").await;
    env.seerr.force_movie(403, SEERR_FORBIDDEN_BODY);

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("You do not have permission"));
    assert_eq!(env.seerr.tool_calls().len(), 1, "a 403 is not retried");
}

// ---------------------------------------------------------------------------
// 4b. A batch never fetches more than five titles at once
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_fetches_at_most_five_titles_at_a_time() {
    let (env, token) = signed_in("concurrency").await;
    // A short delay, well under a second, so overlapping calls are visible
    // without slowing the test down. Off by default for every other test.
    env.seerr.set_details_delay(100);
    env.seerr.set_movie(movie());

    let items: Vec<Value> = (0..12)
        .map(|offset| json!({ "mediaType": "movie", "mediaId": 1000 + offset }))
        .collect();
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "items": items }),
    )
    .await;

    assert_eq!(
        env.seerr.max_details_in_flight(),
        5,
        "never more than five titles at once"
    );
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 12, "all twelve titles came back");
    for (position, result) in results.iter().enumerate() {
        assert_eq!(
            result["tmdbId"],
            json!(1000 + position),
            "the input order is kept"
        );
    }
    assert_eq!(output["summary"]["total"], json!(12));
    assert_eq!(output["summary"]["succeeded"], json!(12));
    assert_eq!(output["summary"]["failed"], json!(0));
    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 12, "one GET per title");
    for call in &calls {
        assert_eq!(call.method, "GET", "a batch only GETs: {call:?}");
    }
}

// ---------------------------------------------------------------------------
// 5. The requester's email never appears, at any level
// ---------------------------------------------------------------------------

#[tokio::test]
async fn requester_details_never_reach_the_output() {
    let (env, token) = signed_in("emails").await;
    env.seerr.set_movie(movie());
    env.seerr.set_tv(show());

    let calls = [
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "basic" }),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "full" }),
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "level": "basic" }),
        json!({ "mediaType": "tv", "mediaId": SHOW_ID }),
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "level": "full" }),
        json!({
            "mediaType": "tv",
            "mediaId": SHOW_ID,
            "fields": ["cast", "creators", "seasons", "status"],
        }),
        json!({
            "items": [
                { "mediaType": "movie", "mediaId": MOVIE_ID },
                { "mediaType": "tv", "mediaId": SHOW_ID },
            ],
            "level": "full",
        }),
    ];
    for arguments in calls {
        let captured = mcp_call_tool(&env.router, &token, "get_media_details", arguments).await;
        let result = result_of(&captured);
        assert_ne!(result.get("isError"), Some(&json!(true)));
        assert!(
            !captured.body.contains(REQUESTER_EMAIL),
            "the requester's email leaked into the response: {}",
            captured.body
        );
        let output = structured(&result);
        assert!(
            !output.to_string().contains("\"requests\""),
            "no requests block is output at all"
        );
    }
}

// ---------------------------------------------------------------------------
// 6. Null or garbage fields don't fail the call
// ---------------------------------------------------------------------------

#[tokio::test]
async fn garbage_fields_do_not_sink_a_movie_call() {
    let (env, token) = signed_in("garbage-movie").await;
    env.seerr.set_movie(json!({
        "id": MOVIE_ID,
        "title": 42,
        "releaseDate": "not-a-date",
        "status": ["Released"],
        "runtime": "lots",
        "voteAverage": null,
        "originalTitle": null,
        "genres": null,
        "keywords": "banana",
        "imdbId": null,
        "externalIds": null,
        "credits": {
            "cast": [
                { "name": null, "character": 42 },
                "garbage",
                42,
                { "name": "Jordan Lee", "character": "The Narrator" },
            ],
            "crew": [
                { "name": "Alex Director", "job": "Director" },
                { "job": "Director" },
                42,
            ],
        },
        "mediaInfo": "banana",
    }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "full" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["title"], json!(null));
    assert_eq!(output["year"], json!(null));
    // An unreadable mediaInfo means the availability is unknown, not
    // missing.
    assert_eq!(output["status"], json!("unknown"));
    assert_eq!(output["status4k"], json!("unknown"));
    assert_eq!(output["releaseStatus"], json!(null));
    assert_eq!(output["runtime"], json!(null));
    assert_eq!(output["rating"], json!(null));
    assert_eq!(output["genres"], json!(null));
    assert_eq!(output["keywords"], json!(null));
    assert_eq!(output["imdbId"], json!(null));
    assert_eq!(
        output["directors"],
        json!(["Alex Director"]),
        "a crew entry without a name is dropped"
    );
    assert_eq!(
        output["cast"],
        json!([
            { "name": null, "character": null },
            { "name": "Jordan Lee", "character": "The Narrator" },
        ]),
        "the garbage cast entries are dropped"
    );
}

#[tokio::test]
async fn garbage_fields_do_not_sink_a_show_call() {
    let (env, token) = signed_in("garbage-show").await;
    env.seerr.set_tv(json!({
        "id": SHOW_ID,
        "name": "Broken Show",
        "firstAirDate": null,
        "numberOfSeasons": "two",
        "numberOfEpisodes": null,
        "networks": "banana",
        "createdBy": [ { "name": 42 }, { "name": "Alex Director" } ],
        "seasons": [
            { "seasonNumber": 1, "name": null, "episodeCount": "lots", "airDate": null },
            { "seasonNumber": "one", "episodeCount": 5 },
            { "episodeCount": 5 },
            null,
        ],
        "mediaInfo": { "status": 99, "seasons": null, "requests": null },
    }));

    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "level": "full" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["title"], json!("Broken Show"));
    assert_eq!(output["year"], json!(null));
    assert_eq!(output["numberOfSeasons"], json!(null));
    assert_eq!(output["numberOfEpisodes"], json!(null));
    assert_eq!(output["networks"], json!(null));
    assert_eq!(output["creators"], json!(["Alex Director"]));
    // An unreadable status code is Unknown, never a failed call.
    assert_eq!(output["status"], json!("unknown"));
    assert_eq!(output["status4k"], json!("not_requested"));
    let seasons = output["seasons"].as_array().expect("seasons");
    assert_eq!(seasons.len(), 1, "the garbage season entries are dropped");
    assert_eq!(seasons[0]["seasonNumber"], json!(1));
    assert_eq!(seasons[0]["name"], json!(null));
    assert_eq!(seasons[0]["episodeCount"], json!(null));
    assert_eq!(seasons[0]["airDate"], json!(null));
    assert_eq!(seasons[0]["status"], json!("not_requested"));
    assert_eq!(seasons[0]["status4k"], json!("not_requested"));
}

#[tokio::test]
async fn unreadable_availability_is_unknown_not_not_requested() {
    let (env, token) = signed_in("availability").await;

    // No mediaInfo at all: Seerr sends this for a title nobody requested.
    env.seerr
        .set_movie(json!({ "id": MOVIE_ID, "title": "Fight Club" }));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "basic" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["status"], json!("not_requested"));
    assert_eq!(output["status4k"], json!("not_requested"));

    // A mediaInfo that isn't a readable object: the availability is
    // unknown, so an assistant can't mistake it for "not there".
    env.seerr.set_movie(json!({
        "id": MOVIE_ID,
        "title": "Fight Club",
        "mediaInfo": "banana",
    }));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "basic" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["status"], json!("unknown"));
    assert_eq!(output["status4k"], json!("unknown"));

    // A readable mediaInfo without the status inside: not requested.
    env.seerr.set_movie(json!({
        "id": MOVIE_ID,
        "title": "Fight Club",
        "mediaInfo": {},
    }));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "basic" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["status"], json!("not_requested"));
    assert_eq!(output["status4k"], json!("not_requested"));

    // The same rule reaches every season of a show.
    env.seerr.set_tv(json!({
        "id": SHOW_ID,
        "name": "Show",
        "seasons": [ { "seasonNumber": 1, "episodeCount": 10 } ],
        "mediaInfo": 42,
    }));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "tv", "mediaId": SHOW_ID, "level": "full" }),
    )
    .await;
    let output = structured(&result_of(&captured));
    assert_eq!(output["status"], json!("unknown"));
    assert_eq!(output["status4k"], json!("unknown"));
    let seasons = output["seasons"].as_array().expect("seasons");
    assert_eq!(seasons.len(), 1);
    assert_eq!(seasons[0]["status"], json!("unknown"));
    assert_eq!(seasons[0]["status4k"], json!("unknown"));
}

#[tokio::test]
async fn an_answer_that_is_not_a_title_is_an_error() {
    let (env, token) = signed_in("not-a-title").await;

    // A single title: the tool errors instead of reporting a non-title.
    env.seerr.set_movie(json!({}));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "full" }),
    )
    .await;
    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));
    assert!(content_text(&result).contains("doesn't understand"));

    // An answer without a numeric id is not a title either.
    env.seerr
        .set_movie(json!({ "title": "Fight Club", "id": "550" }));
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    let result = result_of(&captured);
    assert_eq!(result["isError"], json!(true));

    // In a batch, the same answer is that item's error, and the rest of
    // the batch still comes back.
    env.seerr.set_movie(json!({}));
    env.seerr.set_tv(show());
    let captured = mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "items": [
                { "mediaType": "movie", "mediaId": MOVIE_ID },
                { "mediaType": "tv", "mediaId": SHOW_ID },
            ],
        }),
    )
    .await;
    let output = structured(&result_of(&captured));
    let results = output["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    assert!(
        results[0].get("error").is_some(),
        "the empty answer is that item's error"
    );
    assert!(results[1].get("error").is_none());
    assert_eq!(output["summary"]["total"], json!(2));
    assert_eq!(output["summary"]["succeeded"], json!(1));
    assert_eq!(output["summary"]["failed"], json!(1));
}

// ---------------------------------------------------------------------------
// 7. Bad input never calls Seerr
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_never_calls_seerr() {
    let (env, token) = signed_in("bad-input").await;

    struct Case {
        label: &'static str,
        arguments: Value,
        /// What the error shown to the user contains, when this server
        /// phrases it. Input the protocol layer rejects only has to error.
        expects: Option<&'static str>,
    }
    let many_items: Vec<Value> = (0..21)
        .map(|i| json!({ "mediaType": "movie", "mediaId": i + 1 }))
        .collect();
    let cases = [
        Case {
            label: "mediaType without mediaId",
            arguments: json!({ "mediaType": "movie" }),
            expects: Some("needs both mediaType and mediaId"),
        },
        Case {
            label: "mediaId without mediaType",
            arguments: json!({ "mediaId": MOVIE_ID }),
            expects: Some("needs both mediaType and mediaId"),
        },
        Case {
            label: "a pair and items together",
            arguments: json!({
                "mediaType": "movie",
                "mediaId": MOVIE_ID,
                "items": [ { "mediaType": "movie", "mediaId": 603 } ],
            }),
            expects: Some("not both"),
        },
        Case {
            label: "nothing at all",
            arguments: json!({}),
            expects: Some("name one title with mediaType and mediaId"),
        },
        Case {
            label: "empty items",
            arguments: json!({ "items": [] }),
            expects: Some("items must not be empty"),
        },
        Case {
            label: "more than 20 items",
            arguments: json!({ "items": many_items }),
            expects: Some("more than 20"),
        },
        Case {
            label: "zero id",
            arguments: json!({ "mediaType": "movie", "mediaId": 0 }),
            expects: Some("positive TMDB id"),
        },
        Case {
            label: "zero id inside a batch",
            arguments: json!({ "items": [ { "mediaType": "movie", "mediaId": 0 } ] }),
            expects: Some("positive TMDB id"),
        },
        Case {
            label: "empty fields",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "fields": [] }),
            expects: Some("fields list is empty"),
        },
        Case {
            label: "unknown field name",
            arguments: json!({
                "mediaType": "movie",
                "mediaId": MOVIE_ID,
                "fields": ["popularity"],
            }),
            expects: None,
        },
        Case {
            label: "userId present",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "userId": 1 }),
            expects: None,
        },
        Case {
            label: "userId inside an item",
            arguments: json!({
                "items": [ { "mediaType": "movie", "mediaId": MOVIE_ID, "userId": 1 } ],
            }),
            expects: None,
        },
        Case {
            label: "unknown level",
            arguments: json!({ "mediaType": "movie", "mediaId": MOVIE_ID, "level": "deluxe" }),
            expects: None,
        },
        Case {
            label: "unknown media type",
            arguments: json!({ "mediaType": "book", "mediaId": MOVIE_ID }),
            expects: None,
        },
        Case {
            label: "id as text",
            arguments: json!({ "mediaType": "movie", "mediaId": "550" }),
            expects: None,
        },
    ];
    for case in cases {
        env.seerr.clear_tool_calls();
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "get_media_details",
            case.arguments.clone(),
        )
        .await;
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
// 8. Only GETs, carrying the caller's cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn only_gets_are_made_and_they_carry_the_callers_cookie() {
    let (env, token) = signed_in("cookie").await;
    env.seerr.set_movie(movie());
    env.seerr.set_tv(show());

    mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({ "mediaType": "movie", "mediaId": MOVIE_ID }),
    )
    .await;
    mcp_call_tool(
        &env.router,
        &token,
        "get_media_details",
        json!({
            "items": [
                { "mediaType": "movie", "mediaId": MOVIE_ID },
                { "mediaType": "tv", "mediaId": SHOW_ID },
            ],
        }),
    )
    .await;

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 3, "one GET per title fetch");
    let cookie = session_cookie(&token);
    for call in &calls {
        assert_eq!(call.method, "GET", "details never write: {call:?}");
        assert_ne!(call.path, "/api/v1/request", "details never request");
        assert!(call.body.is_none(), "a GET carries no body");
        assert_eq!(
            call.cookie.as_deref(),
            Some(cookie.as_str()),
            "the GET carries the caller's own session cookie"
        );
    }
    let mut paths: Vec<&str> = calls.iter().map(|call| call.path.as_str()).collect();
    paths.sort();
    assert_eq!(
        paths,
        ["/api/v1/movie/550", "/api/v1/movie/550", "/api/v1/tv/1399"],
        "the details endpoints are the only ones called"
    );
}
