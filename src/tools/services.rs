//! The `get_services` tool: the Radarr and Sonarr servers configured on
//! Seerr. Reading the lists never changes anything.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    seerr::{SeerrError, UserClient},
    tools::{ToolError, media::tolerant_list},
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// Which kind of server to list: "radarr" or "sonarr". Omitted means both.
    pub service_type: Option<ServiceType>,
}

/// The kind of media server. Seerr uses these exact words.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceType {
    Radarr,
    Sonarr,
}

impl ServiceType {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Radarr => "radarr",
            Self::Sonarr => "sonarr",
        }
    }

    /// The Seerr endpoint that lists this kind's servers.
    fn path(&self) -> &'static str {
        match self {
            Self::Radarr => "/service/radarr",
            Self::Sonarr => "/service/sonarr",
        }
    }
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    match input.service_type {
        // One kind was asked for, so its failure is the call's failure.
        Some(service_type) => {
            let Listed {
                servers,
                unreadable,
            } = list(client, service_type).await?;
            let mut output = json!({ "servers": servers });
            if unreadable > 0 {
                output["unreadable"] = json!(unreadable);
            }
            Ok(output)
        }
        None => {
            // Both kinds at once: one failing must not sink the other.
            let (radarr, sonarr) = tokio::join!(
                list(client, ServiceType::Radarr),
                list(client, ServiceType::Sonarr)
            );
            let mut servers = Vec::new();
            let mut unreadable = 0;
            let mut failures = Vec::new();
            for (service_type, result) in
                [(ServiceType::Radarr, radarr), (ServiceType::Sonarr, sonarr)]
            {
                match result {
                    Ok(listed) => {
                        servers.extend(listed.servers);
                        unreadable += listed.unreadable;
                    }
                    Err(error) => failures.push(Failure {
                        service_type,
                        error,
                    }),
                }
            }
            if failures.len() == 2 {
                let detail = failures
                    .iter()
                    .map(|failure| format!("{}: {}", failure.service_type.name(), failure.error))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(ToolError::Input(format!(
                    "no servers could be listed: {detail}"
                )));
            }
            let mut output = json!({ "servers": servers });
            if unreadable > 0 {
                output["unreadable"] = json!(unreadable);
            }
            if !failures.is_empty() {
                output["errors"] = json!(
                    failures
                        .iter()
                        .map(|failure| json!({
                            "serviceType": failure.service_type,
                            "error": failure.error.to_string(),
                        }))
                        .collect::<Vec<_>>()
                );
            }
            Ok(output)
        }
    }
}

/// One kind's servers, and how many entries couldn't be read.
struct Listed {
    servers: Vec<Value>,
    unreadable: usize,
}

/// One kind's call that failed, kept with its kind so the output can say
/// which service let the user down.
struct Failure {
    service_type: ServiceType,
    error: SeerrError,
}

/// The servers of one kind. An answer that isn't a list is an error, because
/// an empty list would tell the user that nothing is configured. An entry
/// without an id is dropped and counted, so one odd server can't sink the
/// list or go missing unnoticed.
async fn list(client: &UserClient, service_type: ServiceType) -> Result<Listed, SeerrError> {
    let entries: Vec<Value> = client.get(service_type.path(), &[]).await?;
    let total = entries.len();
    let servers: Vec<_> = entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<Server>(entry).ok())
        .map(|server| output(service_type, server))
        .collect();
    Ok(Listed {
        unreadable: total - servers.len(),
        servers,
    })
}

/// One server as Seerr's list endpoint shapes it. Only the id is required:
/// a server with an odd setting is still listed, without that setting.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Server {
    /// The server id. 0 is valid and common, so it is read as it stands.
    id: u64,
    #[serde(default, deserialize_with = "lenient")]
    name: Option<String>,
    #[serde(rename = "is4k", default, deserialize_with = "lenient")]
    is_4k: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    is_default: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    active_directory: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    active_profile_id: Option<u64>,
    /// Seerr's Sonarr list always sends an empty `activeTags`, even when
    /// tags are set, so tags mean something for Radarr only.
    #[serde(default, deserialize_with = "tolerant_list")]
    active_tags: Vec<u64>,
    #[serde(default, deserialize_with = "lenient")]
    active_anime_directory: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    active_anime_profile_id: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    active_language_profile_id: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    active_anime_language_profile_id: Option<u64>,
}

/// A setting, or nothing when Seerr sent something else in its place.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

/// The output for one server, built field by field so nothing Seerr sent
/// beyond what we chose, such as an apiKey or a hostname, can leak out.
fn output(service_type: ServiceType, server: Server) -> Value {
    match service_type {
        ServiceType::Radarr => json!({
            "serviceType": service_type,
            "serverId": server.id,
            "name": server.name,
            "is4k": server.is_4k,
            "isDefault": server.is_default,
            "activeDirectory": server.active_directory,
            "activeProfileId": server.active_profile_id,
            "activeTags": server.active_tags,
        }),
        ServiceType::Sonarr => {
            let mut out = json!({
                "serviceType": service_type,
                "serverId": server.id,
                "name": server.name,
                "is4k": server.is_4k,
                "isDefault": server.is_default,
                "activeDirectory": server.active_directory,
                "activeProfileId": server.active_profile_id,
            });
            // Each anime and language setting is left out when Seerr
            // didn't send it.
            if let Some(directory) = server.active_anime_directory.as_deref() {
                out["activeAnimeDirectory"] = json!(directory);
            }
            if let Some(profile) = server.active_anime_profile_id {
                out["activeAnimeProfileId"] = json!(profile);
            }
            if let Some(profile) = server.active_language_profile_id {
                out["activeLanguageProfileId"] = json!(profile);
            }
            if let Some(profile) = server.active_anime_language_profile_id {
                out["activeAnimeLanguageProfileId"] = json!(profile);
            }
            out
        }
    }
}
