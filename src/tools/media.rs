//! Types shared by the tools: Seerr's status codes and the `mediaInfo` block
//! of a title's details.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

/// A list of Seerr's objects. Null, or anything that isn't a list, is empty,
/// and entries that don't parse are dropped instead of failing the whole
/// thing, so one odd field can't sink a title.
pub(super) fn tolerant_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let items = match Value::deserialize(deserializer)? {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    Ok(items
        .into_iter()
        .filter_map(|item| serde_json::from_value(item).ok())
        .collect())
}

/// What one of Seerr's lists lost on the way in: how many entries couldn't
/// be read, and whether the field was present but wasn't a list at all.
/// `search_media`'s dedupe mode reads it to avoid claiming a title's state
/// from a half-read list; other tools ignore it.
#[derive(Debug, Default, PartialEq)]
pub struct ListLoss {
    /// Entries that were there but couldn't be read.
    pub dropped: usize,
    /// The field was present but not a list.
    pub malformed: bool,
}

impl ListLoss {
    /// Whether the list can't be trusted as complete: something was
    /// dropped, or what should have been a list wasn't one.
    pub fn lost(&self) -> bool {
        self.dropped > 0 || self.malformed
    }
}

/// Reads one of Seerr's lists the way [`tolerant_list`] does, and reports
/// what it lost. Missing or null is "none", not a loss.
fn tolerant_list_lossy<T, F>(value: Option<&Value>, parse: F) -> (Vec<T>, ListLoss)
where
    F: Fn(&Value) -> Option<T>,
{
    let mut loss = ListLoss::default();
    let items = match value {
        None | Some(Value::Null) => return (Vec::new(), loss),
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            loss.malformed = true;
            return (Vec::new(), loss);
        }
    };
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        match parse(item) {
            Some(entry) => entries.push(entry),
            None => loss.dropped += 1,
        }
    }
    (entries, loss)
}

/// A title for comparing: one Unicode form, lowercase, punctuation set
/// apart, single spaces. Accents stay, so "Cafe" and "Café" differ; a
/// title written with a combining accent still matches its precomposed
/// form, because both normalize to the same text.
pub fn normalize_title(title: &str) -> String {
    title
        .nfc()
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Seerr's status codes are numbers. Anything that isn't one becomes a code
/// no variant matches, i.e. `Unknown`, rather than failing the call.
fn lenient_code<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?.as_i64().unwrap_or(0))
}

/// A title's kind. Seerr uses these exact words.
#[derive(Clone, Copy, Debug, Deserialize, Hash, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    Movie,
    Tv,
}

/// Seerr's media status. Code 1, and a missing status, mean the title was
/// never requested. A code we don't know is `Unknown`: Seerr has the final
/// say, so it never blocks a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStatus {
    NotRequested,
    Pending,
    Processing,
    PartiallyAvailable,
    Available,
    Blocklisted,
    Deleted,
    Unknown,
}

impl MediaStatus {
    fn from_code(code: i64) -> Self {
        match code {
            1 => Self::NotRequested,
            2 => Self::Pending,
            3 => Self::Processing,
            4 => Self::PartiallyAvailable,
            5 => Self::Available,
            6 => Self::Blocklisted,
            7 => Self::Deleted,
            _ => Self::Unknown,
        }
    }
}

impl<'de> Deserialize<'de> for MediaStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_code(lenient_code(deserializer)?))
    }
}

/// The status of one of Seerr's requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Pending,
    Approved,
    Declined,
    Failed,
    Completed,
    Unknown,
}

impl RequestStatus {
    fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Pending,
            2 => Self::Approved,
            3 => Self::Declined,
            4 => Self::Failed,
            5 => Self::Completed,
            _ => Self::Unknown,
        }
    }
}

impl<'de> Deserialize<'de> for RequestStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_code(lenient_code(deserializer)?))
    }
}

/// The `mediaInfo` block of Seerr's title details. Every part may be
/// missing. The `*_loss` fields record what the tolerant lists lost, so a
/// tool can tell "nothing there" from "something there I couldn't read";
/// tools that don't ask ignore them.
#[derive(Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub status: Option<MediaStatus>,
    pub status_4k: Option<MediaStatus>,
    pub seasons: Vec<SeasonStatus>,
    pub requests: Vec<MediaRequest>,
    /// What the `seasons` list lost.
    pub seasons_loss: ListLoss,
    /// What the `requests` list lost.
    pub requests_loss: ListLoss,
    /// What the requests' own season lists lost, counted together.
    pub requested_seasons_loss: ListLoss,
}

/// Reads the block the way the tools always have: every part lenient, so
/// one odd field can't sink a title, and each list's loss recorded beside
/// it.
impl<'de> Deserialize<'de> for MediaInfo {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let fields = match value.as_object() {
            Some(fields) => fields,
            None => {
                return Err(serde::de::Error::invalid_value(
                    serde::de::Unexpected::Other("a mediaInfo object"),
                    &"an object",
                ));
            }
        };
        // A missing or null status is no status; anything else is read as
        // a code, exactly as before.
        let status_of = |name: &str| match fields.get(name) {
            None | Some(Value::Null) => None,
            Some(value) => Some(MediaStatus::from_code(value.as_i64().unwrap_or(0))),
        };
        let (seasons, seasons_loss) = tolerant_list_lossy(fields.get("seasons"), |entry| {
            serde_json::from_value::<SeasonStatus>(entry.clone()).ok()
        });
        let (requests_raw, mut requests_loss) = match fields.get("requests") {
            None | Some(Value::Null) => (Vec::new(), ListLoss::default()),
            Some(Value::Array(items)) => (items.clone(), ListLoss::default()),
            Some(_) => (
                Vec::new(),
                ListLoss {
                    dropped: 0,
                    malformed: true,
                },
            ),
        };
        let mut requests = Vec::with_capacity(requests_raw.len());
        let mut requested_seasons_loss = ListLoss::default();
        for entry in &requests_raw {
            match serde_json::from_value::<MediaRequest>(entry.clone()) {
                Ok(request) => {
                    // The same list this request's seasons were read from.
                    let (_, loss) = tolerant_list_lossy(entry.get("seasons"), |item| {
                        serde_json::from_value::<RequestedSeason>(item.clone()).ok()
                    });
                    requested_seasons_loss.dropped += loss.dropped;
                    requested_seasons_loss.malformed |= loss.malformed;
                    requests.push(request);
                }
                Err(_) => requests_loss.dropped += 1,
            }
        }
        Ok(Self {
            status: status_of("status"),
            status_4k: status_of("status4k"),
            seasons,
            requests,
            seasons_loss,
            requests_loss,
            requested_seasons_loss,
        })
    }
}

impl MediaInfo {
    /// The media status for one quality. A missing status means the title was
    /// never requested.
    pub fn status_for(&self, is_4k: bool) -> MediaStatus {
        pick(self.status, self.status_4k, is_4k).unwrap_or(MediaStatus::NotRequested)
    }

    /// The status of one season for one quality.
    pub fn season_status(&self, season_number: i64, is_4k: bool) -> MediaStatus {
        self.seasons
            .iter()
            .find(|season| season.season_number == season_number)
            .and_then(|season| pick(season.status, season.status_4k, is_4k))
            .unwrap_or(MediaStatus::NotRequested)
    }

    /// The status of one season for one quality as Seerr wrote it:
    /// `None` when the season isn't listed, or the quality has no status
    /// of its own. `season_status` folds that into "not requested"; this
    /// keeps the difference, which `search_media`'s dedupe mode needs.
    pub fn season_status_for(&self, season_number: i64, is_4k: bool) -> Option<MediaStatus> {
        self.seasons
            .iter()
            .find(|season| season.season_number == season_number)
            .and_then(|season| pick(season.status, season.status_4k, is_4k))
    }

    /// Whether a season is already covered, so requesting it again would add
    /// nothing: its status for the chosen quality isn't requestable, or a
    /// request for the same quality covers it. Declined and completed requests
    /// don't cover; a request with an unknown status does. Seerr has the final
    /// say, so an unknown status doesn't block. `request_media` and
    /// `search_media`'s dedupe mode both use this, so they can't disagree.
    pub fn season_covered(&self, season_number: i64, is_4k: bool) -> bool {
        let status = self.season_status(season_number, is_4k);
        let covered_by_status = !matches!(
            status,
            MediaStatus::NotRequested | MediaStatus::Deleted | MediaStatus::Unknown
        );
        covered_by_status
            || self.requests.iter().any(|request| {
                request.is_4k == is_4k
                    && !matches!(
                        request.status,
                        Some(RequestStatus::Declined) | Some(RequestStatus::Completed)
                    )
                    && request
                        .seasons
                        .iter()
                        .any(|season| season.season_number == season_number)
            })
    }
}

fn pick(
    status: Option<MediaStatus>,
    status_4k: Option<MediaStatus>,
    is_4k: bool,
) -> Option<MediaStatus> {
    if is_4k { status_4k } else { status }
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SeasonStatus {
    pub season_number: i64,
    #[serde(default)]
    pub status: Option<MediaStatus>,
    #[serde(rename = "status4k", default)]
    pub status_4k: Option<MediaStatus>,
}

/// One request recorded on a title.
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaRequest {
    #[serde(rename = "is4k", default)]
    pub is_4k: bool,
    #[serde(default)]
    pub status: Option<RequestStatus>,
    #[serde(default, deserialize_with = "tolerant_list")]
    pub seasons: Vec<RequestedSeason>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RequestedSeason {
    pub season_number: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn known_codes_map_to_their_statuses() {
        for (code, status) in [
            (1, MediaStatus::NotRequested),
            (2, MediaStatus::Pending),
            (3, MediaStatus::Processing),
            (4, MediaStatus::PartiallyAvailable),
            (5, MediaStatus::Available),
            (6, MediaStatus::Blocklisted),
            (7, MediaStatus::Deleted),
        ] {
            assert_eq!(MediaStatus::from_code(code), status);
        }
        for (code, status) in [
            (1, RequestStatus::Pending),
            (2, RequestStatus::Approved),
            (3, RequestStatus::Declined),
            (4, RequestStatus::Failed),
            (5, RequestStatus::Completed),
        ] {
            assert_eq!(RequestStatus::from_code(code), status);
        }
    }

    #[test]
    fn unknown_codes_become_unknown_instead_of_failing() {
        assert_eq!(MediaStatus::from_code(42), MediaStatus::Unknown);
        assert_eq!(RequestStatus::from_code(0), RequestStatus::Unknown);

        let status: MediaStatus = serde_json::from_value(serde_json::json!(42)).unwrap();
        assert_eq!(status, MediaStatus::Unknown);
        let status: RequestStatus = serde_json::from_value(serde_json::json!(99)).unwrap();
        assert_eq!(status, RequestStatus::Unknown);
    }

    #[test]
    fn unknown_serializes_as_unknown() {
        assert_eq!(
            serde_json::to_string(&MediaStatus::Unknown).unwrap(),
            "\"unknown\""
        );
        assert_eq!(
            serde_json::to_string(&RequestStatus::Unknown).unwrap(),
            "\"unknown\""
        );
    }

    #[test]
    fn statuses_that_are_not_numbers_become_unknown_instead_of_failing() {
        for garbage in [
            json!("banana"),
            json!(true),
            json!({}),
            json!([1]),
            json!(2.5),
        ] {
            let status: MediaStatus = serde_json::from_value(garbage.clone()).unwrap();
            assert_eq!(status, MediaStatus::Unknown, "{garbage}");
            let status: RequestStatus = serde_json::from_value(garbage).unwrap();
            assert_eq!(status, RequestStatus::Unknown);
        }
    }

    #[test]
    fn weird_media_info_does_not_sink_the_call() {
        let info: MediaInfo = serde_json::from_value(json!({
            "status": "banana",
            "status4k": true,
            "seasons": null,
            "requests": [
                { "status": {}, "seasons": [{ "seasonNumber": 1 }, { "noNumber": 2 }] },
                "garbage",
            ],
        }))
        .unwrap();
        assert_eq!(info.status, Some(MediaStatus::Unknown));
        assert_eq!(info.status_4k, Some(MediaStatus::Unknown));
        assert!(info.seasons.is_empty(), "a null season list is empty");
        assert_eq!(info.requests.len(), 1, "the garbage entry is dropped");
        assert_eq!(info.requests[0].status, Some(RequestStatus::Unknown));
        assert_eq!(
            info.requests[0].seasons,
            vec![RequestedSeason { season_number: 1 }],
            "entries without a season number are dropped"
        );

        let bare: MediaInfo = serde_json::from_value(json!({})).unwrap();
        assert_eq!(bare.status, None, "a missing status stays missing");
    }

    #[test]
    fn season_entries_without_a_number_are_dropped() {
        let info: MediaInfo = serde_json::from_value(json!({
            "seasons": [
                { "seasonNumber": 1, "status": 5 },
                { "status": 5 },
                { "seasonNumber": "two", "status": 5 },
                42,
            ],
        }))
        .unwrap();
        assert_eq!(
            info.seasons,
            vec![SeasonStatus {
                season_number: 1,
                status: Some(MediaStatus::Available),
                status_4k: None,
            }]
        );
    }

    #[test]
    fn the_lossy_lists_record_what_they_dropped() {
        let info: MediaInfo = serde_json::from_value(json!({
            "seasons": [
                { "seasonNumber": 1, "status": 5 },
                { "noNumber": 2 },
                42,
            ],
            "requests": [
                { "is4k": false, "seasons": [ { "seasonNumber": 1 }, { "noNumber": 2 } ] },
                "garbage",
            ],
        }))
        .unwrap();
        assert_eq!(info.seasons_loss.dropped, 2, "the odd entries");
        assert!(!info.seasons_loss.malformed);
        assert!(info.seasons_loss.lost());
        assert_eq!(info.requests_loss.dropped, 1, "the garbage request");
        assert_eq!(
            info.requested_seasons_loss.dropped, 1,
            "the request's odd season entry"
        );

        // Missing or null stays "none", not a loss.
        let bare: MediaInfo =
            serde_json::from_value(json!({ "seasons": null, "requests": null })).unwrap();
        assert!(!bare.seasons_loss.lost());
        assert!(!bare.requests_loss.lost());
        assert!(!bare.requested_seasons_loss.lost());
        let missing: MediaInfo = serde_json::from_value(json!({})).unwrap();
        assert!(!missing.seasons_loss.lost());

        // A field that isn't a list is malformed, not empty-and-fine.
        let odd: MediaInfo =
            serde_json::from_value(json!({ "seasons": "banana", "requests": {} })).unwrap();
        assert!(odd.seasons_loss.malformed && odd.seasons_loss.lost());
        assert!(odd.requests_loss.malformed && odd.requests_loss.lost());

        // A request whose own seasons aren't a list.
        let odd_request: MediaInfo = serde_json::from_value(json!({
            "requests": [ { "is4k": false, "seasons": "banana" } ],
        }))
        .unwrap();
        assert!(odd_request.requested_seasons_loss.malformed);
        assert!(odd_request.requested_seasons_loss.lost());
    }

    #[test]
    fn titles_normalize_in_one_unicode_form_but_keep_accents() {
        // A precomposed accent and a combining one are the same title.
        assert_eq!(
            normalize_title("Caf\u{e9}"),
            normalize_title("Cafe\u{0301}")
        );
        // Stripping accents would make these the same; they stay apart.
        assert_ne!(normalize_title("Cafe"), normalize_title("Caf\u{e9}"));
        assert_eq!(
            normalize_title("Fight  Club!"),
            normalize_title("fight club")
        );
        // A title made only of punctuation normalizes to nothing.
        assert_eq!(normalize_title("!!!"), "");
        assert_eq!(normalize_title("$"), "");
    }
}
