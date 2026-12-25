//! The `request_media` tool: request a movie or TV seasons on Seerr, as the
//! signed-in user. The POST is never retried, because the first attempt may
//! have worked.

use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::{
    seerr::{SeerrError, UserClient},
    tools::{
        ToolError,
        media::{MediaInfo, MediaStatus, MediaType, RequestStatus},
    },
};

/// A TV request covering more episodes than this needs the user's
/// confirmation first.
const CONFIRM_AFTER_EPISODES: u32 = 24;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// The kind of media to request, for one title.
    pub media_type: Option<MediaType>,
    /// The TMDB id of the title, from search_media, for one title.
    pub media_id: Option<u64>,
    /// 1 to 20 titles to request, each with its own `mediaType`, `mediaId`,
    /// `seasons` and `is4k`.
    pub items: Option<Vec<Item>>,
    /// The TV seasons to request: season numbers, or "all" for every season
    /// except specials. Required for TV; not allowed for movies. For one
    /// title only.
    pub seasons: Option<Seasons>,
    /// Request the 4K version instead of the regular one. For one title only.
    #[serde(default)]
    pub is_4k: bool,
    /// Report what would be requested without requesting it. Covers the
    /// whole call.
    #[serde(default)]
    pub dry_run: bool,
    /// Set after asking the user, when the whole call would request more
    /// than 24 TV episodes.
    #[serde(default)]
    pub confirmed: bool,
}

/// One title in a batch: the same fields as a single-title request, minus
/// `dryRun` and `confirmed`, which cover the whole call.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Item {
    /// The kind of media to request.
    pub media_type: MediaType,
    /// The TMDB id of the title, from search_media.
    pub media_id: u64,
    /// The TV seasons to request: season numbers, or "all" for every season
    /// except specials. Required for TV; not allowed for movies.
    pub seasons: Option<Seasons>,
    /// Request the 4K version instead of the regular one.
    #[serde(default)]
    pub is_4k: bool,
}

/// The most titles one batch may carry.
const MAX_ITEMS: usize = 20;
/// The most titles planned at the same time in a batch.
const MAX_IN_FLIGHT: usize = 5;
/// How long a batch may spend planning and posting in total before leaving
/// the rest of the titles alone.
const BATCH_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// The error for a title whose planning the batch limit cancelled.
const TOO_SLOW: &str =
    "Seerr was too slow, so this title wasn't checked. Try again with fewer titles";

/// The word "all" for a TV's seasons: every season except specials.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum All {
    All,
}

/// Season numbers, or the word "all".
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Seasons {
    All(All),
    Numbers(Vec<i64>),
}

/// What a title's details endpoint gives us, for either media type.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    /// The title's id. The lookup only trusts an answer whose id is the
    /// number that was asked for, so this stays strict: anything else
    /// fails the deserialization, which the client reports as
    /// `SeerrError::BadResponse`.
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    first_air_date: Option<String>,
    #[serde(default, deserialize_with = "season_list")]
    seasons: SeasonList,
    #[serde(default, deserialize_with = "lenient_media_info")]
    media_info: Option<MediaInfo>,
}

/// The mediaInfo block, or nothing when it isn't a block Seerr shapes, so
/// one odd field can't sink the call.
fn lenient_media_info<'de, D>(deserializer: D) -> Result<Option<MediaInfo>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if !value.is_object() {
        return Ok(None);
    }
    Ok(serde_json::from_value(value).ok())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Season {
    season_number: i64,
    /// Null, missing, garbage, or too large: unreadable, so `None`, and
    /// the season stays requestable by number. A real 0 stays `Some(0)`,
    /// the only count that excludes a season from "all".
    #[serde(default, deserialize_with = "lenient_count")]
    episode_count: Option<u32>,
}

/// A count Seerr may send as null, missing, garbage, or too large; those
/// are unreadable, so `None`. Never a plausible zero.
fn lenient_count<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?
        .as_u64()
        .and_then(|count| u32::try_from(count).ok()))
}

/// Seerr's `seasons` field for a show: the entries that could be read,
/// how many entries could not, and whether the field was a list at all.
/// Missing, null, or a value that isn't a list leaves `is_list` false,
/// which the TV planning turns into an error rather than "no seasons".
#[derive(Debug, Default)]
struct SeasonList {
    is_list: bool,
    readable: Vec<Season>,
    unreadable: usize,
}

fn season_list<'de, D>(deserializer: D) -> Result<SeasonList, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let Value::Array(items) = value else {
        return Ok(SeasonList::default());
    };
    let mut list = SeasonList {
        is_list: true,
        ..Default::default()
    };
    for item in items {
        match serde_json::from_value::<Season>(item) {
            Ok(season) => list.readable.push(season),
            Err(_) => list.unreadable += 1,
        }
    }
    Ok(list)
}

/// The part of Seerr's answer to `POST /request` that we report.
#[derive(Debug, Default, Deserialize)]
struct Created {
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    status: Option<RequestStatus>,
    #[serde(default, rename = "requestedBy")]
    requested_by: Option<RequestedBy>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestedBy {
    #[serde(default)]
    display_name: Option<String>,
}

/// What a title's request produced: the fields a single title's output
/// carries, plus `error` and `notAttempted` for the batch cases.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    year: Option<u16>,
    media_type: MediaType,
    tmdb_id: u64,
    is_4k: bool,
    /// Whether the request went through. Null when the answer left the
    /// outcome unclear: the request may still have gone through.
    requested: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// Why this title was not requested, when Seerr or the lookup said so
    /// clearly. Never shown for a single title, which reports failures as
    /// call errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    needs_confirmation: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seasons: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped_seasons: Option<Vec<i64>>,
    /// How many planned seasons have an episode count Seerr couldn't
    /// read. The confirmation and dry-run wording counts them; they are
    /// not part of the per-item output.
    #[serde(skip)]
    known_episodes: u32,
    #[serde(skip)]
    unknown_episodes: usize,
    /// The episodes the plan would request: null when a planned season's
    /// count was unreadable, left out for movies.
    #[serde(skip_serializing_if = "episodes_left_out")]
    episodes: Episodes,
    /// How many of the show's season entries couldn't be read at all.
    /// Left out when zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    unreadable_seasons: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_status: Option<RequestStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    requested_by: Option<String>,
    /// Set when the batch stopped before reaching this title, so nothing
    /// was attempted for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    not_attempted: Option<bool>,
}

/// The batch counts. With `dryRun` or `needsConfirmation`, the items that
/// would be requested are counted in `wouldRequest` instead of being
/// requested, and every count adds up to `total`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchSummary {
    total: usize,
    requested: usize,
    skipped: usize,
    failed: usize,
    unclear: usize,
    not_attempted: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    would_request: Option<usize>,
}

/// The note for a batch that stopped before reaching every title, saying
/// which kind of stop it was.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchNote {
    reason: &'static str,
    message: String,
}

/// The batch output: one result per title, in input order, plus the counts
/// and, when the batch stopped early, the note.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchOutput {
    results: Vec<serde_json::Value>,
    summary: BatchSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    needs_confirmation: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<BatchNote>,
}

impl From<Output> for Value {
    fn from(output: Output) -> Self {
        serde_json::to_value(output).expect("the output serializes")
    }
}

/// The `episodes` field of one result: a count, null when a planned
/// season's count was unreadable, or left out entirely, which movies do.
#[derive(Clone, Debug, Default)]
enum Episodes {
    /// The field stays out of the output.
    #[default]
    LeftOut,
    /// The field is the episode count.
    Known(u32),
    /// The field is null: a planned season's count was unreadable, so
    /// the real total may be higher.
    Unknown,
}

fn episodes_left_out(episodes: &Episodes) -> bool {
    matches!(episodes, Episodes::LeftOut)
}

impl Serialize for Episodes {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            // Never reached: LeftOut is skipped before serializing.
            Episodes::LeftOut => serializer.serialize_none(),
            Episodes::Known(count) => count.serialize(serializer),
            Episodes::Unknown => serializer.serialize_none(),
        }
    }
}

/// What one call asks for: one title, or a batch of them.
enum Title {
    Single {
        media_type: MediaType,
        media_id: u64,
        seasons: Option<Seasons>,
        is_4k: bool,
    },
    Batch(Vec<Item>),
}

/// Rejects input that can't be handled, before any call to Seerr. A batch
/// item that breaks a single-title rule fails the whole call, so no Seerr
/// call is made for any item.
fn items(input: &Input) -> Result<Title, ToolError> {
    let single_fields =
        input.media_type.is_some() || input.media_id.is_some() || input.seasons.is_some();
    match (&input.media_type, &input.media_id, &input.items) {
        (Some(media_type), Some(media_id), None) => {
            validate(*media_type, *media_id, input.seasons.as_ref())?;
            Ok(Title::Single {
                media_type: *media_type,
                media_id: *media_id,
                seasons: input.seasons.clone(),
                is_4k: input.is_4k,
            })
        }
        (Some(_), None, None) | (None, Some(_), None) => Err(ToolError::Input(
            "a single title needs both mediaType and mediaId".into(),
        )),
        (None, None, Some(items)) => {
            if items.is_empty() {
                return Err(ToolError::Input("items must not be empty".into()));
            }
            if items.len() > MAX_ITEMS {
                return Err(ToolError::Input(format!(
                    "items must not hold more than {MAX_ITEMS} titles"
                )));
            }
            let mut seen: Vec<(MediaType, u64, bool)> = Vec::new();
            for item in items {
                validate(item.media_type, item.media_id, item.seasons.as_ref())?;
                let key = (item.media_type, item.media_id, item.is_4k);
                if seen.contains(&key) {
                    return Err(ToolError::Input(format!(
                        "the same title appears twice ({} {}{}); combine its seasons into one item",
                        media_word(key.0),
                        key.1,
                        if key.2 { " (4K)" } else { "" }
                    )));
                }
                seen.push(key);
            }
            if single_fields || input.is_4k {
                return Err(ToolError::Input(
                    "give either mediaType with mediaId and seasons, or items, not both".into(),
                ));
            }
            Ok(Title::Batch(items.clone()))
        }
        (None, None, None) => Err(ToolError::Input(
            "name one title with mediaType and mediaId, or a batch with items".into(),
        )),
        (_, _, _) => Err(ToolError::Input(
            "give either mediaType with mediaId, or items, not both".into(),
        )),
    }
}

fn media_word(media_type: MediaType) -> &'static str {
    match media_type {
        MediaType::Movie => "movie",
        MediaType::Tv => "tv show",
    }
}

/// The rules every title must follow, for one title and for each batch item.
fn validate(
    media_type: MediaType,
    media_id: u64,
    seasons: Option<&Seasons>,
) -> Result<(), ToolError> {
    if media_id == 0 {
        return Err(ToolError::Input(
            "mediaId must be a positive TMDB id".into(),
        ));
    }
    match (media_type, seasons) {
        (MediaType::Movie, Some(_)) => {
            Err(ToolError::Input("seasons are only for TV shows".into()))
        }
        (MediaType::Tv, None) => Err(ToolError::Input("seasons are required for TV shows".into())),
        (MediaType::Tv, Some(Seasons::Numbers(numbers))) if numbers.is_empty() => Err(
            ToolError::Input("the seasons list is empty; name the seasons to request".into()),
        ),
        _ => Ok(()),
    }
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    run_batched(client, input, BATCH_WAIT).await
}

/// The whole call: one title keeps its single-title output, a batch plans
/// every title first and posts them one at a time. The wait limit is a
/// parameter so the time-limit test can use a short one.
async fn run_batched(
    client: &UserClient,
    input: Input,
    wait_limit: std::time::Duration,
) -> Result<Value, ToolError> {
    match items(&input)? {
        Title::Single {
            media_type,
            media_id,
            seasons,
            is_4k,
        } => {
            let single = Single {
                media_type,
                media_id,
                seasons,
                is_4k,
            };
            let plan = plan_one(client, &single).await?;
            Ok(single_output(client, single, plan, &input).await?.into())
        }
        Title::Batch(list) => {
            // One limit for the whole call, from its start: planning and
            // posting share it.
            let deadline = tokio::time::Instant::now() + wait_limit;
            let mut batch =
                Batch::new(client, list, input.dry_run, input.confirmed, deadline).await;
            Ok(batch.finish().await?.into())
        }
    }
}

/// One title as given: what to look up and what the POST body carries.
#[derive(Clone)]
struct Single {
    media_type: MediaType,
    media_id: u64,
    seasons: Option<Seasons>,
    is_4k: bool,
}

/// The POST body for one title: what planning worked out, not what the user
/// asked for, so covered seasons are left out.
fn request_body(
    media_type: MediaType,
    media_id: u64,
    is_4k: bool,
    planned: Option<&[i64]>,
) -> Value {
    let mut body = json!({
        "mediaType": media_type,
        "mediaId": media_id,
        "is4k": is_4k,
    });
    if let Some(planned) = planned {
        body["seasons"] = json!(planned);
    }
    body
}

/// What planning one title produced.
enum Plan {
    /// Nothing to request: blocklisted, already available, or every season
    /// already covered. `output` carries the reason.
    Skip(Output),
    /// Worth requesting, unless the call says otherwise. `output` carries
    /// the seasons and episode count; the POST has not happened.
    Request(Output),
}

/// Plans one title: the details GET and every check a single title makes,
/// with no POST. Shared by the single-title and batch paths.
async fn plan_one(client: &UserClient, single: &Single) -> Result<Plan, ToolError> {
    let path = match single.media_type {
        MediaType::Movie => format!("/movie/{}", single.media_id),
        MediaType::Tv => format!("/tv/{}", single.media_id),
    };
    let details: Details = client.get(&path, &[]).await?;
    // The answer must be the title that was asked for, movies included:
    // a proxy or a wrong cache could answer with another title's details.
    if details.id != Some(single.media_id) {
        return Err(SeerrError::BadResponse.into());
    }

    let title = match single.media_type {
        MediaType::Movie => details.title.or(details.name),
        MediaType::Tv => details.name.or(details.title),
    }
    .unwrap_or_else(|| "Unknown title".to_owned());
    let date = match single.media_type {
        MediaType::Movie => details.release_date.as_deref(),
        MediaType::Tv => details.first_air_date.as_deref(),
    };
    let year = date
        .and_then(|date| date.get(..4))
        .and_then(|year| year.parse().ok());
    let media_info = details.media_info.unwrap_or_default();

    let mut output = base(&title, year, single);

    if media_info.status == Some(MediaStatus::Blocklisted) {
        output.reason = Some(format!(
            "{} is blocklisted on Seerr, so nothing was requested",
            output.title
        ));
        return Ok(Plan::Skip(output));
    }

    if single.media_type == MediaType::Movie {
        let status = media_info.status_for(single.is_4k);
        if !requestable(status) {
            output.reason = Some(format!("{} is {}", output.title, phrase(status)));
            return Ok(Plan::Skip(output));
        }
        return Ok(Plan::Request(output));
    }

    let wanted = single
        .seasons
        .as_ref()
        .expect("validate rejects TV input without seasons");
    // A show whose seasons aren't a list has an unreadable shape, so the
    // lookup fails rather than guessing "doesn't exist" or "no seasons".
    if !details.seasons.is_list {
        return Err(SeerrError::BadResponse.into());
    }
    let unreadable = details.seasons.unreadable;
    let (planned, skipped) = plan_seasons(&details.seasons, &media_info, wanted, single.is_4k)?;
    if unreadable > 0 {
        output.unreadable_seasons = Some(unreadable);
    }
    if planned.is_empty() {
        output.reason = Some(if unreadable > 0 {
            // Neither "none" nor "all covered" can be claimed while some
            // seasons couldn't be read.
            "Some of the show's seasons couldn't be read, so it isn't clear whether \
             anything is left to request; nothing was requested"
                .into()
        } else if skipped.is_empty() {
            "This show has no seasons with episodes to request".into()
        } else {
            "Every season is already requested, available or partially available, \
             so nothing was requested"
                .into()
        });
        output.skipped_seasons = Some(skipped);
        return Ok(Plan::Skip(output));
    }
    let (known, unknown) = episodes(&details.seasons, &planned);
    output.seasons = Some(planned);
    output.skipped_seasons = Some(skipped);
    output.episodes = if unknown > 0 {
        Episodes::Unknown
    } else {
        Episodes::Known(known)
    };
    output.known_episodes = known;
    output.unknown_episodes = unknown;
    Ok(Plan::Request(output))
}

/// The single-title answer: the planned output plus the dry-run and
/// confirmation answers, then the one POST. Behaviour as before batches.
async fn single_output(
    client: &UserClient,
    single: Single,
    plan: Plan,
    input: &Input,
) -> Result<Output, ToolError> {
    let mut output = match plan {
        Plan::Skip(output) => return Ok(output),
        Plan::Request(output) => output,
    };

    if single.media_type == MediaType::Tv {
        // An unreadable count hides episodes, so the real total may be
        // higher than any known sum: confirm whatever the known total is.
        if (output.known_episodes > CONFIRM_AFTER_EPISODES || output.unknown_episodes > 0)
            && !input.confirmed
            && !input.dry_run
        {
            output.needs_confirmation = Some(true);
            output.reason = Some(format!(
                "This would request {}. Ask the user whether to continue, and if they \
                 agree, repeat the request with confirmed: true",
                episode_phrase(output.known_episodes, output.unknown_episodes)
            ));
            return Ok(output);
        }
    }

    // The one dry-run check for both media types: nothing posts past here.
    if input.dry_run {
        output.reason = Some(match single.media_type {
            MediaType::Movie => "Dry run: nothing was requested".to_owned(),
            MediaType::Tv => format!(
                "Dry run: nothing was requested. This would request {}",
                episode_phrase(output.known_episodes, output.unknown_episodes)
            ),
        });
        return Ok(output);
    }

    let body = request_body(
        single.media_type,
        single.media_id,
        single.is_4k,
        output.seasons.as_deref(),
    );
    match post_one(client, &body).await {
        Posted::Created(created) => {
            output.requested = Some(true);
            output.request_id = created.id;
            output.request_status = created.status;
            output.requested_by = created
                .requested_by
                .as_ref()
                .and_then(|user| user.display_name.as_deref())
                .and_then(user_label);
        }
        Posted::Answered(reason) => output.reason = Some(reason),
        Posted::Unclear | Posted::Stalled => {
            return Err(ToolError::Input(unclear_message().to_owned()));
        }
        Posted::Failed(error) => return Err(error.into()),
    }
    Ok(output)
}

/// The one POST a title gets, shared by the single-title and batch paths.
/// Never retried, because the first attempt may have worked.
async fn post_one(client: &UserClient, body: &Value) -> Posted {
    match client.post::<Value>("/request", body).await {
        Ok((StatusCode::CREATED, response)) => {
            Posted::Created(serde_json::from_value(response).unwrap_or_default())
        }
        Ok((status, response)) => {
            let message = ["message", "error"]
                .iter()
                .find_map(|key| response.get(*key).and_then(Value::as_str));
            Posted::Answered(
                message.map(str::to_owned).unwrap_or_else(|| {
                    format!("Seerr answered {status} without saying what happened")
                }),
            )
        }
        Err(SeerrError::Status {
            status: 409,
            message,
        }) => Posted::Answered(message),
        // A 5xx may come from a proxy that gave up waiting for Seerr, and
        // an unreadable answer says nothing: both leave the outcome
        // unclear, but Seerr answered, so a batch continues.
        Err(SeerrError::Unreachable) => Posted::Stalled,
        Err(SeerrError::BadResponse | SeerrError::Status { status: 500.., .. }) => Posted::Unclear,
        Err(error) => Posted::Failed(error),
    }
}

/// What one POST answered.
enum Posted {
    /// 201: the request went through, with the parts of Seerr's answer we
    /// report.
    Created(Created),
    /// Seerr answered clearly and nothing was requested, with its reason.
    Answered(String),
    /// A 5xx or an unreadable answer: the outcome is unclear, but Seerr
    /// answered, so a batch continues.
    Unclear,
    /// No answer at all: the outcome is unclear, and a batch stops here,
    /// because the next title would wait on the same stall.
    Stalled,
    /// A clear failure that isn't the request going through.
    Failed(SeerrError),
}

/// The message for an answer that leaves the outcome unclear.
fn unclear_message() -> &'static str {
    "Seerr didn't answer clearly, so the request may still have gone through. \
     Search for the title again to check its status before requesting it again"
}

/// The label for a user: their display name, or "Unknown user" when Seerr
/// fell back to the email address. `None` only when there is no name at
/// all.
fn user_label(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.contains('@') {
        Some("Unknown user".to_owned())
    } else {
        Some(name.to_owned())
    }
}

/// Whether a title in this status can still be requested. Seerr has the
/// final say, so an unknown status doesn't block it.
fn requestable(status: MediaStatus) -> bool {
    matches!(
        status,
        MediaStatus::NotRequested | MediaStatus::Deleted | MediaStatus::Unknown
    )
}

/// The seasons worth requesting, and those already covered. "all" means every
/// season except specials (season 0) and seasons that really hold no
/// episodes; a season with an unreadable count stays a candidate, since it
/// may hold episodes. A season is covered when its status for the chosen
/// quality isn't requestable, or when a request for the same quality covers
/// it. Declined and completed requests don't cover; a request with an
/// unknown status does.
fn plan_seasons(
    seasons: &SeasonList,
    media_info: &MediaInfo,
    wanted: &Seasons,
    is_4k: bool,
) -> Result<(Vec<i64>, Vec<i64>), ToolError> {
    let mut candidates = match wanted {
        Seasons::All(_) => seasons
            .readable
            .iter()
            .filter(|season| season.season_number != 0 && season.episode_count != Some(0))
            .map(|season| season.season_number)
            .collect::<Vec<_>>(),
        Seasons::Numbers(numbers) => {
            for number in numbers {
                if !seasons
                    .readable
                    .iter()
                    .any(|season| season.season_number == *number)
                {
                    return Err(ToolError::Input(if seasons.unreadable > 0 {
                        format!(
                            "season {number} couldn't be found, because some of the show's \
                             seasons couldn't be read"
                        )
                    } else {
                        format!("season {number} doesn't exist on this show")
                    }));
                }
            }
            numbers.clone()
        }
    };
    candidates.sort_unstable();
    candidates.dedup();

    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    for number in candidates {
        // The coverage rule lives on MediaInfo, so search_media's dedupe mode
        // decides it the same way.
        if media_info.season_covered(number, is_4k) {
            skipped.push(number);
        } else {
            planned.push(number);
        }
    }
    Ok((planned, skipped))
}

/// The episode counts of the planned seasons: the total of the counts
/// that could be read, and how many planned seasons couldn't be read.
fn episodes(seasons: &SeasonList, planned: &[i64]) -> (u32, usize) {
    let mut known = 0u32;
    let mut unknown = 0;
    for number in planned {
        let season = seasons
            .readable
            .iter()
            .find(|season| season.season_number == *number)
            .expect("planned seasons come from the readable ones");
        match season.episode_count {
            // Saturating: a batch of huge shows still adds up.
            Some(count) => known = known.saturating_add(count),
            None => unknown += 1,
        }
    }
    (known, unknown)
}

/// The episodes phrase for a confirmation or dry-run answer: the exact
/// count when every planned season's count could be read, and an honest
/// "at least" with the unknown count when it couldn't.
fn episode_phrase(known: u32, unknown: usize) -> String {
    if unknown > 0 {
        format!(
            "at least {known} episodes, and {unknown} seasons have an unknown episode \
             count, so the real total may be higher"
        )
    } else {
        format!("{known} episodes")
    }
}

fn phrase(status: MediaStatus) -> &'static str {
    match status {
        MediaStatus::NotRequested => "not requested yet",
        MediaStatus::Pending => "already requested and waiting for approval",
        MediaStatus::Processing => "already requested and being processed",
        MediaStatus::PartiallyAvailable => "partially available already",
        MediaStatus::Available => "already available",
        MediaStatus::Blocklisted => "blocklisted",
        MediaStatus::Deleted => "deleted",
        MediaStatus::Unknown => "of unknown status",
    }
}

fn base(title: &str, year: Option<u16>, single: &Single) -> Output {
    Output {
        title: title.to_owned(),
        year,
        media_type: single.media_type,
        tmdb_id: single.media_id,
        is_4k: single.is_4k,
        requested: Some(false),
        reason: None,
        error: None,
        needs_confirmation: None,
        seasons: None,
        skipped_seasons: None,
        episodes: Episodes::default(),
        known_episodes: 0,
        unknown_episodes: 0,
        unreadable_seasons: None,
        request_id: None,
        request_status: None,
        requested_by: None,
        not_attempted: None,
    }
}

/// One batch call: every title planned first, then the confirmation check
/// over the whole call, then the POSTs, one at a time in input order.
/// Planning and posting share one deadline, measured from the start of
/// the call.
struct Batch {
    client: UserClient,
    singles: Vec<Single>,
    dry_run: bool,
    confirmed: bool,
    deadline: tokio::time::Instant,
    /// What planning found for each title, in input order.
    planned: Vec<Result<Plan, String>>,
}

impl Batch {
    async fn new(
        client: &UserClient,
        items: Vec<Item>,
        dry_run: bool,
        confirmed: bool,
        deadline: tokio::time::Instant,
    ) -> Self {
        let singles = items
            .into_iter()
            .map(|item| Single {
                media_type: item.media_type,
                media_id: item.media_id,
                seasons: item.seasons,
                is_4k: item.is_4k,
            })
            .collect::<Vec<_>>();
        let planned = plan_all(client, &singles, deadline).await;
        Self {
            client: client.clone(),
            singles,
            dry_run,
            confirmed,
            deadline,
            planned,
        }
    }

    /// The batch answer. The confirmation check covers the whole call, so
    /// splitting a big request into several items can't avoid it.
    async fn finish(&mut self) -> Result<BatchOutput, ToolError> {
        let mut known = 0u32;
        let mut unknown = 0usize;
        for plan in &self.planned {
            if let Ok(Plan::Request(output)) = plan
                && output.media_type == MediaType::Tv
            {
                // Saturating: a batch of huge shows still adds up, and
                // only the total matters.
                known = known.saturating_add(output.known_episodes);
                unknown += output.unknown_episodes;
            }
        }

        // An unreadable count hides episodes, so the real total may be
        // higher than any known sum: confirm whatever the known total is.
        if (known > CONFIRM_AFTER_EPISODES || unknown > 0) && !self.confirmed && !self.dry_run {
            return Ok(self.needs_confirmation(known, unknown));
        }
        if self.dry_run {
            return Ok(self.dry_run_output());
        }
        self.post_everything().await
    }

    /// Nothing posts: the whole call would cover more episodes than the
    /// limit, or some counts are unreadable, so the user confirms first.
    /// Every title that would be requested is counted in `wouldRequest`.
    fn needs_confirmation(&self, known: u32, unknown: usize) -> BatchOutput {
        let mut results = Vec::with_capacity(self.planned.len());
        let (mut skipped, mut failed, mut would_request) = (0, 0, 0);
        for (index, plan) in self.planned.iter().enumerate() {
            match plan {
                Err(error) => {
                    failed += 1;
                    results.push(failed_result(&self.singles[index], error));
                }
                Ok(Plan::Skip(output)) => {
                    skipped += 1;
                    results.push(output.clone().into());
                }
                Ok(Plan::Request(output)) => {
                    would_request += 1;
                    results.push(output.clone().into());
                }
            }
        }
        BatchOutput {
            results,
            summary: BatchSummary {
                total: self.planned.len(),
                requested: 0,
                skipped,
                failed,
                unclear: 0,
                not_attempted: 0,
                would_request: Some(would_request),
            },
            needs_confirmation: Some(true),
            reason: Some(format!(
                "This would request {} across the whole call. Ask the user whether to \
                 continue, and if they agree, repeat the call with confirmed: true",
                episode_phrase(known, unknown)
            )),
            note: None,
        }
    }

    /// Nothing posts: a dry run shows what would be requested, title by
    /// title, with the same wording a single title gets.
    fn dry_run_output(&self) -> BatchOutput {
        let mut results = Vec::with_capacity(self.planned.len());
        let (mut skipped, mut failed, mut would_request) = (0, 0, 0);
        for (index, plan) in self.planned.iter().enumerate() {
            match plan {
                Err(error) => {
                    failed += 1;
                    results.push(failed_result(&self.singles[index], error));
                }
                Ok(Plan::Skip(output)) => {
                    skipped += 1;
                    results.push(output.clone().into());
                }
                Ok(Plan::Request(output)) => {
                    would_request += 1;
                    let mut output = output.clone();
                    output.reason = Some(match output.media_type {
                        MediaType::Movie => "Dry run: nothing was requested".to_owned(),
                        MediaType::Tv => format!(
                            "Dry run: nothing was requested. This would request {}",
                            episode_phrase(output.known_episodes, output.unknown_episodes)
                        ),
                    });
                    results.push(output.into());
                }
            }
        }
        BatchOutput {
            results,
            summary: BatchSummary {
                total: self.planned.len(),
                requested: 0,
                skipped,
                failed,
                unclear: 0,
                not_attempted: 0,
                would_request: Some(would_request),
            },
            needs_confirmation: None,
            reason: None,
            note: None,
        }
    }

    /// The POSTs: one at a time, in input order, each exactly once, never
    /// retried. No POST starts once the shared deadline has passed or
    /// Seerr stopped answering; a POST already in progress may finish.
    /// The titles left then are still counted, but only the ones that
    /// would have been posted are marked notAttempted. Refusals, 409s,
    /// 202s, 5xx and unreadable answers don't stop it; unclear ones are
    /// reported as such.
    async fn post_everything(&mut self) -> Result<BatchOutput, ToolError> {
        let total = self.planned.len();
        let mut results = Vec::with_capacity(total);
        let (mut requested, mut skipped, mut failed, mut unclear, mut not_attempted) =
            (0, 0, 0, 0, 0);
        // Which kind of early stop happened, if any: the note names it.
        let mut stopped: Option<&'static str> = None;

        for index in 0..total {
            let single = &self.singles[index];
            let mut output = match &self.planned[index] {
                // Nothing to request: no POST, and the reason stands.
                Ok(Plan::Skip(planned)) => {
                    skipped += 1;
                    results.push(planned.clone().into());
                    continue;
                }
                // The lookup failed during planning: never posted.
                Err(error) => {
                    failed += 1;
                    results.push(failed_result(single, error));
                    continue;
                }
                Ok(Plan::Request(planned)) => planned.clone(),
            };

            // Once the stop point is reached, no POST starts, not even
            // the next one. The title would have been posted, so it is
            // notAttempted; titles with nothing to request or a failed
            // lookup were counted above, however late they come.
            if stopped.is_some() || tokio::time::Instant::now() >= self.deadline {
                if stopped.is_none() {
                    stopped = Some(STOPPED_SLOW);
                }
                not_attempted += 1;
                output.not_attempted = Some(true);
                results.push(output.into());
                continue;
            }

            let body = request_body(
                single.media_type,
                single.media_id,
                single.is_4k,
                output.seasons.as_deref(),
            );
            match post_one(&self.client, &body).await {
                Posted::Created(created) => {
                    requested += 1;
                    output.requested = Some(true);
                    output.request_id = created.id;
                    output.request_status = created.status;
                    output.requested_by = created
                        .requested_by
                        .as_ref()
                        .and_then(|user| user.display_name.as_deref())
                        .and_then(user_label);
                }
                // Seerr answered clearly and asked for nothing: not a
                // failure, and the batch continues.
                Posted::Answered(reason) => {
                    skipped += 1;
                    output.reason = Some(reason);
                }
                // A 5xx or an unreadable answer: unclear, but Seerr
                // answered, so the batch continues.
                Posted::Unclear => {
                    unclear += 1;
                    output.requested = None;
                    output.error = Some(unclear_message().to_owned());
                }
                // No answer at all: unclear, and the next title would wait
                // on the same stall, so no further POST starts.
                Posted::Stalled => {
                    unclear += 1;
                    output.requested = None;
                    output.error = Some(unclear_message().to_owned());
                    stopped = Some(STOPPED_UNANSWERED);
                }
                // A clear failure, such as a refusal: the batch continues.
                Posted::Failed(error) => {
                    failed += 1;
                    output.error = Some(error.to_string());
                }
            }
            results.push(output.into());
        }

        // The note only stands when a title was left unposted: the titles
        // with nothing to request or a failed lookup were never going to
        // be posted anyway.
        let note = (not_attempted > 0).then(|| stop_note(stopped.expect("a stop happened")));

        Ok(BatchOutput {
            results,
            summary: BatchSummary {
                total,
                requested,
                skipped,
                failed,
                unclear,
                not_attempted,
                would_request: None,
            },
            needs_confirmation: None,
            reason: None,
            note,
        })
    }
}

/// A result for a title that got no POST: what the input gave, plus the
/// error that kept it from being requested.
fn failed_result(single: &Single, error: &str) -> Value {
    json!({
        "mediaType": single.media_type,
        "tmdbId": single.media_id,
        "is4k": single.is_4k,
        "requested": false,
        "error": error,
    })
}

/// The note for a batch that stopped early, saying which kind of stop it
/// was and that the titles marked notAttempted were not requested.
fn stop_note(reason: &'static str) -> BatchNote {
    BatchNote {
        reason,
        message: format!(
            "The batch stopped early because {reason}. The titles marked notAttempted were \
             not requested. Search for them before trying again"
        ),
    }
}

/// The reasons a batch can stop early, for the note.
const STOPPED_SLOW: &str = "Seerr was too slow, so the wait limit passed";
const STOPPED_UNANSWERED: &str = "Seerr stopped answering";

/// Plans every title with GETs only, at most [`MAX_IN_FLIGHT`] at a time,
/// until `deadline`, which the posting phase shares. One title's failure
/// doesn't fail the rest; the titles the deadline didn't reach get
/// [`TOO_SLOW`].
async fn plan_all(
    client: &UserClient,
    singles: &[Single],
    deadline: tokio::time::Instant,
) -> Vec<Result<Plan, String>> {
    let mut set = tokio::task::JoinSet::new();
    let mut queue: std::collections::VecDeque<usize> = (0..singles.len()).collect();
    let mut slots: Vec<Option<Result<Plan, String>>> = (0..singles.len()).map(|_| None).collect();
    let mut in_flight = 0;

    while !queue.is_empty() || in_flight > 0 {
        while in_flight < MAX_IN_FLIGHT {
            let Some(index) = queue.pop_front() else {
                break;
            };
            in_flight += 1;
            let client = client.clone();
            let single = singles[index].clone();
            set.spawn(async move {
                let outcome = match plan_one(&client, &single).await {
                    Ok(plan) => Ok(plan),
                    Err(error) => Err(error.to_string()),
                };
                (index, outcome)
            });
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, set.join_next()).await {
            // The planning tasks only await and build JSON, so they never
            // panic.
            Ok(Some(joined)) => {
                in_flight -= 1;
                let (index, outcome) = joined.expect("planning tasks don't panic");
                slots[index] = Some(outcome);
            }
            Ok(None) => break,
            // The batch ran out of time. Dropping the set cancels the
            // unfinished lookups; the slots left empty become TOO_SLOW.
            Err(_) => break,
        }
    }

    slots
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err(TOO_SLOW.to_owned())))
        .collect()
}

impl From<BatchOutput> for Value {
    fn from(output: BatchOutput) -> Self {
        serde_json::to_value(output).expect("the output serializes")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::media::{MediaRequest, RequestedSeason, SeasonStatus};

    fn season(number: i64, episodes: u32) -> Season {
        Season {
            season_number: number,
            episode_count: Some(episodes),
        }
    }

    /// A season whose episode count Seerr made unreadable.
    fn unreadable_season(number: i64) -> Season {
        Season {
            season_number: number,
            episode_count: None,
        }
    }

    /// A readable seasons list, the shape a details answer carries.
    fn readable(seasons: &[Season]) -> SeasonList {
        SeasonList {
            is_list: true,
            readable: seasons.to_vec(),
            unreadable: 0,
        }
    }

    fn all() -> Seasons {
        Seasons::All(All::All)
    }

    #[test]
    fn all_excludes_specials_and_empty_seasons() {
        let show = [season(0, 5), season(1, 10), season(2, 0), season(3, 8)];
        let (planned, skipped) =
            plan_seasons(&readable(&show), &MediaInfo::default(), &all(), false).unwrap();
        assert_eq!(planned, [1, 3]);
        assert!(skipped.is_empty());
    }

    #[test]
    fn skips_seasons_that_are_already_covered() {
        let show = [season(1, 10), season(2, 10), season(3, 10)];
        let info = MediaInfo {
            seasons: vec![SeasonStatus {
                season_number: 2,
                status: Some(MediaStatus::Pending),
                status_4k: None,
            }],
            ..Default::default()
        };
        let (planned, skipped) = plan_seasons(&readable(&show), &info, &all(), false).unwrap();
        assert_eq!(planned, [1, 3]);
        assert_eq!(skipped, [2]);
    }

    #[test]
    fn tracks_4k_separately() {
        let show = [season(1, 10)];
        let info = MediaInfo {
            seasons: vec![SeasonStatus {
                season_number: 1,
                status: Some(MediaStatus::Available),
                status_4k: Some(MediaStatus::NotRequested),
            }],
            ..Default::default()
        };
        let (planned, skipped) =
            plan_seasons(&readable(&show), &info, &Seasons::Numbers(vec![1]), false).unwrap();
        assert!(planned.is_empty());
        assert_eq!(skipped, [1]);
        let (planned, skipped) =
            plan_seasons(&readable(&show), &info, &Seasons::Numbers(vec![1]), true).unwrap();
        assert_eq!(planned, [1]);
        assert!(skipped.is_empty());
    }

    #[test]
    fn active_requests_cover_seasons_of_the_same_quality_only() {
        let show = [season(1, 10), season(2, 10)];
        let request = |is_4k| MediaRequest {
            is_4k,
            status: Some(RequestStatus::Approved),
            seasons: vec![RequestedSeason { season_number: 1 }],
        };

        let info = MediaInfo {
            requests: vec![request(false)],
            ..Default::default()
        };
        let (planned, skipped) = plan_seasons(&readable(&show), &info, &all(), false).unwrap();
        assert_eq!(planned, [2]);
        assert_eq!(skipped, [1]);

        // A 4K request doesn't cover the regular version, and vice versa.
        let info = MediaInfo {
            requests: vec![request(true)],
            ..Default::default()
        };
        let (planned, _) = plan_seasons(&readable(&show), &info, &all(), false).unwrap();
        assert_eq!(planned, [1, 2]);
    }

    #[test]
    fn declined_and_completed_requests_do_not_block() {
        let show = [season(1, 10)];
        for status in [RequestStatus::Declined, RequestStatus::Completed] {
            let info = MediaInfo {
                requests: vec![MediaRequest {
                    is_4k: false,
                    status: Some(status),
                    seasons: vec![RequestedSeason { season_number: 1 }],
                }],
                ..Default::default()
            };
            let (planned, skipped) =
                plan_seasons(&readable(&show), &info, &Seasons::Numbers(vec![1]), false).unwrap();
            assert_eq!(planned, [1], "{status:?}");
            assert!(skipped.is_empty(), "{status:?}");
        }
    }

    #[test]
    fn unknown_status_doesnt_block_media_but_covers_requests() {
        let show = [season(1, 10), season(2, 10)];
        let info = MediaInfo {
            seasons: vec![SeasonStatus {
                season_number: 1,
                status: Some(MediaStatus::Unknown),
                status_4k: None,
            }],
            requests: vec![MediaRequest {
                is_4k: false,
                status: Some(RequestStatus::Unknown),
                seasons: vec![RequestedSeason { season_number: 2 }],
            }],
            ..Default::default()
        };
        let (planned, skipped) = plan_seasons(&readable(&show), &info, &all(), false).unwrap();
        assert_eq!(planned, [1]);
        assert_eq!(skipped, [2]);
    }

    #[test]
    fn unknown_media_status_is_still_requestable() {
        assert!(requestable(MediaStatus::Unknown));
        assert!(requestable(MediaStatus::NotRequested));
        assert!(requestable(MediaStatus::Deleted));
        assert!(!requestable(MediaStatus::Pending));
        assert!(!requestable(MediaStatus::Available));
        assert!(!requestable(MediaStatus::Blocklisted));
    }

    #[test]
    fn unknown_season_is_an_error() {
        let show = [season(1, 10)];
        let error = plan_seasons(
            &readable(&show),
            &MediaInfo::default(),
            &Seasons::Numbers(vec![1, 7]),
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains('7'), "{error}");
    }

    #[test]
    fn duplicates_are_removed_and_seasons_sorted() {
        let show = [season(3, 8), season(1, 10), season(2, 10)];
        let (planned, _) = plan_seasons(
            &readable(&show),
            &MediaInfo::default(),
            &Seasons::Numbers(vec![3, 1, 3, 2, 1]),
            false,
        )
        .unwrap();
        assert_eq!(planned, [1, 2, 3]);
    }

    #[test]
    fn bad_input_is_rejected_before_any_call_to_seerr() {
        let movie_with_seasons: Input = serde_json::from_value(json!({
            "mediaType": "movie",
            "mediaId": 550,
            "seasons": [1],
        }))
        .unwrap();
        assert!(items(&movie_with_seasons).is_err());

        let tv_without_seasons: Input = serde_json::from_value(json!({
            "mediaType": "tv",
            "mediaId": 1399,
        }))
        .unwrap();
        assert!(items(&tv_without_seasons).is_err());

        let tv_with_an_empty_list: Input = serde_json::from_value(json!({
            "mediaType": "tv",
            "mediaId": 1399,
            "seasons": [],
        }))
        .unwrap();
        assert!(items(&tv_with_an_empty_list).is_err());

        let movie: Input = serde_json::from_value(json!({
            "mediaType": "movie",
            "mediaId": 550,
        }))
        .unwrap();
        assert!(matches!(items(&movie), Ok(Title::Single { .. })));

        let tv: Input = serde_json::from_value(json!({
            "mediaType": "tv",
            "mediaId": 1399,
            "seasons": "all",
        }))
        .unwrap();
        assert!(matches!(items(&tv), Ok(Title::Single { .. })));

        // A zero id, a half pair, both forms at once, and neither form are
        // all rejected before any call.
        for bad in [
            json!({ "mediaType": "movie", "mediaId": 0 }),
            json!({ "mediaType": "movie" }),
            json!({ "mediaId": 550 }),
            json!({ "mediaType": "movie", "mediaId": 550, "items": [] }),
            json!({
                "mediaType": "movie",
                "mediaId": 550,
                "items": [{ "mediaType": "movie", "mediaId": 551 }],
            }),
            json!({}),
            json!({ "items": [] }),
            json!({
                "items": [{ "mediaType": "movie", "mediaId": 550 }, { "mediaType": "movie", "mediaId": 550 }],
            }),
            json!({
                "items": [{ "mediaType": "movie", "mediaId": 550 }, { "mediaType": "movie", "mediaId": 0 }],
            }),
            json!({
                "items": [{ "mediaType": "movie", "mediaId": 550, "seasons": [1] }],
            }),
            json!({
                "items": [{ "mediaType": "tv", "mediaId": 1399 }],
            }),
        ] {
            let input: Input = serde_json::from_value(bad.clone()).unwrap_or_else(|error| {
                panic!("{bad} must parse: {error}");
            });
            assert!(items(&input).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn a_seasons_word_other_than_all_is_rejected() {
        let rejected: Result<Input, _> = serde_json::from_value(json!({
            "mediaType": "tv",
            "mediaId": 1399,
            "seasons": "everything",
        }));
        assert!(rejected.is_err());
    }

    #[test]
    fn input_is_camel_case_and_rejects_unknown_fields() {
        let input: Input = serde_json::from_value(json!({
            "mediaType": "tv",
            "mediaId": 1399,
            "seasons": "all",
            "is4k": true,
        }))
        .unwrap();
        assert_eq!(input.media_type, Some(MediaType::Tv));
        assert!(matches!(input.seasons, Some(Seasons::All(_))));
        assert!(input.is_4k);
        assert!(!input.dry_run);
        assert!(!input.confirmed);

        for extra in ["userId", "serverId", "profileId", "rootFolder"] {
            let rejected: Result<Input, _> = serde_json::from_value(json!({
                "mediaType": "movie",
                "mediaId": 550,
                extra: 1,
            }));
            assert!(rejected.is_err(), "{extra} must be rejected");
        }

        // The same for one batch item.
        let batch: Input = serde_json::from_value(json!({
            "items": [{ "mediaType": "tv", "mediaId": 1399, "seasons": "all", "is4k": true }],
        }))
        .unwrap();
        let Title::Batch(items) = items(&batch).unwrap() else {
            panic!("a batch");
        };
        assert_eq!(items[0].media_type, MediaType::Tv);
        assert!(items[0].is_4k);

        for extra in ["userId", "serverId", "dryRun"] {
            let rejected: Result<Input, _> = serde_json::from_value(json!({
                "items": [{ "mediaType": "movie", "mediaId": 550, extra: 1 }],
            }));
            assert!(rejected.is_err(), "item {extra} must be rejected");
        }
    }

    #[test]
    fn the_requesters_display_name_is_read() {
        let created: Created = serde_json::from_value(json!({
            "id": 7,
            "status": 2,
            "requestedBy": { "displayName": "Sam", "email": "sam@example.com" },
        }))
        .unwrap();
        assert_eq!(created.id, Some(7));
        assert_eq!(created.status, Some(RequestStatus::Approved));
        let requested_by = created.requested_by.expect("requestedBy");
        assert_eq!(requested_by.display_name.as_deref(), Some("Sam"));
    }

    #[test]
    fn episode_counts_saturate_instead_of_wrapping() {
        let show = [season(1, u32::MAX), season(2, 1)];
        assert_eq!(episodes(&readable(&show), &[1, 2]), (u32::MAX, 0));
    }

    #[test]
    fn an_unreadable_count_is_not_a_zero() {
        let show = [season(1, 10), unreadable_season(2)];
        // The readable season still adds up, and the unreadable one is
        // counted instead of becoming 0.
        assert_eq!(episodes(&readable(&show), &[1, 2]), (10, 1));
        assert_eq!(episodes(&readable(&show), &[1]), (10, 0));
    }

    #[test]
    fn failed_requests_and_partially_available_seasons_still_cover() {
        let show = [season(1, 10), season(2, 10)];
        let info = MediaInfo {
            seasons: vec![SeasonStatus {
                season_number: 1,
                status: Some(MediaStatus::PartiallyAvailable),
                status_4k: None,
            }],
            requests: vec![MediaRequest {
                is_4k: false,
                status: Some(RequestStatus::Failed),
                seasons: vec![RequestedSeason { season_number: 2 }],
            }],
            ..Default::default()
        };
        let (planned, skipped) = plan_seasons(&readable(&show), &info, &all(), false).unwrap();
        assert!(planned.is_empty());
        assert_eq!(skipped, [1, 2]);
    }

    #[test]
    fn weird_season_fields_do_not_sink_the_details() {
        let details: Details = serde_json::from_value(json!({
            "seasons": [
                { "seasonNumber": 1, "episodeCount": null },
                { "seasonNumber": 2, "episodeCount": "lots" },
                { "seasonNumber": "three", "episodeCount": 5 },
                { "episodeCount": 5 },
                null,
            ],
        }))
        .unwrap();
        assert!(details.seasons.is_list);
        // The two entries with a season number stay readable; their
        // counts are unreadable, not zero. The other three can't be read
        // as seasons at all, and are counted.
        assert_eq!(details.seasons.readable.len(), 2);
        assert_eq!(details.seasons.readable[0].season_number, 1);
        assert_eq!(details.seasons.readable[0].episode_count, None);
        assert_eq!(details.seasons.readable[1].season_number, 2);
        assert_eq!(details.seasons.readable[1].episode_count, None);
        assert_eq!(details.seasons.unreadable, 3);

        // Missing, null, or not a list: not a readable list. The TV
        // planning turns that into an error rather than "no seasons".
        for garbage in [
            json!({}),
            json!({ "seasons": null }),
            json!({ "seasons": "lots" }),
        ] {
            let details: Details = serde_json::from_value(garbage.clone()).unwrap();
            assert!(!details.seasons.is_list, "{garbage}");
        }
    }

    #[test]
    fn the_id_must_be_a_number_for_the_lookup_to_trust_it() {
        let details: Details = serde_json::from_value(json!({ "id": 550 })).unwrap();
        assert_eq!(details.id, Some(550));
        // Missing leaves it to plan_one to refuse; a string id fails the
        // deserialization, which the client reports as BadResponse.
        let details: Details = serde_json::from_value(json!({})).unwrap();
        assert_eq!(details.id, None);
        let string_id: Result<Details, _> = serde_json::from_value(json!({ "id": "550" }));
        assert!(string_id.is_err());
    }

    #[test]
    fn weird_media_info_does_not_sink_the_details() {
        for garbage in [json!("banana"), json!(42), json!([1, 2])] {
            let details: Details = serde_json::from_value(json!({ "mediaInfo": garbage })).unwrap();
            assert_eq!(
                details.media_info.unwrap_or_default(),
                MediaInfo::default(),
                "{garbage}"
            );
        }
        let details: Details = serde_json::from_value(json!({ "mediaInfo": {} })).unwrap();
        assert_eq!(details.media_info, Some(MediaInfo::default()));
        let details: Details = serde_json::from_value(json!({ "mediaInfo": null })).unwrap();
        assert_eq!(details.media_info, None);
    }

    #[test]
    fn a_season_with_an_unreadable_episode_count_is_still_requestable_by_number() {
        let details: Details = serde_json::from_value(json!({
            "seasons": [{ "seasonNumber": 1, "episodeCount": "lots" }],
        }))
        .unwrap();
        let (planned, skipped) = plan_seasons(
            &details.seasons,
            &MediaInfo::default(),
            &Seasons::Numbers(vec![1]),
            false,
        )
        .unwrap();
        assert_eq!(planned, [1]);
        assert!(skipped.is_empty());
    }

    #[test]
    fn all_keeps_seasons_with_unreadable_counts_and_only_a_real_zero_is_left_out() {
        let show = [
            unreadable_season(1),
            season(2, 0),
            season(3, 8),
            unreadable_season(4),
        ];
        let (planned, skipped) =
            plan_seasons(&readable(&show), &MediaInfo::default(), &all(), false).unwrap();
        // Only the real 0 is left out; the unreadable counts stay
        // candidates, since the seasons may hold episodes.
        assert_eq!(planned, [1, 3, 4]);
        assert!(skipped.is_empty());
    }

    #[test]
    fn a_missing_season_among_unreadable_ones_says_so() {
        let seasons = SeasonList {
            is_list: true,
            readable: vec![season(1, 10)],
            unreadable: 2,
        };
        let error = plan_seasons(
            &seasons,
            &MediaInfo::default(),
            &Seasons::Numbers(vec![7]),
            false,
        )
        .unwrap_err();
        let text = error.to_string();
        assert!(text.contains('7'), "{text}");
        assert!(text.contains("couldn't be read"), "{text}");
    }

    // --- batch time limits -------------------------------------------------
    //
    // The wait limit is a parameter, so these use a short one and a fake
    // Seerr that is slow enough to cross it, instead of the real 30 seconds.

    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use axum::extract::{Path, State};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    use crate::{
        config::Config,
        seerr::{Seerr, Session},
    };

    /// A session for the unit tests. No server checks it, so any value
    /// Seerr would accept works.
    fn session_token() -> String {
        URL_SAFE_NO_PAD.encode("s%3Aunit-test.sig")
    }

    fn client_for(url: &str) -> UserClient {
        let config = Config::new(url, "https://mcp.example.com", 0).expect("valid config");
        let seerr = Seerr::new(&config).expect("the client builds");
        let session = Session::from_token(&session_token()).expect("the session parses");
        seerr.as_user(session)
    }

    /// Fake Seerr state: how long each details GET and each POST waits, and
    /// how many POSTs were made.
    #[derive(Clone)]
    struct TimedState {
        details_delay: Duration,
        post_delay: Duration,
        posts: Arc<Mutex<usize>>,
    }

    async fn timed_movie(
        State(state): State<TimedState>,
        Path(id): Path<u64>,
    ) -> axum::Json<Value> {
        tokio::time::sleep(state.details_delay).await;
        axum::Json(json!({
            "id": id,
            "title": "Movie",
            "releaseDate": "1999-10-15",
            "mediaInfo": { "status": 1 },
        }))
    }

    async fn timed_post(State(state): State<TimedState>) -> (StatusCode, axum::Json<Value>) {
        *state.posts.lock().unwrap() += 1;
        tokio::time::sleep(state.post_delay).await;
        (StatusCode::CREATED, axum::Json(json!({ "id": 1 })))
    }

    /// A fake Seerr with the given delays and a POST counter.
    async fn timed_seerr(
        details_delay: Duration,
        post_delay: Duration,
    ) -> (UserClient, Arc<Mutex<usize>>, tokio::task::JoinHandle<()>) {
        let posts = Arc::new(Mutex::new(0));
        let app = axum::Router::new()
            .route("/api/v1/movie/{id}", axum::routing::get(timed_movie))
            .route("/api/v1/request", axum::routing::post(timed_post))
            .with_state(TimedState {
                details_delay,
                post_delay,
                posts: Arc::clone(&posts),
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("the fake server runs");
        });
        (client_for(&format!("http://{addr}")), posts, server)
    }

    #[tokio::test]
    async fn a_batch_stops_posting_once_the_wait_limit_has_passed() {
        // The first POST takes 400 ms, more than the 300 ms limit, so it
        // finishes past the deadline and no further POST is made: the
        // rest are notAttempted.
        let (client, posts, _server) =
            timed_seerr(Duration::ZERO, Duration::from_millis(400)).await;
        let input: Input = serde_json::from_value(json!({
            "items": [
                { "mediaType": "movie", "mediaId": 1 },
                { "mediaType": "movie", "mediaId": 2 },
                { "mediaType": "movie", "mediaId": 3 },
            ],
        }))
        .unwrap();

        let output = run_batched(&client, input, Duration::from_millis(300))
            .await
            .expect("the batch returns a structure");

        assert_eq!(*posts.lock().unwrap(), 1, "no further POST is made");
        assert_eq!(output["results"][0]["requested"], json!(true));
        assert_eq!(output["results"][1]["notAttempted"], json!(true));
        assert_eq!(output["results"][2]["notAttempted"], json!(true));
        assert_eq!(
            output["summary"],
            json!({
                "total": 3, "requested": 1, "skipped": 0, "failed": 0,
                "unclear": 0, "notAttempted": 2,
            })
        );
        assert!(
            output["note"].is_object(),
            "the batch says it stopped early"
        );
    }

    #[tokio::test]
    async fn a_batch_stops_planning_once_the_wait_limit_has_passed() {
        // Every details GET takes 300 ms, more than the 100 ms limit, so no
        // title is planned and nothing is posted.
        let (client, posts, _server) =
            timed_seerr(Duration::from_millis(300), Duration::ZERO).await;
        let input: Input = serde_json::from_value(json!({
            "items": [
                { "mediaType": "movie", "mediaId": 1 },
                { "mediaType": "movie", "mediaId": 2 },
            ],
        }))
        .unwrap();

        let output = run_batched(&client, input, Duration::from_millis(100))
            .await
            .expect("the batch returns a structure");

        assert_eq!(*posts.lock().unwrap(), 0, "nothing is posted");
        assert_eq!(output["summary"]["failed"], json!(2));
        assert_eq!(output["summary"]["notAttempted"], json!(0));
        for result in output["results"].as_array().expect("results") {
            assert_eq!(result["requested"], json!(false));
            assert!(
                result["error"]
                    .as_str()
                    .expect("error")
                    .contains("too slow"),
                "{result}"
            );
        }
    }

    #[tokio::test]
    async fn posting_shares_the_deadline_with_planning() {
        // Planning eats most of a 600 ms limit (three 500 ms lookups in
        // parallel), so only the first slow POST starts: the deadline is
        // the call's, not a fresh one measured from the first POST. With
        // a fresh limit, the two later POSTs would fit and the count
        // would be 3.
        let (client, posts, _server) =
            timed_seerr(Duration::from_millis(500), Duration::from_millis(250)).await;
        let input: Input = serde_json::from_value(json!({
            "items": [
                { "mediaType": "movie", "mediaId": 1 },
                { "mediaType": "movie", "mediaId": 2 },
                { "mediaType": "movie", "mediaId": 3 },
            ],
        }))
        .unwrap();

        let output = run_batched(&client, input, Duration::from_millis(600))
            .await
            .expect("the batch returns a structure");

        assert_eq!(
            *posts.lock().unwrap(),
            1,
            "planning used the limit, so only one POST started"
        );
        assert_eq!(output["results"][0]["requested"], json!(true));
        assert_eq!(output["results"][1]["notAttempted"], json!(true));
        assert_eq!(output["results"][2]["notAttempted"], json!(true));
        assert_eq!(
            output["summary"],
            json!({
                "total": 3, "requested": 1, "skipped": 0, "failed": 0,
                "unclear": 0, "notAttempted": 2,
            })
        );
    }
}
