//! The `search_media` tool: one search, a batch of searches, or a dedupe
//! check of whether titles can be requested. Searching never requests
//! anything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::{
    seerr::{SeerrError, UserClient},
    tools::{
        ToolError,
        media::{MediaInfo, MediaStatus, MediaType, normalize_title},
    },
};

/// The most queries or titles one batch may carry.
const MAX_BATCH: usize = 20;
/// The most searches or detail fetches running at the same time.
const MAX_IN_FLIGHT: usize = 5;
/// A whole batch must finish within this. One slow read can take about a
/// minute, three attempts of 20 seconds, and a batch of 20 runs in four
/// rounds, so an unfinished batch could otherwise hang for minutes. Work
/// already answered is kept; the unfinished parts get [`TOO_SLOW`] or
/// [`DEDUPE_TOO_SLOW`].
const BATCH_LIMIT: Duration = Duration::from_secs(30);
/// The error for a query the batch limit cancelled.
const TOO_SLOW: &str =
    "Seerr was too slow, so this query wasn't searched. Try again with fewer queries";
/// The error for a dedupe title the batch limit cancelled.
const DEDUPE_TOO_SLOW: &str =
    "Seerr was too slow, so this title wasn't checked. Try again with fewer titles";
/// The most candidates one AMBIGUOUS or NOT_FOUND result lists.
const MAX_CANDIDATES: usize = 5;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// The title to search for. One title per call; for several, use
    /// `queries`.
    pub query: Option<String>,
    /// Up to 20 titles to search in one call. Each distinct query gets its
    /// own search.
    pub queries: Option<Vec<String>>,
    /// Check whether each title in `titles` can be requested, instead of
    /// searching.
    pub dedupe_mode: Option<bool>,
    /// Up to 20 titles to check, for dedupe mode.
    pub titles: Option<Vec<Title>>,
    /// Which page of results to return. Defaults to 1. Single and batch
    /// only.
    pub page: Option<u32>,
    /// Most results to return from this page. Single and batch only.
    pub limit: Option<u32>,
    /// The language for titles and overviews, for example "en".
    pub language: Option<String>,
}

/// One title to check in dedupe mode.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Title {
    /// The title to check.
    pub title: String,
    /// The kind of media, "movie" or "tv". Without it, matches of either
    /// kind count.
    pub media_type: Option<MediaType>,
    /// Only a match from this year counts.
    pub year: Option<u16>,
    /// Only one season of the show counts, and only TV matches count.
    pub season: Option<u32>,
    /// Check the 4K version. Defaults to false.
    #[serde(default)]
    pub is_4k: bool,
}

/// What a validated call asks for: one title, a batch of them, or a dedupe.
enum Mode {
    Single(String),
    Batch(Vec<String>),
    Dedupe(Vec<Title>),
}

/// Rejects input that can't be handled, before any call to Seerr.
fn plan(input: &Input) -> Result<Mode, ToolError> {
    if input.dedupe_mode.unwrap_or(false) {
        if input.query.is_some() || input.queries.is_some() {
            return Err(ToolError::Input(
                "dedupeMode checks titles, so query and queries are not allowed with it".into(),
            ));
        }
        if input.page.is_some() || input.limit.is_some() {
            return Err(ToolError::Input(
                "page and limit are not allowed with dedupeMode".into(),
            ));
        }
        let titles = input
            .titles
            .as_ref()
            .ok_or_else(|| ToolError::Input("dedupeMode needs titles".into()))?;
        check_titles(titles)?;
        return Ok(Mode::Dedupe(titles.clone()));
    }

    if input.titles.is_some() {
        return Err(ToolError::Input("titles need dedupeMode: true".into()));
    }
    match (&input.query, &input.queries) {
        (Some(_), Some(_)) => Err(ToolError::Input(
            "give query for one title, or queries for a batch, not both".into(),
        )),
        (Some(query), None) => {
            let query = query.trim();
            if query.is_empty() {
                return Err(ToolError::Input("the query must not be empty".into()));
            }
            Ok(Mode::Single(query.to_owned()))
        }
        (None, Some(queries)) => {
            if queries.is_empty() {
                return Err(ToolError::Input("queries must not be empty".into()));
            }
            if queries.len() > MAX_BATCH {
                return Err(ToolError::Input(format!(
                    "queries must not hold more than {MAX_BATCH} entries"
                )));
            }
            if queries.iter().any(|query| query.trim().is_empty()) {
                return Err(ToolError::Input("queries must not hold blank text".into()));
            }
            Ok(Mode::Batch(queries.clone()))
        }
        (None, None) => Err(ToolError::Input(
            "name one title with query, or a batch with queries".into(),
        )),
    }
}

/// Every dedupe title must name a title, and a season only fits a show.
fn check_titles(titles: &[Title]) -> Result<(), ToolError> {
    if titles.is_empty() {
        return Err(ToolError::Input("titles must not be empty".into()));
    }
    if titles.len() > MAX_BATCH {
        return Err(ToolError::Input(format!(
            "titles must not hold more than {MAX_BATCH} entries"
        )));
    }
    for title in titles {
        if title.title.trim().is_empty() {
            return Err(ToolError::Input("titles must not hold blank text".into()));
        }
        if title.season == Some(0) {
            return Err(ToolError::Input("season must be a positive number".into()));
        }
        if title.season.is_some() && title.media_type == Some(MediaType::Movie) {
            return Err(ToolError::Input("season is only for TV shows".into()));
        }
    }
    Ok(())
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    let mode = plan(&input)?;
    match mode {
        Mode::Single(query) => {
            let page = input.page.unwrap_or(1).max(1);
            let response = search_once(client, &query, page, input.language.as_deref()).await?;
            Ok(build_page(&response, page, input.limit))
        }
        Mode::Batch(queries) => {
            let page = input.page.unwrap_or(1).max(1);
            let language = input.language.as_deref();
            // One search per distinct query, however often it appears.
            let mut distinct: Vec<String> = Vec::new();
            let mut index_of: Vec<usize> = Vec::with_capacity(queries.len());
            for query in &queries {
                let trimmed = query.trim();
                match distinct.iter().position(|seen| seen == trimmed) {
                    Some(position) => index_of.push(position),
                    None => {
                        index_of.push(distinct.len());
                        distinct.push(trimmed.to_owned());
                    }
                }
            }
            let fetched =
                search_all(client, &distinct, page, language, BATCH_LIMIT, TOO_SLOW).await;

            // Results keep the input order, and one failure doesn't fail
            // the rest.
            let mut results = Vec::with_capacity(queries.len());
            let mut succeeded = 0;
            let mut failed = 0;
            for (position, query) in queries.iter().enumerate() {
                let mut entry = serde_json::Map::new();
                entry.insert("query".to_owned(), json!(query));
                match &fetched[index_of[position]] {
                    Ok(response) => {
                        succeeded += 1;
                        let page_result = build_page(response, page, input.limit);
                        if let Some(fields) = page_result.as_object() {
                            for (name, value) in fields {
                                entry.insert(name.clone(), value.clone());
                            }
                        }
                    }
                    Err(error) => {
                        failed += 1;
                        entry.insert("error".to_owned(), json!(error.to_string()));
                    }
                }
                results.push(Value::Object(entry));
            }
            Ok(json!({
                "results": results,
                "summary": {
                    "total": queries.len(),
                    "succeeded": succeeded,
                    "failed": failed,
                },
            }))
        }
        Mode::Dedupe(titles) => {
            dedupe(client, &titles, input.language.as_deref(), BATCH_LIMIT).await
        }
    }
}

/// One `GET /search`, with its page and language.
async fn search_once(
    client: &UserClient,
    query: &str,
    page: u32,
    language: Option<&str>,
) -> Result<SearchResponse, ToolError> {
    let page_param = page.to_string();
    let mut params = vec![("query", query), ("page", page_param.as_str())];
    if let Some(language) = language {
        params.push(("language", language));
    }
    Ok(client.get("/search", &params).await?)
}

/// Runs one search per query, at most [`MAX_IN_FLIGHT`] at a time. The
/// answers land in the order of `queries`, one failure each. A batch that
/// runs past `limit` keeps the searches already answered; the unfinished
/// ones are cancelled and get `too_slow`.
async fn search_all(
    client: &UserClient,
    queries: &[String],
    page: u32,
    language: Option<&str>,
    limit: Duration,
    too_slow: &'static str,
) -> Vec<Result<SearchResponse, ToolError>> {
    let started = Instant::now();
    let mut set = JoinSet::new();
    let mut queue: VecDeque<usize> = (0..queries.len()).collect();
    let mut slots: Vec<Option<Result<SearchResponse, ToolError>>> =
        (0..queries.len()).map(|_| None).collect();
    let mut in_flight = 0;

    while !queue.is_empty() || in_flight > 0 {
        while in_flight < MAX_IN_FLIGHT {
            let Some(index) = queue.pop_front() else {
                break;
            };
            let query = queries[index].clone();
            in_flight += 1;
            let client = client.clone();
            let language = language.map(str::to_owned);
            set.spawn(async move {
                let outcome = search_once(&client, &query, page, language.as_deref()).await;
                (index, outcome)
            });
        }
        let remaining = limit.saturating_sub(started.elapsed());
        match tokio::time::timeout(remaining, set.join_next()).await {
            // The searches only await and build JSON, so they never panic.
            Ok(Some(joined)) => {
                in_flight -= 1;
                let (index, outcome) = joined.expect("searches don't panic");
                slots[index] = Some(outcome);
            }
            Ok(None) => break,
            // The batch ran out of time. Dropping the set cancels the
            // unfinished searches; the slots left empty become too_slow.
            Err(_) => break,
        }
    }

    slots
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err(ToolError::Input(too_slow.to_owned()))))
        .collect()
}

/// The single-mode output for one search: the page, its results, and how
/// many entries couldn't be read. An answer without a `results` list never
/// reaches here: the client fails it as a bad response first.
fn build_page(response: &SearchResponse, page: u32, limit: Option<u32>) -> Value {
    let mut results = Vec::new();
    let mut unreadable = 0;
    for result in &response.results {
        match parse_item(result) {
            Parsed::Item(item) => results.push(item_json(&item)),
            // Kinds the tool doesn't search for are dropped on purpose,
            // and are not counted.
            Parsed::Other => {}
            Parsed::Unreadable => unreadable += 1,
        }
    }
    if let Some(limit) = limit {
        results.truncate(limit as usize);
    }
    let mut output = json!({
        "page": response.page.unwrap_or(page),
        "totalPages": response.total_pages.unwrap_or(0),
        "results": results,
    });
    if unreadable > 0 {
        output["unreadable"] = json!(unreadable);
    }
    output
}

/// One entry of Seerr's search results.
enum Parsed {
    /// A movie or TV result, ready to output.
    Item(Box<Item>),
    /// A kind the tool doesn't search for, such as "person" or
    /// "collection": dropped on purpose and not counted.
    Other,
    /// A movie or TV entry Seerr didn't shape as expected.
    Unreadable,
}

/// Reads one search result. Seerr's fields differ per media type, and a
/// result Seerr didn't shape as expected is `Unreadable` instead of failing
/// the search. Any media type that isn't "movie" or "tv" is dropped on
/// purpose; a missing or odd media type can't be read.
fn parse_item(result: &Value) -> Parsed {
    if matches!(
        result.get("mediaType").and_then(Value::as_str),
        Some(kind) if kind != "movie" && kind != "tv"
    ) {
        return Parsed::Other;
    }
    match serde_json::from_value::<Item>(result.clone()) {
        Ok(item) => Parsed::Item(Box::new(item)),
        Err(_) => Parsed::Unreadable,
    }
}

/// One search result.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    media_type: MediaType,
    id: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    first_air_date: Option<String>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    media_info: Option<MediaInfo>,
}

impl Item {
    fn title(&self) -> String {
        let title = match self.media_type {
            MediaType::Movie => self.title.as_ref().or(self.name.as_ref()),
            MediaType::Tv => self.name.as_ref().or(self.title.as_ref()),
        };
        title.cloned().unwrap_or_else(|| "Unknown title".to_owned())
    }

    fn year(&self) -> Option<u16> {
        let date = match self.media_type {
            MediaType::Movie => self.release_date.as_deref(),
            MediaType::Tv => self.first_air_date.as_deref(),
        };
        date.and_then(|date| date.get(..4))
            .and_then(|year| year.parse().ok())
    }

    fn status(&self) -> MediaStatus {
        self.media_info
            .as_ref()
            .and_then(|info| info.status)
            .unwrap_or(MediaStatus::NotRequested)
    }

    fn status_4k(&self) -> MediaStatus {
        self.media_info
            .as_ref()
            .and_then(|info| info.status_4k)
            .unwrap_or(MediaStatus::NotRequested)
    }
}

/// One search result as the tool outputs it.
fn item_json(item: &Item) -> Value {
    json!({
        "tmdbId": item.id,
        "mediaType": item.media_type,
        "title": item.title(),
        "year": item.year(),
        "status": item.status(),
        "status4k": item.status_4k(),
        "overview": item.overview,
    })
}

/// One page of Seerr's search results. `results` is required, because an
/// answer without it would otherwise look like a search with no matches.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    total_pages: Option<u32>,
    results: Vec<Value>,
}

// ---------------------------------------------------------------------------
// Dedupe mode: can each title be requested?
// ---------------------------------------------------------------------------

/// Checks whether each title can be requested: one search per distinct
/// title, then the details of each chosen match. Duplicates share their
/// calls, and one title's trouble doesn't fail the rest. Both phases
/// share one `limit`, taken once as a deadline, so a slow search phase
/// can't hand the details phase a fresh budget.
async fn dedupe(
    client: &UserClient,
    titles: &[Title],
    language: Option<&str>,
    limit: Duration,
) -> Result<Value, ToolError> {
    let deadline = Instant::now() + limit;

    // One search per distinct title, however often it appears. Titles
    // that compare equal are the same search, so they share it.
    let mut distinct: Vec<String> = Vec::new();
    let mut keys: Vec<String> = Vec::with_capacity(titles.len());
    let mut index_of: Vec<usize> = Vec::with_capacity(titles.len());
    for title in titles {
        let key = group_key(&title.title);
        match keys.iter().position(|seen| *seen == key) {
            Some(position) => index_of.push(position),
            None => {
                index_of.push(distinct.len());
                keys.push(key);
                distinct.push(title.title.trim().to_owned());
            }
        }
    }
    let searched = search_all(
        client,
        &distinct,
        1,
        language,
        deadline.saturating_duration_since(Instant::now()),
        DEDUPE_TOO_SLOW,
    )
    .await;

    // Choose a match per title, without guessing. A search that dropped
    // unreadable entries never yields a confident choice.
    let choices: Vec<Choice> = titles
        .iter()
        .enumerate()
        .map(|(position, title)| match &searched[index_of[position]] {
            Ok(response) => {
                let (items, unreadable) = items_of(response);
                choose(&items, unreadable, title)
            }
            Err(error) => Choice {
                kind: Decision::Failed(error.to_string()),
                unreadable: 0,
            },
        })
        .collect();

    // The details of each chosen match, shared between titles that
    // resolved to the same one.
    let mut wanted: Vec<(MediaType, u64)> = Vec::new();
    for choice in &choices {
        if let Decision::Match(candidate) = &choice.kind
            && !wanted.contains(&(candidate.media_type, candidate.tmdb_id))
        {
            wanted.push((candidate.media_type, candidate.tmdb_id));
        }
    }
    let fetched = fetch_details_all(
        client,
        &wanted,
        language,
        deadline.saturating_duration_since(Instant::now()),
    )
    .await;

    let mut results = Vec::with_capacity(titles.len());
    let mut can_request = 0;
    let mut cannot_request = 0;
    let mut unknown = 0;
    for (position, title) in titles.iter().enumerate() {
        let choice = &choices[position];
        let entry = match &choice.kind {
            Decision::Failed(error) => error_entry(title, error.clone()),
            Decision::Ambiguous(candidates) => {
                ambiguous_entry(title, candidates, choice.unreadable)
            }
            Decision::NotFound(candidates) => not_found_entry(title, candidates),
            Decision::Unknown(candidates) => unknown_entry(title, candidates, choice.unreadable),
            Decision::Match(candidate) => {
                let index = wanted
                    .iter()
                    .position(|key| *key == (candidate.media_type, candidate.tmdb_id))
                    .expect("the chosen match was queued for its details");
                match &fetched[index] {
                    Err(error) => error_entry(title, error.to_string()),
                    Ok(details) => matched_entry(title, candidate, details),
                }
            }
        };
        match entry.get("canRequest") {
            Some(Value::Bool(true)) => can_request += 1,
            Some(Value::Bool(false)) => cannot_request += 1,
            _ => unknown += 1,
        }
        results.push(entry);
    }

    Ok(json!({
        "results": results,
        "summary": {
            "total": titles.len(),
            "canRequest": can_request,
            "cannotRequest": cannot_request,
            "unknown": unknown,
        },
    }))
}

/// What one title's search leaves: the decision, and how many search
/// entries the tool couldn't read.
struct Choice {
    kind: Decision,
    /// Search entries that couldn't be read. Above zero, one of them
    /// could be the title itself, so the decision is never confident.
    unreadable: usize,
}

/// The decision itself.
enum Decision {
    /// Exactly one readable result is the title.
    Match(Candidate),
    /// Several readable results could be it: don't choose, let the
    /// assistant ask.
    Ambiguous(Vec<Candidate>),
    /// No readable result is it; the candidates may help the assistant
    /// ask the user.
    NotFound(Vec<Candidate>),
    /// Unreadable search entries could hide the title: claim nothing.
    Unknown(Vec<Candidate>),
    /// The search failed or the batch limit cut it off.
    Failed(String),
}

/// Enough about one search result to show it to the user.
#[derive(Clone)]
struct Candidate {
    tmdb_id: u64,
    media_type: MediaType,
    title: String,
    year: Option<u16>,
}

impl Candidate {
    fn from_item(item: &Item) -> Self {
        Self {
            tmdb_id: item.id,
            media_type: item.media_type,
            title: item.title(),
            year: item.year(),
        }
    }

    fn json(&self) -> Value {
        json!({
            "tmdbId": self.tmdb_id,
            "mediaType": self.media_type,
            "title": self.title,
            "year": self.year,
        })
    }
}

/// The search results dedupe mode can choose from, and how many entries
/// it couldn't read. Kinds the tool doesn't search for are out; the
/// unreadable ones are counted, because one of them could be the title.
fn items_of(response: &SearchResponse) -> (Vec<Item>, usize) {
    let mut items = Vec::new();
    let mut unreadable = 0;
    for result in &response.results {
        match parse_item(result) {
            Parsed::Item(item) => items.push(*item),
            Parsed::Other => {}
            Parsed::Unreadable => unreadable += 1,
        }
    }
    (items, unreadable)
}

/// Chooses a match without guessing: the wanted kind, then the wanted
/// year, then the title equal to the input. When the search dropped
/// unreadable entries, nothing is chosen confidently: an entry that
/// couldn't be read could be the title, or a second match.
fn choose(items: &[Item], unreadable: usize, title: &Title) -> Choice {
    // A season only exists on a show, so with one only TV matches count.
    let typed: Vec<&Item> = items
        .iter()
        .filter(|item| match title.season {
            Some(_) => item.media_type == MediaType::Tv,
            None => match title.media_type {
                Some(wanted) => item.media_type == wanted,
                None => true,
            },
        })
        .collect();
    let narrowed: Vec<&Item> = typed
        .iter()
        .copied()
        .filter(|item| match title.year {
            Some(year) => item.year() == Some(year),
            None => true,
        })
        .collect();
    let exact: Vec<&Item> = narrowed
        .iter()
        .copied()
        .filter(|item| group_key(&item.title()) == group_key(&title.title))
        .collect();
    let kind = match exact.len() {
        1 if unreadable == 0 => Decision::Match(Candidate::from_item(exact[0])),
        // An unreadable entry could hide a second match, or be the
        // title itself: never choose it confidently.
        1 => Decision::Unknown(uncertain_candidates(&exact, &typed)),
        count if count > 1 => Decision::Ambiguous(
            exact
                .iter()
                .take(MAX_CANDIDATES)
                .map(|item| Candidate::from_item(item))
                .collect(),
        ),
        // Nothing matched exactly: an unreadable entry could still be
        // the title, so a plain "not found" would be a guess.
        _ if unreadable > 0 => Decision::Unknown(
            typed
                .iter()
                .take(MAX_CANDIDATES)
                .map(|item| Candidate::from_item(item))
                .collect(),
        ),
        _ => Decision::NotFound(
            typed
                .iter()
                .take(MAX_CANDIDATES)
                .map(|item| Candidate::from_item(item))
                .collect(),
        ),
    };
    Choice { kind, unreadable }
}

/// The candidates for a title the tool can't decide on: the exact
/// matches first, then the rest of the wanted kind, at most
/// [`MAX_CANDIDATES`].
fn uncertain_candidates(exact: &[&Item], typed: &[&Item]) -> Vec<Candidate> {
    let mut candidates: Vec<&Item> = exact.to_vec();
    for item in typed {
        if candidates.len() >= MAX_CANDIDATES {
            break;
        }
        if !candidates
            .iter()
            .any(|seen| seen.id == item.id && seen.media_type == item.media_type)
        {
            candidates.push(item);
        }
    }
    candidates
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(Candidate::from_item)
        .collect()
}

/// The key titles are compared and grouped by: the normalized form, or,
/// when that leaves nothing (a title made only of punctuation or
/// symbols), the trimmed, lowercased text, so "$" matches "$" but never
/// "???".
fn group_key(title: &str) -> String {
    let normalized = normalize_title(title);
    if normalized.is_empty() {
        title.trim().to_lowercase()
    } else {
        normalized
    }
}

/// Fetches the details of each chosen match, at most [`MAX_IN_FLIGHT`] at
/// a time. The answers land in the order of `matches`, one failure each. A
/// batch that runs past `limit` keeps the details already fetched; the
/// unfinished ones are cancelled and get [`DEDUPE_TOO_SLOW`].
async fn fetch_details_all(
    client: &UserClient,
    matches: &[(MediaType, u64)],
    language: Option<&str>,
    limit: Duration,
) -> Vec<Result<Details, ToolError>> {
    let started = Instant::now();
    let mut set = JoinSet::new();
    let mut queue: VecDeque<usize> = (0..matches.len()).collect();
    let mut slots: Vec<Option<Result<Details, ToolError>>> =
        (0..matches.len()).map(|_| None).collect();
    let mut in_flight = 0;

    while !queue.is_empty() || in_flight > 0 {
        while in_flight < MAX_IN_FLIGHT {
            let Some(index) = queue.pop_front() else {
                break;
            };
            let (media_type, media_id) = matches[index];
            in_flight += 1;
            let client = client.clone();
            let language = language.map(str::to_owned);
            set.spawn(async move {
                let outcome =
                    fetch_details(&client, media_type, media_id, language.as_deref()).await;
                (index, outcome)
            });
        }
        let remaining = limit.saturating_sub(started.elapsed());
        match tokio::time::timeout(remaining, set.join_next()).await {
            // The fetches only await and build JSON, so they never panic.
            Ok(Some(joined)) => {
                in_flight -= 1;
                let (index, outcome) = joined.expect("detail fetches don't panic");
                slots[index] = Some(outcome);
            }
            Ok(None) => break,
            // The batch ran out of time. Dropping the set cancels the
            // unfinished fetches; the slots left empty become too slow.
            Err(_) => break,
        }
    }

    slots
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err(ToolError::Input(DEDUPE_TOO_SLOW.to_owned()))))
        .collect()
}

/// One title's details from Seerr. The answer must carry the id that was
/// asked for; anything else isn't that title, so the call fails as a bad
/// response instead of reporting on it.
async fn fetch_details(
    client: &UserClient,
    media_type: MediaType,
    media_id: u64,
    language: Option<&str>,
) -> Result<Details, ToolError> {
    let path = match media_type {
        MediaType::Movie => format!("/movie/{media_id}"),
        MediaType::Tv => format!("/tv/{media_id}"),
    };
    let params: Vec<(&str, &str)> = match language {
        Some(language) => vec![("language", language)],
        None => vec![],
    };
    let answer: Value = client.get(&path, &params).await?;
    if answer.get("id").and_then(Value::as_u64) != Some(media_id) {
        return Err(SeerrError::BadResponse.into());
    }
    Ok(serde_json::from_value(answer).map_err(|_| SeerrError::BadResponse)?)
}

/// What a title's details endpoint gives us, for either media type. Every
/// field is read leniently: null, missing or garbage never fails the call.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    #[serde(rename = "seasons", default, deserialize_with = "lenient_season_list")]
    season_list: SeasonList,
    /// The availability block. Its `requests` carry user email addresses,
    /// which this tool never reads or outputs.
    #[serde(default, deserialize_with = "lenient_availability")]
    media_info: Availability,
}

/// A show's seasons, as Seerr lists them, and how much of the list could
/// be read. The default is a list that couldn't be read at all: a
/// missing field can't be trusted, which is not the same as no seasons.
#[derive(Debug, Default)]
struct SeasonList {
    seasons: Vec<Season>,
    /// True when the field was a proper list and every entry could be
    /// read. A season missing from an untrustworthy list might still be
    /// on the show.
    trustworthy: bool,
}

/// Reads the show's season list the way [`tolerant_list`] does, and
/// remembers what it lost: missing, not a list, or entries dropped.
fn lenient_season_list<'de, D>(deserializer: D) -> Result<SeasonList, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Array(items) => {
            let mut seasons = Vec::with_capacity(items.len());
            let mut trustworthy = true;
            for item in items {
                match serde_json::from_value::<Season>(item) {
                    Ok(season) => seasons.push(season),
                    Err(_) => trustworthy = false,
                }
            }
            Ok(SeasonList {
                seasons,
                trustworthy,
            })
        }
        // Missing, null or not a list: the show's seasons can't be read,
        // which is not the same as no seasons.
        _ => Ok(SeasonList {
            seasons: Vec::new(),
            trustworthy: false,
        }),
    }
}

/// One season of a show, as Seerr lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Season {
    season_number: i64,
    /// Null, missing, or a value we can't read means the tool can't tell
    /// how many episodes the season has, which is not the same as none.
    #[serde(default, deserialize_with = "lenient_count")]
    episode_count: Option<u32>,
}

/// A count Seerr may send as null, missing, or garbage; the tool can't
/// read it, and says so with `None` rather than guessing zero.
fn lenient_count<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?
        .as_u64()
        .and_then(|count| u32::try_from(count).ok()))
}

/// The `mediaInfo` block of a title, in the shapes Seerr can send it.
#[derive(Debug, Default)]
enum Availability {
    /// Seerr sent no block, or a null one: nobody requested the title.
    #[default]
    Absent,
    /// Seerr sent a block the tool can read.
    Readable(MediaInfo),
    /// Seerr sent something else, so the availability is unknown.
    Unreadable,
}

/// Reads the `mediaInfo` block. Missing or null is absence; an object is
/// read leniently; anything else is unreadable.
fn lenient_availability<'de, D>(deserializer: D) -> Result<Availability, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(Availability::Absent),
        Value::Object(_) => match serde_json::from_value::<MediaInfo>(value) {
            Ok(info) => Ok(Availability::Readable(info)),
            Err(_) => Ok(Availability::Unreadable),
        },
        _ => Ok(Availability::Unreadable),
    }
}

/// The base of every dedupe result: the title as given, and whether it
/// can be requested, null until decided.
fn base_entry(title: &Title) -> serde_json::Map<String, Value> {
    let mut entry = serde_json::Map::new();
    entry.insert("title".to_owned(), json!(title.title));
    entry.insert("canRequest".to_owned(), Value::Null);
    entry
}

/// A title that couldn't be checked at all: no reason, just the error.
fn error_entry(title: &Title, error: String) -> Value {
    let mut entry = base_entry(title);
    entry.insert("error".to_owned(), json!(error));
    Value::Object(entry)
}

/// Several search results could be the title. The assistant should ask
/// the user which one they meant. When search entries couldn't be read,
/// it says so beside them.
fn ambiguous_entry(title: &Title, candidates: &[Candidate], unreadable: usize) -> Value {
    let mut entry = base_entry(title);
    entry.insert("reason".to_owned(), json!("AMBIGUOUS"));
    entry.insert("candidates".to_owned(), candidates_json(candidates));
    if unreadable > 0 {
        entry.insert("unreadable".to_owned(), json!(unreadable));
    }
    Value::Object(entry)
}

/// No search result is the title. The candidates, when there are any,
/// may help the assistant ask the user.
fn not_found_entry(title: &Title, candidates: &[Candidate]) -> Value {
    let mut entry = base_entry(title);
    entry.insert("reason".to_owned(), json!("NOT_FOUND"));
    if !candidates.is_empty() {
        entry.insert("candidates".to_owned(), candidates_json(candidates));
    }
    Value::Object(entry)
}

/// Unreadable search entries could hide the title: claim nothing, and
/// let the candidates, when there are any, help the assistant ask the
/// user.
fn unknown_entry(title: &Title, candidates: &[Candidate], unreadable: usize) -> Value {
    let mut entry = base_entry(title);
    entry.insert("reason".to_owned(), json!("UNKNOWN"));
    entry.insert("unreadable".to_owned(), json!(unreadable));
    if !candidates.is_empty() {
        entry.insert("candidates".to_owned(), candidates_json(candidates));
    }
    Value::Object(entry)
}

fn candidates_json(candidates: &[Candidate]) -> Value {
    json!(candidates.iter().map(Candidate::json).collect::<Vec<_>>())
}

/// The result for a chosen match: whether it can be requested, and why.
fn matched_entry(title: &Title, candidate: &Candidate, details: &Details) -> Value {
    let mut entry = base_entry(title);
    entry.insert("tmdbId".to_owned(), json!(candidate.tmdb_id));
    entry.insert("mediaType".to_owned(), json!(candidate.media_type));
    entry.insert("matchedTitle".to_owned(), json!(candidate.title));
    entry.insert("year".to_owned(), json!(candidate.year));

    // A mediaInfo Seerr didn't shape as expected: never claim the title
    // can be requested.
    let info = match &details.media_info {
        Availability::Unreadable => {
            entry.insert("reason".to_owned(), json!("UNKNOWN"));
            entry.insert("status".to_owned(), json!(MediaStatus::Unknown));
            return Value::Object(entry);
        }
        Availability::Absent => None,
        Availability::Readable(info) => Some(info),
    };

    // A blocklisted show blocks every request, whatever the quality, as
    // in request_media.
    if info.is_some_and(|info| info.status == Some(MediaStatus::Blocklisted)) {
        entry.insert("reason".to_owned(), json!("BLOCKLISTED"));
        entry.insert("status".to_owned(), json!(MediaStatus::Blocklisted));
        entry.insert("canRequest".to_owned(), json!(false));
        return Value::Object(entry);
    }

    let status = |is_4k: bool| match info {
        Some(info) => info.status_for(is_4k),
        None => MediaStatus::NotRequested,
    };

    match (candidate.media_type, title.season) {
        (MediaType::Movie, _) => {
            let status = status(title.is_4k);
            entry.insert("status".to_owned(), json!(status));
            let (reason, can_request) = match status {
                MediaStatus::NotRequested | MediaStatus::Deleted => {
                    ("AVAILABLE_FOR_REQUEST", Some(true))
                }
                MediaStatus::Available => ("ALREADY_AVAILABLE", Some(false)),
                MediaStatus::Pending
                | MediaStatus::Processing
                | MediaStatus::PartiallyAvailable => ("ALREADY_REQUESTED", Some(false)),
                MediaStatus::Blocklisted => ("BLOCKLISTED", Some(false)),
                MediaStatus::Unknown => ("UNKNOWN", None),
            };
            entry.insert("reason".to_owned(), json!(reason));
            if let Some(can_request) = can_request {
                entry.insert("canRequest".to_owned(), json!(can_request));
            }
        }
        (MediaType::Tv, None) => {
            let status = status(title.is_4k);
            entry.insert("status".to_owned(), json!(status));
            // Statuses that decide the show whatever its seasons hold.
            match status {
                MediaStatus::Available => {
                    entry.insert("reason".to_owned(), json!("ALREADY_AVAILABLE"));
                    entry.insert("canRequest".to_owned(), json!(false));
                }
                MediaStatus::Blocklisted => {
                    entry.insert("reason".to_owned(), json!("BLOCKLISTED"));
                    entry.insert("canRequest".to_owned(), json!(false));
                }
                MediaStatus::Unknown => {
                    entry.insert("reason".to_owned(), json!("UNKNOWN"));
                }
                // Not requested, deleted, or a request in progress: what
                // the seasons leave decides.
                _ => {
                    let seasons = show_seasons(details, title.is_4k);
                    if !seasons.requestable.is_empty() {
                        entry.insert("reason".to_owned(), json!("AVAILABLE_FOR_REQUEST"));
                        entry.insert("canRequest".to_owned(), json!(true));
                        entry.insert("requestableSeasons".to_owned(), json!(seasons.requestable));
                        if !seasons.unknown.is_empty() {
                            entry.insert("unknownSeasons".to_owned(), json!(seasons.unknown));
                        }
                    } else if seasons.unreadable {
                        // Nothing is known to be requestable, but
                        // something couldn't be read: a season that
                        // looks covered might not be, and one that
                        // looks missing might be there.
                        entry.insert("reason".to_owned(), json!("UNKNOWN"));
                        if !seasons.unknown.is_empty() {
                            entry.insert("unknownSeasons".to_owned(), json!(seasons.unknown));
                        }
                    } else if !seasons.covered.is_empty() {
                        // Regular seasons with episodes exist, and all
                        // of them are covered.
                        entry.insert("reason".to_owned(), json!("ALREADY_REQUESTED"));
                        entry.insert("canRequest".to_owned(), json!(false));
                    } else {
                        // The show has no regular seasons with episodes.
                        entry.insert("reason".to_owned(), json!("NOTHING_TO_REQUEST"));
                        entry.insert("canRequest".to_owned(), json!(false));
                    }
                }
            }
        }
        (MediaType::Tv, Some(season)) => {
            let season = season as i64;
            // The season has to exist on the show first, and the show's
            // list has to be trustworthy enough to prove it.
            if !details
                .season_list
                .seasons
                .iter()
                .any(|listed| listed.season_number == season)
            {
                if details.season_list.trustworthy {
                    entry.insert("reason".to_owned(), json!("SEASON_NOT_FOUND"));
                    entry.insert("canRequest".to_owned(), json!(false));
                } else {
                    // The list couldn't be read all the way: the season
                    // might be on the show after all.
                    entry.insert("reason".to_owned(), json!("UNKNOWN"));
                }
                return Value::Object(entry);
            }
            // What the readable parts prove comes first; anything
            // unreadable on the way makes the rest a guess.
            let written = match info {
                Some(info) => info.season_status_for(season, title.is_4k),
                None => None,
            };
            if written == Some(MediaStatus::Available) {
                entry.insert("reason".to_owned(), json!("SEASON_AVAILABLE"));
                entry.insert("canRequest".to_owned(), json!(false));
                return Value::Object(entry);
            }
            if info.is_some_and(|info| info.season_covered(season, title.is_4k)) {
                // Any other status, or a request, covers the season.
                entry.insert("reason".to_owned(), json!("SEASON_REQUESTED"));
                entry.insert("canRequest".to_owned(), json!(false));
                return Value::Object(entry);
            }
            let unreadable = match info {
                None => false,
                Some(info) => {
                    written == Some(MediaStatus::Unknown)
                        || info.seasons_loss.lost()
                        || info.requests_loss.lost()
                        || info.requested_seasons_loss.lost()
                }
            };
            if unreadable {
                entry.insert("reason".to_owned(), json!("UNKNOWN"));
            } else {
                entry.insert("reason".to_owned(), json!("AVAILABLE_FOR_REQUEST"));
                entry.insert("canRequest".to_owned(), json!(true));
            }
        }
    }
    Value::Object(entry)
}

/// What a show's seasons leave for one quality, worked out season by
/// season. Specials (season 0) are never requestable, and a season whose
/// episodes or status couldn't be read is undetermined, not free.
struct ShowSeasons {
    /// Regular seasons with episodes that can be requested.
    requestable: Vec<i64>,
    /// Regular seasons with episodes that are already covered.
    covered: Vec<i64>,
    /// Seasons that couldn't be determined, by number.
    unknown: Vec<i64>,
    /// Whether anything on the way couldn't be read: the show's season
    /// list itself, a season's episode count or status, or the
    /// availability block's lists.
    unreadable: bool,
}

fn show_seasons(details: &Details, is_4k: bool) -> ShowSeasons {
    let mut requestable = Vec::new();
    let mut covered = Vec::new();
    let mut unknown = Vec::new();
    let mut unreadable = !details.season_list.trustworthy;
    for season in &details.season_list.seasons {
        if season.season_number == 0 {
            // Specials are never requestable.
            continue;
        }
        match season.episode_count {
            // A count that can't be read is not a count of none.
            None => {
                unknown.push(season.season_number);
                unreadable = true;
            }
            Some(0) => {}
            Some(_) => match season_fate(details, season.season_number, is_4k) {
                Fate::Requestable => requestable.push(season.season_number),
                Fate::Covered => covered.push(season.season_number),
                Fate::Undetermined => {
                    unknown.push(season.season_number);
                    unreadable = true;
                }
            },
        }
    }
    ShowSeasons {
        requestable,
        covered,
        unknown,
        unreadable,
    }
}

/// What one season of a show leaves for one quality.
enum Fate {
    /// Nothing readable says the season is taken.
    Requestable,
    /// Its status, or a request, covers it.
    Covered,
    /// Something about the season couldn't be read.
    Undetermined,
}

/// One season's fate, from what can be read. What a readable part proves
/// comes first; anything unreadable on the way makes the rest a guess.
fn season_fate(details: &Details, season_number: i64, is_4k: bool) -> Fate {
    let info = match &details.media_info {
        Availability::Unreadable => return Fate::Undetermined,
        Availability::Absent => None,
        Availability::Readable(info) => Some(info),
    };
    let written = info.and_then(|info| info.season_status_for(season_number, is_4k));
    if written == Some(MediaStatus::Available) {
        return Fate::Covered;
    }
    if info.is_some_and(|info| info.season_covered(season_number, is_4k)) {
        return Fate::Covered;
    }
    match info {
        None => Fate::Requestable,
        Some(info) => {
            if written == Some(MediaStatus::Unknown)
                || info.seasons_loss.lost()
                || info.requests_loss.lost()
                || info.requested_seasons_loss.lost()
            {
                Fate::Undetermined
            } else {
                Fate::Requestable
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        seerr::{Seerr, Session},
    };
    use axum::extract::{Path, State};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    /// A fake Seerr whose searches for "slow" sleep for `search_delay`, and
    /// whose details for id 42 sleep for `details_delay`, so a batch with a
    /// short limit keeps the fast calls and cancels the slow ones.
    async fn fake_seerr(search_delay: Duration, details_delay: Duration) -> UserClient {
        type Delays = (Duration, Duration);

        async fn search(State(delays): State<Delays>, uri: axum::http::Uri) -> axum::Json<Value> {
            // The answer's title is the query itself, so a dedupe test's
            // title matches the one result and reaches the details phase.
            let query = uri.query().and_then(|query| {
                url::form_urlencoded::parse(query.as_bytes())
                    .find(|(name, _)| name == "query")
                    .map(|(_, value)| value.into_owned())
            });
            if query.as_deref().is_some_and(|query| query.contains("slow")) {
                tokio::time::sleep(delays.0).await;
            }
            let title = query.unwrap_or_else(|| "Fight Club".to_owned());
            axum::Json(json!({
                "page": 1,
                "totalPages": 1,
                "results": [
                    { "id": 42, "mediaType": "movie", "title": title, "releaseDate": "1999-10-15" },
                ],
            }))
        }

        async fn movie(State(delays): State<Delays>, Path(id): Path<u64>) -> axum::Json<Value> {
            if id == 42 {
                tokio::time::sleep(delays.1).await;
            }
            axum::Json(json!({ "id": 42, "title": "Fight Club", "mediaInfo": {} }))
        }

        let app = axum::Router::new()
            .route("/api/v1/search", axum::routing::get(search))
            .route("/api/v1/movie/{id}", axum::routing::get(movie))
            .with_state((search_delay, details_delay));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener binds");
        let addr = listener.local_addr().expect("local address");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("fake Seerr runs");
        });

        let config = Config::new(&format!("http://{addr}"), "https://mcp.example.com", 0)
            .expect("valid config");
        let seerr = Seerr::new(&config).expect("client builds");
        let token = URL_SAFE_NO_PAD.encode("s%3Atest.sig");
        let session = Session::from_token(&token).expect("test session");
        seerr.as_user(session)
    }

    #[tokio::test]
    async fn a_batch_past_its_limit_keeps_fast_searches_and_cancels_slow_ones() {
        let client = fake_seerr(Duration::from_secs(10), Duration::ZERO).await;
        let queries = vec!["slow one".to_owned(), "fast one".to_owned()];

        let fetched = search_all(
            &client,
            &queries,
            1,
            None,
            Duration::from_millis(200),
            TOO_SLOW,
        )
        .await;

        match &fetched[0] {
            Err(error) => assert_eq!(error.to_string(), TOO_SLOW),
            Ok(_) => panic!("the slow search should be cancelled"),
        }
        assert!(
            matches!(&fetched[1], Ok(response) if !response.results.is_empty()),
            "the fast search kept its answer"
        );
    }

    /// The title the dedupe limit tests check: its search is slow.
    fn slow_title() -> Title {
        Title {
            title: "slow one".to_owned(),
            media_type: None,
            year: None,
            season: None,
            is_4k: false,
        }
    }

    #[tokio::test]
    async fn a_dedupe_search_past_the_limit_says_the_title_wasn_checked() {
        let client = fake_seerr(Duration::from_secs(10), Duration::ZERO).await;
        let titles = [slow_title()];

        let output = dedupe(&client, &titles, None, Duration::from_millis(200))
            .await
            .expect("the dedupe itself works");

        let entry = &output["results"][0];
        let error = entry["error"].as_str().expect("the cancelled search");
        assert!(
            error.contains("this title wasn't checked"),
            "the dedupe wording, got: {error}"
        );
        assert_eq!(output["summary"]["unknown"], json!(1));
    }

    #[tokio::test]
    async fn the_dedupe_phases_share_one_limit() {
        // The search takes 400ms of a 700ms limit, so the details phase
        // has about 300ms left, and its 500ms fetch is cut off. If the
        // details phase got a fresh limit instead, the fetch would
        // finish and the title would come back checked.
        let client = fake_seerr(Duration::from_millis(400), Duration::from_millis(500)).await;
        let titles = [slow_title()];

        let output = dedupe(&client, &titles, None, Duration::from_millis(700))
            .await
            .expect("the dedupe itself works");

        let entry = &output["results"][0];
        assert!(
            entry["error"]
                .as_str()
                .is_some_and(|error| error.contains("this title wasn't checked")),
            "the shared deadline cut the slow details off: {entry}"
        );
    }

    #[test]
    fn titles_are_grouped_ignoring_case_punctuation_and_spaces() {
        assert_eq!(group_key("Fight  Club!"), group_key("fight club"));
        assert_eq!(group_key("Star-Wars"), group_key("Star Wars"));
        assert_ne!(group_key("Fight Club"), group_key("Fight Clubber"));
    }

    #[test]
    fn punctuation_only_titles_keep_their_own_text_as_key() {
        // They all normalize to nothing, so the trimmed, lowercased text
        // takes over: "$" matches "$", but never "???".
        assert_eq!(group_key("$"), group_key(" $ "));
        assert_ne!(group_key("$"), group_key("???"));
        assert_ne!(group_key("!!!"), group_key("??"));
    }

    #[test]
    fn accents_match_in_one_unicode_form_but_stay_different() {
        // The same title written precomposed and with a combining accent.
        assert_eq!(group_key("Caf\u{e9}x"), group_key("Cafe\u{0301}x"));
        // Stripping accents would merge these; they stay apart.
        assert_ne!(group_key("Cafe"), group_key("Caf\u{e9}"));
    }
}
