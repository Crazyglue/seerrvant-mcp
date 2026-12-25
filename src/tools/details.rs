//! The `get_media_details` tool: reads one title's details from Seerr, or a
//! batch of them. Only GETs are made, and nothing is read from
//! `mediaInfo.requests`, which carries user email addresses.

use std::collections::VecDeque;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    seerr::{SeerrError, UserClient},
    tools::{
        ToolError,
        media::{MediaInfo, MediaStatus, MediaType},
    },
};

/// The most titles one batch may carry.
const MAX_ITEMS: usize = 20;
/// The most titles fetched at the same time in a batch.
const MAX_IN_FLIGHT: usize = 5;
/// The language sent to Seerr when the caller doesn't name one.
const DEFAULT_LANGUAGE: &str = "en";
/// A whole batch must finish within this. One slow title can take about a
/// minute, three attempts of 20 seconds, and a batch of 20 runs in four
/// rounds, so an unfinished batch could otherwise hang for minutes. Titles
/// already fetched are kept; the unfinished ones get [`TOO_SLOW`].
const BATCH_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
/// The error for a title whose fetch the batch limit cancelled.
const TOO_SLOW: &str = "Seerr was too slow, so this title wasn't read. Try again with fewer titles";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// The kind of media, "movie" or "tv". With `mediaId`, for one title.
    pub media_type: Option<MediaType>,
    /// The TMDB id of the title, from search_media.
    pub media_id: Option<u64>,
    /// Up to 20 titles, each a `mediaType` and `mediaId` pair, for a batch.
    pub items: Option<Vec<Item>>,
    /// How much detail to return: "basic", "standard" (the default) or "full".
    pub level: Option<Level>,
    /// Return only these fields. Overrides `level`.
    pub fields: Option<Vec<Field>>,
    /// The language for titles and overviews, for example "en".
    pub language: Option<String>,
}

/// One title in a batch.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Item {
    /// The kind of media, "movie" or "tv".
    pub media_type: MediaType,
    /// The TMDB id of the title, from search_media.
    pub media_id: u64,
}

/// How much detail a title gets.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Basic,
    Standard,
    Full,
}

/// Every field a title's output can carry. `fields` accepts exactly these
/// names and rejects anything else.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Field {
    MediaType,
    TmdbId,
    Title,
    Year,
    Status,
    Status4k,
    Overview,
    Genres,
    ReleaseDate,
    ReleaseStatus,
    Rating,
    Runtime,
    NumberOfSeasons,
    NumberOfEpisodes,
    OriginalTitle,
    OriginalLanguage,
    Tagline,
    ImdbId,
    Directors,
    Creators,
    Cast,
    Networks,
    Keywords,
    Seasons,
}
/// What Seerr's details endpoint gives us, for either media type. Every field
/// is read leniently: null, missing or garbage becomes `None`, never a
/// failed call.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    #[serde(default, deserialize_with = "lenient_string")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    name: Option<String>,
    /// Seerr's release text, such as "Released". Not the availability status,
    /// which lives in `media_info`.
    #[serde(default, deserialize_with = "lenient_string")]
    status: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    release_date: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    first_air_date: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    runtime: Option<u64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    vote_average: Option<f64>,
    #[serde(default, deserialize_with = "lenient_string")]
    original_title: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    original_name: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    original_language: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    tagline: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    imdb_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_nested")]
    external_ids: Option<ExternalIds>,
    #[serde(default, deserialize_with = "lenient_u64")]
    number_of_seasons: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    number_of_episodes: Option<u64>,
    #[serde(default, deserialize_with = "lenient_list")]
    genres: Option<Vec<Named>>,
    #[serde(default, deserialize_with = "lenient_list")]
    keywords: Option<Vec<Named>>,
    #[serde(default, deserialize_with = "lenient_list")]
    networks: Option<Vec<Named>>,
    #[serde(default, deserialize_with = "lenient_list")]
    created_by: Option<Vec<Named>>,
    #[serde(default, deserialize_with = "lenient_nested")]
    credits: Option<Credits>,
    #[serde(default, deserialize_with = "lenient_list")]
    seasons: Option<Vec<Season>>,
    /// The availability block. Its `requests` carry user email addresses,
    /// which this tool never reads or outputs.
    #[serde(default, deserialize_with = "lenient_availability")]
    media_info: Availability,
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

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalIds {
    #[serde(default, deserialize_with = "lenient_string")]
    imdb_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credits {
    #[serde(default, deserialize_with = "lenient_list")]
    cast: Option<Vec<CastMember>>,
    #[serde(default, deserialize_with = "lenient_list")]
    crew: Option<Vec<CrewMember>>,
}

/// One cast entry: a person in a title.
#[derive(Debug, Deserialize)]
struct CastMember {
    #[serde(default, deserialize_with = "lenient_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    character: Option<String>,
}

/// One crew entry: a person with a job, such as Director.
#[derive(Debug, Deserialize)]
struct CrewMember {
    #[serde(default, deserialize_with = "lenient_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    job: Option<String>,
}

/// One season of a show, as Seerr lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Season {
    season_number: i64,
    #[serde(default, deserialize_with = "lenient_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    episode_count: Option<u64>,
    #[serde(default, deserialize_with = "lenient_string")]
    air_date: Option<String>,
}

/// A Seerr object with a name: a genre, keyword, network or creator.
#[derive(Debug, Deserialize)]
struct Named {
    #[serde(default, deserialize_with = "lenient_string")]
    name: Option<String>,
}

/// A string Seerr may send as null, missing or garbage; it all becomes
/// `None`.
fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?
        .as_str()
        .map(str::to_owned))
}

/// A whole number Seerr may send as null, missing or garbage; it all becomes
/// `None`.
fn lenient_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?.as_u64())
}

/// A number Seerr may send as null, missing or garbage; it all becomes
/// `None`.
fn lenient_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?.as_f64())
}

/// A list of Seerr objects. Null, missing or anything else that isn't a list
/// becomes `None`, and entries that don't parse are dropped, so one odd
/// entry can't sink a title.
fn lenient_list<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let items = match Value::deserialize(deserializer)? {
        Value::Array(items) => items,
        _ => return Ok(None),
    };
    Ok(Some(
        items
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect(),
    ))
}

/// A nested Seerr object. Null, missing or garbage becomes `None`, so one odd
/// block can't sink a title.
fn lenient_nested<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    if !value.is_object() {
        return Ok(None);
    }
    Ok(serde_json::from_value(value).ok())
}

/// What a validated call asks for: one title, or a batch of them.
enum Request {
    Single(MediaType, u64),
    Batch(Vec<(MediaType, u64)>),
}

/// Rejects input that can't be handled, before any call to Seerr.
fn plan(input: &Input) -> Result<Request, ToolError> {
    match (&input.media_type, &input.media_id, &input.items) {
        (Some(media_type), Some(media_id), None) => {
            if *media_id == 0 {
                return Err(ToolError::Input(
                    "mediaId must be a positive TMDB id".into(),
                ));
            }
            Ok(Request::Single(*media_type, *media_id))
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
            for item in items {
                if item.media_id == 0 {
                    return Err(ToolError::Input(
                        "mediaId must be a positive TMDB id".into(),
                    ));
                }
            }
            Ok(Request::Batch(
                items
                    .iter()
                    .map(|item| (item.media_type, item.media_id))
                    .collect(),
            ))
        }
        (None, None, None) => Err(ToolError::Input(
            "name one title with mediaType and mediaId, or a batch with items".into(),
        )),
        (_, _, _) => Err(ToolError::Input(
            "give either mediaType with mediaId, or items, not both".into(),
        )),
    }
}

/// The fields each level adds to the one below it.
const BASIC_FIELDS: [Field; 4] = [Field::Title, Field::Year, Field::Status, Field::Status4k];
const STANDARD_FIELDS: [Field; 8] = [
    Field::Overview,
    Field::Genres,
    Field::ReleaseDate,
    Field::ReleaseStatus,
    Field::Rating,
    Field::Runtime,
    Field::NumberOfSeasons,
    Field::NumberOfEpisodes,
];
const FULL_FIELDS: [Field; 10] = [
    Field::OriginalTitle,
    Field::OriginalLanguage,
    Field::Tagline,
    Field::ImdbId,
    Field::Directors,
    Field::Creators,
    Field::Cast,
    Field::Networks,
    Field::Keywords,
    Field::Seasons,
];

/// The fields to return: `fields` when given, otherwise the chosen `level`.
fn selection(input: &Input) -> Result<Vec<Field>, ToolError> {
    if let Some(fields) = &input.fields {
        if fields.is_empty() {
            return Err(ToolError::Input(
                "the fields list is empty; name the fields to return".into(),
            ));
        }
        let mut unique: Vec<Field> = Vec::new();
        for field in fields {
            if !unique.contains(field) {
                unique.push(*field);
            }
        }
        return Ok(unique);
    }
    let mut selected: Vec<Field> = BASIC_FIELDS.to_vec();
    match input.level.unwrap_or(Level::Standard) {
        Level::Basic => {}
        Level::Standard => selected.extend(STANDARD_FIELDS),
        Level::Full => {
            selected.extend(STANDARD_FIELDS);
            selected.extend(FULL_FIELDS);
        }
    }
    Ok(selected)
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    let request = plan(&input)?;
    let selected = selection(&input)?;
    let language = input.language.as_deref().unwrap_or(DEFAULT_LANGUAGE);

    match request {
        Request::Single(media_type, media_id) => {
            let details = fetch(client, media_type, media_id, language).await?;
            Ok(build_title(media_type, media_id, &details, &selected))
        }
        Request::Batch(items) => {
            // Each distinct title is fetched once, no matter how often it
            // appears in the batch. Batches are small, so a scan beats a
            // map keyed by a type that isn't hashable.
            let mut unique: Vec<(MediaType, u64)> = Vec::new();
            let mut index_of: Vec<usize> = Vec::with_capacity(items.len());
            for item in &items {
                match unique.iter().position(|title| title == item) {
                    Some(position) => index_of.push(position),
                    None => {
                        index_of.push(unique.len());
                        unique.push(*item);
                    }
                }
            }

            let fetched = fetch_all(client, &unique, language, &selected, BATCH_LIMIT).await;

            // Results keep the input order, and one failure doesn't fail
            // the rest.
            let mut results = Vec::with_capacity(items.len());
            let mut succeeded = 0;
            let mut failed = 0;
            for (position, item) in items.iter().enumerate() {
                let index = index_of[position];
                match &fetched[index] {
                    Ok(title) => {
                        succeeded += 1;
                        results.push(title.clone());
                    }
                    Err(error) => {
                        failed += 1;
                        results.push(json!({
                            "mediaType": item.0,
                            "tmdbId": item.1,
                            "error": error.to_string(),
                        }));
                    }
                }
            }
            Ok(json!({
                "results": results,
                "summary": {
                    "total": items.len(),
                    "succeeded": succeeded,
                    "failed": failed,
                },
            }))
        }
    }
}

/// One title's details from Seerr, with the caller's language. Seerr always
/// answers with an object carrying a numeric `id`; an answer that isn't one
/// isn't a title, so the call fails as a bad response instead of reporting
/// it as one.
async fn fetch(
    client: &UserClient,
    media_type: MediaType,
    media_id: u64,
    language: &str,
) -> Result<Details, ToolError> {
    let path = match media_type {
        MediaType::Movie => format!("/movie/{media_id}"),
        MediaType::Tv => format!("/tv/{media_id}"),
    };
    let answer: Value = client.get(&path, &[("language", language)]).await?;
    let is_title = match &answer {
        Value::Object(fields) => fields.get("id").is_some_and(Value::is_number),
        _ => false,
    };
    if !is_title {
        return Err(SeerrError::BadResponse.into());
    }
    // Every field of `Details` is read leniently, so this only fails on
    // shapes the deserializer itself can't take.
    Ok(serde_json::from_value(answer).map_err(|_| SeerrError::BadResponse)?)
}

/// Fetches every distinct title, at most [`MAX_IN_FLIGHT`] at a time. The
/// answers land in the order of `titles`, one failure each. A batch that
/// runs past `limit` keeps the titles already fetched; the unfinished ones
/// are cancelled and get [`TOO_SLOW`].
async fn fetch_all(
    client: &UserClient,
    titles: &[(MediaType, u64)],
    language: &str,
    selected: &[Field],
    limit: std::time::Duration,
) -> Vec<Result<Value, ToolError>> {
    let started = tokio::time::Instant::now();
    let mut set = tokio::task::JoinSet::new();
    let mut queue: VecDeque<usize> = (0..titles.len()).collect();
    let mut slots: Vec<Option<Result<Value, ToolError>>> =
        (0..titles.len()).map(|_| None).collect();
    let mut in_flight = 0;

    while !queue.is_empty() || in_flight > 0 {
        while in_flight < MAX_IN_FLIGHT {
            let Some(index) = queue.pop_front() else {
                break;
            };
            let (media_type, media_id) = titles[index];
            in_flight += 1;
            let client = client.clone();
            let language = language.to_owned();
            let selected = selected.to_vec();
            set.spawn(async move {
                let outcome = match fetch(&client, media_type, media_id, &language).await {
                    Ok(details) => Ok(build_title(media_type, media_id, &details, &selected)),
                    Err(error) => Err(error),
                };
                (index, outcome)
            });
        }
        let remaining = limit.saturating_sub(started.elapsed());
        match tokio::time::timeout(remaining, set.join_next()).await {
            // The fetch tasks only await and build JSON, so they never
            // panic.
            Ok(Some(joined)) => {
                in_flight -= 1;
                let (index, outcome) = joined.expect("detail fetches don't panic");
                slots[index] = Some(outcome);
            }
            Ok(None) => break,
            // The batch ran out of time. Dropping the set cancels the
            // unfinished fetches; the slots left empty become TOO_SLOW.
            Err(_) => break,
        }
    }

    slots
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err(ToolError::Input(TOO_SLOW.to_owned()))))
        .collect()
}

/// One title's output: the fields that always appear, then each selected
/// field that applies to the media type. Fields that don't apply are left
/// out; values Seerr doesn't have are null.
fn build_title(
    media_type: MediaType,
    media_id: u64,
    details: &Details,
    selected: &[Field],
) -> Value {
    let has = |field: Field| selected.contains(&field);
    let mut out = serde_json::Map::new();
    out.insert("mediaType".to_owned(), json!(media_type));
    out.insert("tmdbId".to_owned(), json!(media_id));

    if has(Field::Title) {
        out.insert("title".to_owned(), json!(title_of(media_type, details)));
    }
    if has(Field::Year) {
        out.insert("year".to_owned(), json!(year(media_type, details)));
    }
    if has(Field::Status) {
        out.insert(
            "status".to_owned(),
            json!(availability_status(&details.media_info, |info| info.status)),
        );
    }
    if has(Field::Status4k) {
        out.insert(
            "status4k".to_owned(),
            json!(availability_status(&details.media_info, |info| info.status_4k)),
        );
    }
    if has(Field::Overview) {
        out.insert("overview".to_owned(), json!(details.overview));
    }
    if has(Field::Genres) {
        out.insert("genres".to_owned(), json!(names(&details.genres)));
    }
    if has(Field::ReleaseDate) {
        out.insert(
            "releaseDate".to_owned(),
            json!(release_date(media_type, details)),
        );
    }
    if has(Field::ReleaseStatus) {
        // Seerr's top-level status is release text, not the availability
        // status above.
        out.insert("releaseStatus".to_owned(), json!(details.status));
    }
    if has(Field::Rating) {
        out.insert("rating".to_owned(), json!(details.vote_average));
    }
    if media_type == MediaType::Movie {
        if has(Field::Runtime) {
            out.insert("runtime".to_owned(), json!(details.runtime));
        }
        if has(Field::Directors) {
            out.insert("directors".to_owned(), json!(directors(&details.credits)));
        }
    } else {
        if has(Field::NumberOfSeasons) {
            out.insert(
                "numberOfSeasons".to_owned(),
                json!(details.number_of_seasons),
            );
        }
        if has(Field::NumberOfEpisodes) {
            out.insert(
                "numberOfEpisodes".to_owned(),
                json!(details.number_of_episodes),
            );
        }
        if has(Field::Creators) {
            out.insert("creators".to_owned(), json!(names(&details.created_by)));
        }
        if has(Field::Networks) {
            out.insert("networks".to_owned(), json!(names(&details.networks)));
        }
        if has(Field::Seasons) {
            out.insert("seasons".to_owned(), json!(seasons(details)));
        }
    }
    if has(Field::OriginalTitle) {
        out.insert(
            "originalTitle".to_owned(),
            json!(
                details
                    .original_title
                    .as_deref()
                    .or(details.original_name.as_deref())
            ),
        );
    }
    if has(Field::OriginalLanguage) {
        out.insert(
            "originalLanguage".to_owned(),
            json!(details.original_language),
        );
    }
    if has(Field::Tagline) {
        out.insert("tagline".to_owned(), json!(details.tagline));
    }
    if has(Field::ImdbId) {
        out.insert(
            "imdbId".to_owned(),
            json!(details.imdb_id.as_deref().or_else(|| {
                details
                    .external_ids
                    .as_ref()
                    .and_then(|ids| ids.imdb_id.as_deref())
            })),
        );
    }
    if has(Field::Cast) {
        out.insert("cast".to_owned(), json!(cast(&details.credits)));
    }
    if has(Field::Keywords) {
        out.insert("keywords".to_owned(), json!(names(&details.keywords)));
    }

    Value::Object(out)
}

/// The title of either media type: Seerr calls a movie's `title` and a
/// show's `name`.
fn title_of(media_type: MediaType, details: &Details) -> Option<&str> {
    match media_type {
        MediaType::Movie => details.title.as_deref().or(details.name.as_deref()),
        MediaType::Tv => details.name.as_deref().or(details.title.as_deref()),
    }
}

/// The year of either media type, read from its release date.
fn year(media_type: MediaType, details: &Details) -> Option<u16> {
    let date = release_date(media_type, details);
    date.and_then(|date| date.get(..4))
        .and_then(|year| year.parse().ok())
}

/// A movie's `releaseDate`, or a show's `firstAirDate`.
fn release_date(media_type: MediaType, details: &Details) -> Option<&str> {
    match media_type {
        MediaType::Movie => details.release_date.as_deref(),
        MediaType::Tv => details.first_air_date.as_deref(),
    }
}

/// The names of a list of Seerr objects with names. Entries without a name
/// are dropped; a list Seerr didn't send stays null.
fn names(list: &Option<Vec<Named>>) -> Option<Vec<String>> {
    list.as_ref()
        .map(|items| items.iter().filter_map(|item| item.name.clone()).collect())
}

/// The names of the crew members whose job is Director. A credits block
/// Seerr didn't send stays null.
fn directors(credits: &Option<Credits>) -> Option<Vec<String>> {
    let crew = credits.as_ref()?.crew.as_ref()?;
    Some(
        crew.iter()
            .filter(|member| member.job.as_deref() == Some("Director"))
            .filter_map(|member| member.name.clone())
            .collect(),
    )
}

/// The first ten cast members, by name and character.
fn cast(credits: &Option<Credits>) -> Option<Vec<Value>> {
    let members = credits.as_ref()?.cast.as_ref()?;
    Some(
        members
            .iter()
            .take(10)
            .map(|member| {
                json!({
                    "name": member.name,
                    "character": member.character,
                })
            })
            .collect(),
    )
}

/// A show's seasons, each with its availability from `mediaInfo`.
fn seasons(details: &Details) -> Option<Vec<Value>> {
    let listed = details.seasons.as_ref()?;
    Some(
        listed
            .iter()
            .map(|season| {
                json!({
                    "seasonNumber": season.season_number,
                    "name": season.name,
                    "episodeCount": season.episode_count,
                    "airDate": season.air_date,
                    "status": season_status(&details.media_info, season.season_number, false),
                    "status4k": season_status(&details.media_info, season.season_number, true),
                })
            })
            .collect(),
    )
}

/// The availability status for one quality: not requested when Seerr sent
/// no `mediaInfo`, unknown when it sent one the tool can't read, and
/// otherwise the status inside it, which may itself be missing.
fn availability_status(
    availability: &Availability,
    status_of: fn(&MediaInfo) -> Option<MediaStatus>,
) -> MediaStatus {
    match availability {
        Availability::Absent => MediaStatus::NotRequested,
        Availability::Unreadable => MediaStatus::Unknown,
        Availability::Readable(info) => status_of(info).unwrap_or(MediaStatus::NotRequested),
    }
}

/// One season's availability, read the same way as the title's own.
fn season_status(availability: &Availability, season_number: i64, is_4k: bool) -> MediaStatus {
    match availability {
        Availability::Absent => MediaStatus::NotRequested,
        Availability::Unreadable => MediaStatus::Unknown,
        Availability::Readable(info) => info.season_status(season_number, is_4k),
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
    use std::time::Duration;

    /// A fake Seerr whose movie answers sleep for `movie_delay` and whose
    /// TV answers are immediate, so a batch with a short limit keeps the
    /// fast titles and cancels the slow ones.
    async fn fake_seerr(movie_delay: Duration) -> UserClient {
        async fn movie(State(delay): State<Duration>, Path(id): Path<u64>) -> axum::Json<Value> {
            tokio::time::sleep(delay).await;
            axum::Json(json!({ "id": id, "title": "Slow Movie" }))
        }
        async fn tv(Path(id): Path<u64>) -> axum::Json<Value> {
            axum::Json(json!({ "id": id, "name": "Fast Show" }))
        }

        let app = axum::Router::new()
            .route("/api/v1/movie/{id}", axum::routing::get(movie))
            .route("/api/v1/tv/{id}", axum::routing::get(tv))
            .with_state(movie_delay);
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
    async fn a_batch_past_its_limit_keeps_fast_titles_and_cancels_slow_ones() {
        let client = fake_seerr(Duration::from_secs(10)).await;
        let titles = [(MediaType::Tv, 1399u64), (MediaType::Movie, 550)];

        let fetched = fetch_all(
            &client,
            &titles,
            "en",
            &[Field::Title],
            Duration::from_millis(200),
        )
        .await;

        match &fetched[0] {
            Ok(title) => assert_eq!(title["title"], json!("Fast Show")),
            Err(error) => panic!("the fast title failed: {error}"),
        }
        match &fetched[1] {
            Err(error) => assert_eq!(error.to_string(), TOO_SLOW),
            Ok(title) => panic!("the slow title should be cancelled, got {title}"),
        }
    }
}
