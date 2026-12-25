//! The `get_media_requests` tool: read one request or a page of them. Every
//! call is a GET; nothing here changes data.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use crate::{
    seerr::UserClient,
    tools::{
        ToolError,
        media::{MediaStatus, MediaType, RequestStatus, RequestedSeason, tolerant_list},
    },
};

/// Seerr's own default page size is 10, so the tool always sends `take`.
const DEFAULT_TAKE: u32 = 20;
/// How many requests one summary call reads.
const SUMMARY_TAKE: u32 = 1000;
/// The most titles looked up at the same time.
const MAX_LOOKUPS: usize = 5;
/// One title lookup retries slow reads, so it can take about a minute, and a
/// page can need a hundred of them. All of one call's lookups get this limit
/// together; whatever hasn't arrived by then stays null.
const TITLE_LOOKUPS_LIMIT: Duration = Duration::from_secs(20);
/// Shown when the lookup limit cuts the batch short.
const SLOW_TITLES_NOTE: &str = "Some titles are missing because Seerr was slow.";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// "get" for one request by its id, "list" for a page of requests.
    pub action: Action,
    /// The id of the request. Required for get, not allowed for list.
    pub request_id: Option<u64>,
    /// Which requests to list. Only for list. Seerr never includes requests
    /// whose media is blocklisted, whatever the filter, and shows declined
    /// requests only under "all".
    pub filter: Option<Filter>,
    /// Sort order. Only for list.
    pub sort: Option<Sort>,
    /// How many requests to return, 1 to 100. Only for list.
    pub take: Option<u32>,
    /// How many requests to skip first. Only for list.
    pub skip: Option<u32>,
    /// Count every request by status instead of returning a page. Only for
    /// list, and then without take or skip.
    pub summary: Option<bool>,
    /// How much detail each request gets.
    pub format: Option<Format>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Get,
    List,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    All,
    Pending,
    Approved,
    Available,
    Processing,
    Unavailable,
    Failed,
}

impl Filter {
    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Available => "available",
            Self::Processing => "processing",
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    Added,
    Modified,
}

impl Sort {
    fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Compact,
    Standard,
    Full,
}

/// Rejects input that can't be handled, before any call to Seerr.
fn validate(input: &Input) -> Result<(), ToolError> {
    match input.action {
        Action::Get => {
            match input.request_id {
                None => return Err(ToolError::Input("requestId is required for get".into())),
                Some(0) => {
                    return Err(ToolError::Input(
                        "requestId must be a positive number".into(),
                    ));
                }
                Some(_) => {}
            }
            for (name, given) in [
                ("filter", input.filter.is_some()),
                ("sort", input.sort.is_some()),
                ("take", input.take.is_some()),
                ("skip", input.skip.is_some()),
                ("summary", input.summary.is_some()),
            ] {
                if given {
                    return Err(ToolError::Input(format!("{name} is only for list")));
                }
            }
        }
        Action::List => {
            if input.request_id.is_some() {
                return Err(ToolError::Input("requestId is only for get".into()));
            }
            if let Some(take) = input.take
                && !(1..=100).contains(&take)
            {
                return Err(ToolError::Input("take must be between 1 and 100".into()));
            }
            if input.summary == Some(true) && (input.take.is_some() || input.skip.is_some()) {
                return Err(ToolError::Input(
                    "take and skip are not allowed with summary, which covers everything".into(),
                ));
            }
        }
    }
    Ok(())
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    validate(&input)?;
    match input.action {
        Action::Get => get_one(client, &input).await,
        Action::List if input.summary == Some(true) => summary(client, &input).await,
        Action::List => list(client, &input).await,
    }
}

async fn get_one(client: &UserClient, input: &Input) -> Result<Value, ToolError> {
    let id = input
        .request_id
        .expect("validate rejects get without a requestId");
    let request: SeerrRequest = client.get(&format!("/request/{id}"), &[]).await?;
    let (titles, cut_short) =
        titles_for(client, std::slice::from_ref(&request), TITLE_LOOKUPS_LIMIT).await;
    let mut output = json!({
        "request": render(&request, input.format.unwrap_or_default(), &titles),
    });
    if cut_short {
        output["note"] = json!(SLOW_TITLES_NOTE);
    }
    Ok(output)
}

async fn list(client: &UserClient, input: &Input) -> Result<Value, ToolError> {
    let filter = input.filter.unwrap_or(Filter::All);
    let sort = input.sort.unwrap_or(Sort::Added);
    let take = input.take.unwrap_or(DEFAULT_TAKE);
    let skip = input.skip.unwrap_or(0);
    let take_str = take.to_string();
    let skip_str = skip.to_string();
    let params = [
        ("filter", filter.as_str()),
        ("sort", sort.as_str()),
        ("take", take_str.as_str()),
        ("skip", skip_str.as_str()),
    ];
    let page: Page = client.get("/request", &params).await?;
    let total = page.page_info.results;
    let results_len = page.results.len() as u64;

    let mut unreadable = 0;
    let requests = page
        .results
        .into_iter()
        .filter_map(
            |entry| match serde_json::from_value::<SeerrRequest>(entry) {
                Ok(request) => Some(request),
                // An entry Seerr didn't shape as expected is dropped, not fatal.
                Err(_) => {
                    unreadable += 1;
                    None
                }
            },
        )
        .collect::<Vec<_>>();

    let (titles, cut_short) = titles_for(client, &requests, TITLE_LOOKUPS_LIMIT).await;
    let format = input.format.unwrap_or_default();
    let requests = requests
        .iter()
        .map(|request| render(request, format, &titles))
        .collect::<Vec<_>>();

    let mut output = json!({
        "requests": requests,
        "total": total,
        "skip": skip,
        "take": take,
        "hasMore": u64::from(skip) + results_len < total,
    });
    if unreadable > 0 {
        output["unreadable"] = json!(unreadable);
    }
    if cut_short {
        output["note"] = json!(SLOW_TITLES_NOTE);
    }
    Ok(output)
}

async fn summary(client: &UserClient, input: &Input) -> Result<Value, ToolError> {
    let filter = input.filter.unwrap_or(Filter::All);
    let take_str = SUMMARY_TAKE.to_string();
    let params = [
        ("filter", filter.as_str()),
        ("take", take_str.as_str()),
        ("skip", "0"),
    ];
    let page: Page = client.get("/request", &params).await?;
    let total = page.page_info.results;

    let mut counts = [0u64; 6];
    let mut unreadable = 0;
    let mut counted = 0u64;
    for entry in page.results {
        match serde_json::from_value::<SeerrRequest>(entry) {
            Ok(request) => {
                counted += 1;
                let status = request.status.unwrap_or(RequestStatus::Unknown);
                if let Some(slot) = STATUS_ORDER.iter().position(|known| *known == status) {
                    counts[slot] += 1;
                }
            }
            Err(_) => unreadable += 1,
        }
    }

    let by_status = STATUS_ORDER
        .iter()
        .zip(counts)
        .map(|(status, count)| (status_name(*status), json!(count)))
        .collect::<Value>();
    let mut output = json!({
        "total": total,
        "counted": counted,
        "complete": total <= counted,
        "byStatus": by_status,
    });
    if unreadable > 0 {
        output["unreadable"] = json!(unreadable);
    }
    Ok(output)
}

const STATUS_ORDER: [RequestStatus; 6] = [
    RequestStatus::Pending,
    RequestStatus::Approved,
    RequestStatus::Declined,
    RequestStatus::Failed,
    RequestStatus::Completed,
    RequestStatus::Unknown,
];

fn status_name(status: RequestStatus) -> &'static str {
    match status {
        RequestStatus::Pending => "pending",
        RequestStatus::Approved => "approved",
        RequestStatus::Declined => "declined",
        RequestStatus::Failed => "failed",
        RequestStatus::Completed => "completed",
        RequestStatus::Unknown => "unknown",
    }
}

/// One page of Seerr's request list. `page_info.results` is the total count;
/// `results` is the page itself. Both are required, because an answer without
/// them would otherwise look like there are no requests.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page_info: PageInfo,
    results: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct PageInfo {
    results: u64,
}

/// One request as Seerr shapes it. An entry that doesn't parse is dropped and
/// counted, never fatal.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrRequest {
    id: u64,
    #[serde(rename = "type")]
    media_type: MediaType,
    media: SeerrMedia,
    #[serde(default)]
    status: Option<RequestStatus>,
    #[serde(default, rename = "is4k")]
    is_4k: bool,
    #[serde(default)]
    requested_by: Option<SeerrUser>,
    #[serde(default)]
    modified_by: Option<SeerrUser>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default, deserialize_with = "tolerant_list")]
    seasons: Vec<RequestedSeason>,
    #[serde(default)]
    server_id: Option<u64>,
    #[serde(default)]
    profile_id: Option<u64>,
    #[serde(default)]
    profile_name: Option<String>,
    #[serde(default)]
    root_folder: Option<String>,
}

/// The media a request points at: its TMDB id and the two quality statuses.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrMedia {
    tmdb_id: u64,
    #[serde(default)]
    status: Option<MediaStatus>,
    #[serde(rename = "status4k", default)]
    status_4k: Option<MediaStatus>,
}

impl SeerrMedia {
    /// The status for the requested quality.
    fn status_for(&self, is_4k: bool) -> MediaStatus {
        let status = if is_4k { self.status_4k } else { self.status };
        status.unwrap_or(MediaStatus::NotRequested)
    }
}

/// A user, read for their display name only. Seerr's user objects also carry
/// email, plexUsername, username, avatar and IDs; none of that is read here,
/// so none of it can leak.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrUser {
    #[serde(default)]
    display_name: Option<String>,
}

/// The label for a user: their display name, or "Unknown user" when Seerr
/// fell back to the email address, or there is no name. `None` only when the
/// user object is absent, e.g. a request that was never modified.
fn user_label(user: Option<&SeerrUser>) -> Option<String> {
    let user = user?;
    let name = user.display_name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.contains('@') {
        Some("Unknown user".to_owned())
    } else {
        Some(name.to_owned())
    }
}

/// A title's name and year, from its details page. A failed lookup leaves
/// both null; that never fails the call.
#[derive(Debug, Default)]
struct Title {
    name: Option<String>,
    year: Option<u16>,
}

/// Seerr's request objects carry no title, only the media type and the TMDB
/// id, so the name and year come from the title's details page. One lookup
/// per distinct title, at most [`MAX_LOOKUPS`] at a time, and the whole batch
/// capped at `limit`: titles that haven't arrived by then stay null. Returns
/// the titles found and whether the limit cut the batch short.
async fn titles_for(
    client: &UserClient,
    requests: &[SeerrRequest],
    limit: Duration,
) -> (HashMap<(MediaType, u64), Title>, bool) {
    let distinct: HashSet<_> = requests
        .iter()
        .map(|request| (request.media_type, request.media.tmdb_id))
        .collect();
    let mut waiting = distinct.into_iter();
    let mut lookups = JoinSet::new();
    let mut titles = HashMap::new();
    let deadline = Instant::now() + limit;
    loop {
        while lookups.len() < MAX_LOOKUPS
            && let Some((media_type, tmdb_id)) = waiting.next()
        {
            let client = client.clone();
            lookups.spawn(async move {
                let title = lookup_title(&client, media_type, tmdb_id).await;
                ((media_type, tmdb_id), title)
            });
        }
        if lookups.is_empty() {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match timeout(remaining, lookups.join_next()).await {
            Err(_) => {
                // Returning drops the set, which cancels every lookup still
                // running. The titles found so far are kept.
                return (titles, true);
            }
            Ok(Some(Ok((key, title)))) => {
                titles.insert(key, title);
            }
            // A lookup that failed leaves its title null, like any other.
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
        }
    }
    (titles, false)
}

async fn lookup_title(client: &UserClient, media_type: MediaType, tmdb_id: u64) -> Title {
    let path = match media_type {
        MediaType::Movie => format!("/movie/{tmdb_id}"),
        MediaType::Tv => format!("/tv/{tmdb_id}"),
    };
    let details: Details = match client.get(&path, &[]).await {
        Ok(details) => details,
        // A title that can't be read doesn't sink the request.
        Err(_) => return Title::default(),
    };
    let name = match media_type {
        MediaType::Movie => details.title.or(details.name),
        MediaType::Tv => details.name.or(details.title),
    };
    let date = match media_type {
        MediaType::Movie => details.release_date.as_deref(),
        MediaType::Tv => details.first_air_date.as_deref(),
    };
    Title {
        name,
        year: date
            .and_then(|date| date.get(..4))
            .and_then(|year| year.parse().ok()),
    }
}

/// What Seerr's movie or TV details page gives us, for the title lookup.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    first_air_date: Option<String>,
}

/// One request in the tool's output. Never the raw Seerr object: only the
/// fields the format allows, with the title looked up and each user reduced
/// to a display name.
fn render(
    request: &SeerrRequest,
    format: Format,
    titles: &HashMap<(MediaType, u64), Title>,
) -> Value {
    let title = titles.get(&(request.media_type, request.media.tmdb_id));
    let mut out = json!({
        "requestId": request.id,
        "mediaType": request.media_type,
        "tmdbId": request.media.tmdb_id,
        "title": title.and_then(|title| title.name.clone()),
        "year": title.and_then(|title| title.year),
        "is4k": request.is_4k,
        "status": request.status.unwrap_or(RequestStatus::Unknown),
        "mediaStatus": request.media.status_for(request.is_4k),
        "requestedBy": user_label(request.requested_by.as_ref()),
    });
    if request.media_type == MediaType::Tv {
        out["seasons"] = json!(
            request
                .seasons
                .iter()
                .map(|season| season.season_number)
                .collect::<Vec<_>>()
        );
    }
    if matches!(format, Format::Standard | Format::Full) {
        out["createdAt"] = json!(request.created_at);
        out["updatedAt"] = json!(request.updated_at);
        out["modifiedBy"] = json!(user_label(request.modified_by.as_ref()));
    }
    if format == Format::Full {
        out["serverId"] = json!(request.server_id);
        out["profileId"] = json!(request.profile_id);
        // Only the list endpoint sends profileName; leave the field out when
        // Seerr didn't, rather than answering null.
        if let Some(name) = &request.profile_name {
            out["profileName"] = json!(name);
        }
        out["rootFolder"] = json!(request.root_folder);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use axum::{Json, Router, extract::Path, routing::get};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use tokio::net::TcpListener;

    use super::*;
    use crate::config::Config;
    use crate::seerr::{Seerr, Session};

    /// A stand-in Seerr whose details pages for the ids in `slow` take five
    /// seconds and every other page answers at once. Returns a client for it.
    async fn stand_in_seerr(slow: &[u64]) -> UserClient {
        let slow = Arc::new(slow.to_vec());
        let app = Router::new().route(
            "/api/v1/movie/{id}",
            get({
                let slow = slow.clone();
                move |Path(id): Path<u64>| {
                    let slow = slow.clone();
                    async move {
                        if slow.contains(&id) {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                        Json(json!({
                            "title": "Fight Club",
                            "releaseDate": "1999-10-15",
                        }))
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let config = Config::new(&format!("http://{addr}"), "https://mcp.example.com", 0)
            .expect("valid config");
        let seerr = Seerr::new(&config).expect("Seerr client builds");
        let token = URL_SAFE_NO_PAD.encode("s%3Atest.sig");
        let session = Session::from_token(&token).expect("test session parses");
        seerr.as_user(session)
    }

    fn request(tmdb_id: u64) -> SeerrRequest {
        serde_json::from_value(json!({
            "id": tmdb_id,
            "type": "movie",
            "media": { "tmdbId": tmdb_id },
        }))
        .expect("request fixture parses")
    }

    #[tokio::test]
    async fn the_limit_cuts_lookups_short_and_keeps_what_arrived() {
        // Ids 1 and 2 answer at once; id 3 hangs for five seconds.
        let client = stand_in_seerr(&[3]).await;
        let requests = vec![request(1), request(2), request(3)];

        let started = Instant::now();
        let (titles, cut_short) = titles_for(&client, &requests, Duration::from_millis(500)).await;
        let elapsed = started.elapsed();

        assert!(
            cut_short,
            "the hanging lookup did not finish, so the limit must cut the batch short"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the limit did not stop the wait: {elapsed:?}"
        );
        assert_eq!(titles.len(), 2, "the two titles that arrived are kept");
        assert_eq!(
            titles
                .get(&(MediaType::Movie, 1))
                .and_then(|title| title.name.as_deref()),
            Some("Fight Club")
        );
        assert!(
            !titles.contains_key(&(MediaType::Movie, 3)),
            "the unfinished lookup stays null"
        );
    }

    #[tokio::test]
    async fn a_batch_that_finishes_in_time_is_not_cut_short() {
        let client = stand_in_seerr(&[]).await;
        let requests = vec![request(1), request(2)];

        let (titles, cut_short) = titles_for(&client, &requests, Duration::from_secs(5)).await;

        assert!(!cut_short, "everything arrived within the limit");
        assert_eq!(titles.len(), 2);
    }
}
