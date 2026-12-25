//! The `get_service_details` tool: one Radarr or Sonarr server's profiles,
//! root folders and tags. Read-only, so it never posts.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::{
    seerr::{SeerrError, UserClient},
    tools::{ToolError, services::ServiceType},
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// Which kind of server: "radarr" or "sonarr".
    pub service_type: ServiceType,
    /// The id of the server, from get_services. Defaults to 0, usually the
    /// first server added, which isn't always the default one.
    #[serde(default)]
    pub server_id: u64,
}

/// What Seerr's `/service/{type}/{id}` answers with. A missing or unreadable
/// `server` object makes the whole answer unreadable; the lists are read
/// leniently, and what they lost is reported.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    server: Server,
    #[serde(default)]
    profiles: LenientList<Named>,
    #[serde(default)]
    root_folders: LenientList<RootFolder>,
    #[serde(default)]
    tags: LenientList<Tag>,
    #[serde(default)]
    language_profiles: LenientList<Named>,
}

/// One server block. Seerr can leave fields out, so every field is read
/// leniently and an odd one is null rather than a guess.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Server {
    #[serde(default, deserialize_with = "lenient_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient_flag")]
    is_4k: Option<bool>,
    #[serde(default, deserialize_with = "lenient_flag")]
    is_default: Option<bool>,
    #[serde(default, deserialize_with = "lenient_string")]
    active_directory: Option<String>,
    #[serde(default, deserialize_with = "lenient_id")]
    active_profile_id: Option<u64>,
    #[serde(default)]
    active_tags: LenientList<u64>,
    // Sonarr only: Seerr leaves these out for servers without anime or
    // language settings.
    #[serde(default, deserialize_with = "lenient_string")]
    active_anime_directory: Option<String>,
    #[serde(default, deserialize_with = "lenient_id")]
    active_anime_profile_id: Option<u64>,
    #[serde(default)]
    active_anime_tags: LenientList<u64>,
    #[serde(default, deserialize_with = "lenient_id")]
    active_language_profile_id: Option<u64>,
    #[serde(default, deserialize_with = "lenient_id")]
    active_anime_language_profile_id: Option<u64>,
}

/// One list Seerr sent, read leniently. Entries that don't parse are dropped
/// and counted, so the answer can say how much was lost. Seerr may leave a
/// field out or send null, or send a value that isn't a list at all.
#[derive(Debug, PartialEq)]
enum LenientList<T> {
    /// Seerr sent nothing or null.
    Absent,
    /// Seerr sent a value that isn't a list.
    NotAList,
    /// The entries that parsed, and how many didn't.
    List { items: Vec<T>, dropped: usize },
}

impl<T> Default for LenientList<T> {
    /// A field Seerr left out is absent.
    fn default() -> Self {
        Self::Absent
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for LenientList<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)? {
            Value::Null => Self::Absent,
            Value::Array(items) => {
                let mut dropped = 0;
                let entries = items
                    .into_iter()
                    .filter_map(|item| match serde_json::from_value(item) {
                        Ok(entry) => Some(entry),
                        Err(_) => {
                            dropped += 1;
                            None
                        }
                    })
                    .collect();
                Self::List {
                    items: entries,
                    dropped,
                }
            }
            _ => Self::NotAList,
        })
    }
}

impl<T> LenientList<T> {
    /// How many entries didn't parse.
    fn dropped(&self) -> usize {
        match self {
            Self::List { dropped, .. } => *dropped,
            _ => 0,
        }
    }
}

/// A quality or language profile: Seerr sends only its id and name.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Named {
    id: u64,
    name: String,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RootFolder {
    id: u64,
    #[serde(default)]
    path: Option<String>,
    /// Bytes. Seerr leaves these out when it can't read the disk.
    #[serde(default)]
    free_space: Option<u64>,
    #[serde(default)]
    total_space: Option<u64>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Tag {
    id: u64,
    label: String,
}

/// A string Seerr may send in a shape we can't read; it counts as missing.
fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?
        .as_str()
        .map(str::to_owned))
}

/// An id Seerr may send in a shape we can't read; it counts as missing.
fn lenient_id<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?.as_u64())
}

/// A flag Seerr may send in a shape we can't read; it counts as missing.
fn lenient_flag<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?.as_bool())
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    let kind = input.service_type.name();
    let path = format!("/service/{kind}/{}", input.server_id);
    let details: Details = match client.get(&path, &[]).await {
        Ok(details) => details,
        // Seerr answers 404 when no server of this kind has this id.
        Err(SeerrError::NotFound) => {
            return Err(ToolError::Input(format!(
                "no {kind} server with id {} exists; use get_services to find the ids",
                input.server_id
            )));
        }
        // A 500 carries Seerr's own message, e.g. when it can't reach the
        // server; it passes through as it is.
        Err(error) => return Err(error.into()),
    };

    let server = &details.server;

    // Lists whose entries were dropped, reported so nobody picks from an
    // incomplete list or believes the server has none.
    let mut unreadable = Map::new();
    note_dropped(&mut unreadable, "profiles", details.profiles.dropped());
    note_dropped(
        &mut unreadable,
        "rootFolders",
        details.root_folders.dropped(),
    );
    note_dropped(&mut unreadable, "tags", details.tags.dropped());
    note_dropped(
        &mut unreadable,
        "languageProfiles",
        details.language_profiles.dropped(),
    );
    note_dropped(&mut unreadable, "activeTags", server.active_tags.dropped());
    note_dropped(
        &mut unreadable,
        "activeAnimeTags",
        server.active_anime_tags.dropped(),
    );

    let mut server_output = json!({
        "serviceType": kind,
        "serverId": input.server_id,
        "name": server.name,
        "is4k": server.is_4k,
        "isDefault": server.is_default,
        "activeDirectory": server.active_directory,
        "activeProfileId": server.active_profile_id,
        "activeTags": match &server.active_tags {
            LenientList::List { items, .. } => Some(items),
            _ => None,
        },
    });
    if input.service_type == ServiceType::Sonarr {
        if let Some(directory) = server.active_anime_directory.as_deref() {
            server_output["activeAnimeDirectory"] = json!(directory);
        }
        if let Some(id) = server.active_anime_profile_id {
            server_output["activeAnimeProfileId"] = json!(id);
        }
        match &server.active_anime_tags {
            LenientList::List { items, .. } => server_output["activeAnimeTags"] = json!(items),
            LenientList::NotAList => server_output["activeAnimeTags"] = Value::Null,
            LenientList::Absent => {}
        }
        if let Some(id) = server.active_language_profile_id {
            server_output["activeLanguageProfileId"] = json!(id);
        }
        if let Some(id) = server.active_anime_language_profile_id {
            server_output["activeAnimeLanguageProfileId"] = json!(id);
        }
    }

    let mut output = json!({
        "server": server_output,
        "profiles": match &details.profiles {
            LenientList::List { items, .. } => Some(
                items
                    .iter()
                    .map(|profile| json!({ "id": profile.id, "name": profile.name }))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        },
        "rootFolders": match &details.root_folders {
            LenientList::List { items, .. } => Some(
                items
                    .iter()
                    .map(|folder| json!({
                        "id": folder.id,
                        "path": folder.path,
                        "freeSpace": folder.free_space,
                        "totalSpace": folder.total_space,
                    }))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        },
        "tags": match &details.tags {
            LenientList::List { items, .. } => Some(
                items
                    .iter()
                    .map(|tag| json!({ "id": tag.id, "label": safe_label(&tag.label) }))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        },
    });
    if !unreadable.is_empty() {
        output["unreadable"] = Value::Object(unreadable);
    }
    // Seerr sends null for language profiles on Sonarr 4 and later, and
    // nothing for Radarr; both leave the field out. A value that isn't a
    // list becomes null.
    match &details.language_profiles {
        LenientList::List { items, .. } => {
            output["languageProfiles"] = json!(
                items
                    .iter()
                    .map(|profile| json!({ "id": profile.id, "name": profile.name }))
                    .collect::<Vec<_>>()
            )
        }
        LenientList::NotAList => output["languageProfiles"] = Value::Null,
        LenientList::Absent => {}
    }
    Ok(output)
}

/// Records how many entries a list lost, for the `unreadable` report. A list
/// that lost nothing is left out.
fn note_dropped(unreadable: &mut Map<String, Value>, name: &str, dropped: usize) {
    if dropped > 0 {
        unreadable.insert(name.to_owned(), json!(dropped));
    }
}

/// Seerr can create tags from user names, so a label can hold an email
/// address. Those never reach the output; the id stays, so the tag is still
/// countable.
fn safe_label(label: &str) -> String {
    if label.contains('@') {
        "Hidden (contains an email address)".to_owned()
    } else {
        label.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server block Seerr's answers carry, as a fixture.
    fn server_block() -> Value {
        json!({
            "id": 1,
            "name": "Sam's Radarr",
            "is4k": true,
            "isDefault": false,
            "activeDirectory": "/movies",
            "activeProfileId": 3,
            "activeTags": [1, 2],
        })
    }

    #[test]
    fn labels_with_an_email_address_are_hidden() {
        assert_eq!(
            safe_label("sam@example.com"),
            "Hidden (contains an email address)"
        );
        assert_eq!(safe_label("4k"), "4k");
        assert_eq!(safe_label(""), "");
    }

    #[test]
    fn input_is_camel_case_with_a_default_server_id() {
        let input: Input = serde_json::from_value(json!({ "serviceType": "sonarr" })).unwrap();
        assert!(matches!(input.service_type, ServiceType::Sonarr));
        assert_eq!(input.server_id, 0);

        let input: Input =
            serde_json::from_value(json!({ "serviceType": "radarr", "serverId": 4 })).unwrap();
        assert!(matches!(input.service_type, ServiceType::Radarr));
        assert_eq!(input.server_id, 4);
    }

    #[test]
    fn bad_input_is_rejected_before_any_call_to_seerr() {
        for garbage in [
            json!({}),
            json!({ "serviceType": "plex" }),
            json!({ "serviceType": "radarr", "serverId": -1 }),
            json!({ "serviceType": "radarr", "userId": 1 }),
            json!({ "serviceType": "radarr", "server_id": 1 }),
        ] {
            let input: Result<Input, _> = serde_json::from_value(garbage.clone());
            assert!(input.is_err(), "{garbage} must be rejected");
        }
    }

    #[test]
    fn the_server_block_is_read() {
        let details: Details = serde_json::from_value(json!({ "server": server_block() })).unwrap();
        assert_eq!(details.server.name.as_deref(), Some("Sam's Radarr"));
        assert_eq!(details.server.is_4k, Some(true), "is4k reads as camelCase");
        assert_eq!(details.server.is_default, Some(false));
        assert_eq!(details.server.active_directory.as_deref(), Some("/movies"));
        assert_eq!(details.server.active_profile_id, Some(3));
        assert_eq!(
            details.server.active_tags,
            LenientList::List {
                items: vec![1, 2],
                dropped: 0
            }
        );
    }

    #[test]
    fn odd_fields_in_the_answer_do_not_sink_the_call() {
        let details: Details = serde_json::from_value(json!({
            "server": {
                "name": 42,
                "is4k": "yes",
                "activeProfileId": "three",
                "activeTags": [1, "two", null],
                "apiKey": "a secret",
                "hostname": "radarr.internal",
            },
            "profiles": [
                { "id": 1, "name": "HD" },
                { "name": "no id here" },
                42,
            ],
            "rootFolders": [
                { "id": 1, "path": "/movies", "freeSpace": null, "totalSpace": 100 },
                { "id": 2 },
                { "path": "/no-id" },
            ],
            "tags": [
                { "id": 2, "label": "sam@example.com" },
                { "label": "no id here" },
            ],
        }))
        .unwrap();

        assert_eq!(details.server.name, None, "an unreadable name is missing");
        assert_eq!(
            details.server.is_4k, None,
            "an unreadable flag is missing, not false"
        );
        assert_eq!(details.server.active_profile_id, None);
        assert_eq!(
            details.server.active_tags,
            LenientList::List {
                items: vec![1],
                dropped: 2
            },
            "unreadable ids are dropped and counted"
        );
        assert_eq!(
            details.profiles,
            LenientList::List {
                items: vec![Named {
                    id: 1,
                    name: "HD".to_owned()
                }],
                dropped: 2
            }
        );
        assert_eq!(
            details.root_folders,
            LenientList::List {
                items: vec![
                    RootFolder {
                        id: 1,
                        path: Some("/movies".to_owned()),
                        free_space: None,
                        total_space: Some(100)
                    },
                    RootFolder {
                        id: 2,
                        path: None,
                        free_space: None,
                        total_space: None
                    },
                ],
                dropped: 1
            }
        );
        assert_eq!(
            details.tags,
            LenientList::List {
                items: vec![Tag {
                    id: 2,
                    label: "sam@example.com".to_owned()
                }],
                dropped: 1
            }
        );
    }

    #[test]
    fn lists_are_read_leniently_and_their_states_stay_distinct() {
        let parse = |value: Value| -> LenientList<Named> {
            let mut details = json!({ "server": server_block() });
            details["languageProfiles"] = value;
            let details: Details = serde_json::from_value(details).unwrap();
            details.language_profiles
        };
        assert_eq!(
            parse(json!(null)),
            LenientList::Absent,
            "Sonarr 4 and later send null"
        );
        assert_eq!(parse(json!("banana")), LenientList::NotAList);

        let details = json!({ "server": server_block() });
        let details: Details = serde_json::from_value(details).unwrap();
        assert_eq!(
            details.language_profiles,
            LenientList::Absent,
            "Radarr sends nothing"
        );

        assert_eq!(
            parse(json!([{ "id": 1, "name": "English" }, { "name": "no id" }])),
            LenientList::List {
                items: vec![Named {
                    id: 1,
                    name: "English".to_owned()
                }],
                dropped: 1
            }
        );
    }

    #[test]
    fn an_answer_without_a_readable_server_object_is_not_readable() {
        for garbage in [
            json!({}),
            json!([]),
            json!({ "server": 42 }),
            json!({ "server": null }),
            json!({ "server": "Sam's Radarr" }),
        ] {
            let details: Result<Details, _> = serde_json::from_value(garbage.clone());
            assert!(details.is_err(), "{garbage} must not parse");
        }
    }
}
