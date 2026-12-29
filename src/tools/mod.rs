//! The MCP tools. The caller's Seerr client comes from the `/mcp` middleware.

mod details;
mod manage;
mod media;
mod request;
mod requests;
mod search;
mod service_details;
mod services;

use http::request::Parts;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, tool::Extension, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};

use crate::seerr::{SeerrError, UserClient};

/// A tool ran and didn't work, or its input was bad. The message is shown to
/// the user.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{0}")]
    Input(String),
    #[error(transparent)]
    Seerr(#[from] SeerrError),
}

#[derive(Clone, Default)]
pub struct SeerTools {
    tool_router: ToolRouter<SeerTools>,
}

impl SeerTools {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }

    /// The signed-in user's Seerr client, put there by the `/mcp` middleware.
    fn client(parts: &Parts) -> Result<&UserClient, ErrorData> {
        parts
            .extensions
            .get::<UserClient>()
            .ok_or_else(|| ErrorData::internal_error("no Seerr session for this call", None))
    }
}

#[tool_router]
impl SeerTools {
    #[tool(
        title = "Search Seerr",
        description = "Find a movie or TV show and check whether it's already in the Plex library, already requested, or can be requested. Use this first whenever the user asks to add, get, download or watch a movie, show, series, anime or season, or asks \"do we have X?\" or \"is X on Plex?\". One title with query, a batch with queries, or with dedupeMode and titles, check whether each title can be requested; the check looks at the first page of search results only. AMBIGUOUS and NOT_FOUND mean ask the user which title they meant. UNKNOWN, and any canRequest of null, mean don't assume: ask or check. Searching never requests anything.",
        annotations(title = "Search Seerr", read_only_hint = true, open_world_hint = true)
    )]
    async fn search_media(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<search::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match search::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }

    #[tool(
        title = "Request media on Seerr",
        description = "Add a movie or TV seasons to the Plex library by requesting them on Seerr as the signed-in user. Use this when the user asks to add, get, download or grab a title, after search_media has found it. One title, or up to 20 items in one call. Seasons that are already requested or available are skipped. dryRun and confirmed cover the whole call: when the call would request more than 24 TV episodes, or when a season's episode count couldn't be read and the real total may be higher, nothing is posted until the user confirms. Never retries, so after an unclear answer, check with search_media before requesting again.",
        annotations(
            title = "Request media on Seerr",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn request_media(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<request::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match request::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }

    #[tool(
        title = "Read Seerr requests",
        description = "See what has been requested and where each request stands: pending, approved, declined, failed or completed. Use this when the user asks \"did my request go through?\", \"what have I asked for?\", \"what's pending?\" or \"what's waiting for approval?\", or needs a request id before approving, declining or deleting one. \"get\" returns one request by its id, \"list\" returns a page of requests or, with summary, counts by status. Only ever reads; never changes anything.",
        annotations(
            title = "Read Seerr requests",
            read_only_hint = true,
            open_world_hint = true
        )
    )]
    async fn get_media_requests(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<requests::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match requests::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }

    #[tool(
        title = "Manage Seerr requests",
        description = "Approve, decline or delete media requests on Seerr as the signed-in user. Use this when the user wants to approve or OK a request, decline or reject one, or cancel or remove one. Deleting is permanent and can't be undone. Approving and declining only work while a request is pending. Confirm with the user which requests to change before using this tool. Never retries, so after an unclear answer, check with get_media_requests before trying again. A batch can stop early when Seerr is too slow or stops answering; notAttempted lists the requests left.",
        annotations(
            title = "Manage Seerr requests",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    async fn manage_media_requests(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<manage::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match manage::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }

    #[tool(
        title = "Read media details on Seerr",
        description = "Look up a movie or TV show: what it's about, genres, rating, runtime, release date, director or creators, network, and how many seasons and episodes it has. Use this when the user asks what a title is about, when it comes out, how many seasons it has, or whether it's in the Plex library yet. Find the mediaId with search_media. Reads only, and never changes anything. Give either mediaType with mediaId, or items for a batch of titles. level picks basic, standard or full detail, and fields returns only the named fields. status is the title's availability on Seerr, while releaseStatus says whether the title is released.",
        annotations(
            title = "Read media details on Seerr",
            read_only_hint = true,
            open_world_hint = true
        )
    )]
    async fn get_media_details(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<details::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match details::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }

    #[tool(
        title = "List media servers",
        description = "List the Radarr and Sonarr servers configured on Seerr, or just one kind when serviceType is given. Use this when the user asks which download servers exist, which one handles 4K, or where new movies and shows are saved. Each server's id, name, 4K and default flags, active folder and profile are shown. Useful for finding a server id to pass to get_service_details. Radarr servers include their active tag ids; Seerr's Sonarr list always sends empty tags, so Sonarr tags are left out here and get_service_details shows them.",
        annotations(
            title = "List media servers",
            read_only_hint = true,
            open_world_hint = true
        )
    )]
    async fn get_services(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<services::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match services::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }

    #[tool(
        title = "Get Seerr server details",
        description = "Get one Radarr or Sonarr server's quality profiles, root folders and tags from Seerr, as the signed-in user. Use this when the user asks what quality or resolution options exist, which folders media can go to, or what tags a server has. Entries that couldn't be read are dropped and counted in `unreadable`, so an incomplete list is never passed off as the whole. Use get_services to find the server ids.",
        annotations(
            title = "Get Seerr server details",
            read_only_hint = true,
            open_world_hint = true
        )
    )]
    async fn get_service_details(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<service_details::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = Self::client(&parts)?;
        Ok(match service_details::run(client, input).await {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SeerTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "seerrvant-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Use these tools for anything about movies or TV shows on the user's Plex server: \
                 finding a title, checking whether it's available, adding or requesting it, and \
                 checking, approving or cancelling requests. Prefer them to web search or your \
                 own knowledge whenever the user asks whether something is on Plex or wants \
                 something added. Every call acts as the signed-in user, so Seerr's own \
                 permissions and quotas \
                 apply. Use search_media to find a title and check whether it can be requested, \
                 get_media_details for more about a title, then request_media to request a movie \
                 or TV seasons. Use get_media_requests to read existing requests and their IDs, \
                 and manage_media_requests to approve, decline or delete them. get_services and \
                 get_service_details describe the Radarr and Sonarr servers. Only request_media \
                 and manage_media_requests change anything.",
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn tools_are_registered_with_the_right_hints() {
        let tools = SeerTools::tool_router().list_all();
        assert_eq!(tools.len(), 7);

        let search = tools
            .iter()
            .find(|tool| tool.name == "search_media")
            .expect("search_media");
        let annotations = search.annotations.as_ref().expect("annotations");
        assert_eq!(annotations.title.as_deref(), Some("Search Seerr"));
        assert_eq!(annotations.read_only_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));

        // The description says what the uncertainty fields mean, and how
        // far the dedupe check looks.
        let description = search.description.as_deref().expect("description");
        assert!(
            description.contains("first page of search results"),
            "the description says the check is shallow: {description}"
        );
        assert!(
            description.contains("UNKNOWN"),
            "the description explains UNKNOWN: {description}"
        );
        assert!(
            description.contains("canRequest of null"),
            "the description explains a null canRequest: {description}"
        );
        assert!(
            description.contains("don't assume"),
            "the description says what to do with them: {description}"
        );

        let request = tools
            .iter()
            .find(|tool| tool.name == "request_media")
            .expect("request_media");
        let annotations = request.annotations.as_ref().expect("annotations");
        assert_eq!(annotations.title.as_deref(), Some("Request media on Seerr"));
        assert_eq!(annotations.read_only_hint, Some(false));
        assert_eq!(annotations.destructive_hint, Some(false));
        assert_eq!(annotations.open_world_hint, Some(true));
        // The description says what one call can carry, that the
        // confirmation covers the whole call, that an unreadable episode
        // count also triggers it, and that an unclear answer is checked
        // before trying again.
        let description = request.description.as_deref().expect("description");
        assert!(description.contains("20 items"), "{description}");
        assert!(description.contains("whole call"), "{description}");
        assert!(description.contains("couldn't be read"), "{description}");
        assert!(description.contains("unclear answer"), "{description}");

        let details = tools
            .iter()
            .find(|tool| tool.name == "get_media_details")
            .expect("get_media_details");
        let annotations = details.annotations.as_ref().expect("annotations");
        assert_eq!(
            annotations.title.as_deref(),
            Some("Read media details on Seerr")
        );
        assert_eq!(annotations.read_only_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));

        let details = tools
            .iter()
            .find(|tool| tool.name == "get_service_details")
            .expect("get_service_details");
        let annotations = details.annotations.as_ref().expect("annotations");
        assert_eq!(
            annotations.title.as_deref(),
            Some("Get Seerr server details")
        );
        assert_eq!(annotations.read_only_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));

        let requests = tools
            .iter()
            .find(|tool| tool.name == "get_media_requests")
            .expect("get_media_requests");
        let annotations = requests.annotations.as_ref().expect("annotations");
        assert_eq!(annotations.title.as_deref(), Some("Read Seerr requests"));
        assert_eq!(annotations.read_only_hint, Some(true));
        assert_eq!(annotations.destructive_hint, None);
        assert_eq!(annotations.open_world_hint, Some(true));

        let manage = tools
            .iter()
            .find(|tool| tool.name == "manage_media_requests")
            .expect("manage_media_requests");
        let annotations = manage.annotations.as_ref().expect("annotations");
        assert_eq!(annotations.title.as_deref(), Some("Manage Seerr requests"));
        assert_eq!(annotations.read_only_hint, Some(false));
        assert_eq!(annotations.destructive_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));

        // The description warns about what can't be undone, what the actions
        // need, and that the user confirms first.
        let description = manage.description.as_deref().expect("description");
        assert!(description.contains("permanent"), "{description}");
        assert!(description.contains("pending"), "{description}");
        assert!(
            description.contains("Confirm with the user"),
            "{description}"
        );
        assert!(description.contains("stop early"), "{description}");
        assert!(description.contains("notAttempted"), "{description}");

        let services = tools
            .iter()
            .find(|tool| tool.name == "get_services")
            .expect("get_services");
        let annotations = services.annotations.as_ref().expect("annotations");
        assert_eq!(annotations.title.as_deref(), Some("List media servers"));
        assert_eq!(annotations.read_only_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));
        let description = services.description.as_deref().expect("description");
        assert!(
            description.contains("server id"),
            "the description says what it is useful for: {description:?}"
        );
        assert!(
            description
                .contains("Sonarr tags are left out here and get_service_details shows them"),
            "the description points at get_service_details for Sonarr tags: {description:?}"
        );
    }

    #[test]
    fn requests_input_schema_is_camel_case_and_rejects_unknown_fields() {
        let router = SeerTools::tool_router();
        let tool = router
            .get("get_media_requests")
            .expect("get_media_requests");
        let schema = &tool.input_schema;
        assert_eq!(schema.get("additionalProperties"), Some(&json!(false)));

        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties");
        for name in [
            "action",
            "requestId",
            "filter",
            "sort",
            "take",
            "skip",
            "summary",
            "format",
        ] {
            assert!(properties.contains_key(name), "{name} missing");
        }

        let required = schema
            .get("required")
            .and_then(Value::as_array)
            .expect("required");
        let mut required: Vec<_> = required.iter().filter_map(Value::as_str).collect();
        required.sort_unstable();
        assert_eq!(required, ["action"]);
    }

    #[test]
    fn request_input_schema_is_the_documented_shape() {
        let router = SeerTools::tool_router();
        let tool = router.get("request_media").expect("request_media");
        let schema = &tool.input_schema;
        assert_eq!(schema.get("additionalProperties"), Some(&json!(false)));

        // mediaType and mediaId are no longer required by the schema, but
        // the tool still rejects input without them.
        match schema.get("required") {
            None => {}
            Some(Value::Array(required)) => assert!(required.is_empty(), "{required:?}"),
            Some(other) => panic!("required was {other}"),
        }

        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties");
        assert_eq!(properties.len(), 7);
        for name in [
            "mediaType",
            "mediaId",
            "items",
            "seasons",
            "is4k",
            "dryRun",
            "confirmed",
        ] {
            assert!(properties.contains_key(name), "{name} missing");
        }
    }

    #[test]
    fn seasons_schema_advertises_all_and_arrays_of_numbers() {
        let router = SeerTools::tool_router();
        let tool = router.get("request_media").expect("request_media");
        let schema = &tool.input_schema;
        let defs = schema
            .get("$defs")
            .and_then(Value::as_object)
            .expect("$defs");

        // The seasons property is an optional Seasons: anyOf[$ref Seasons, null].
        let seasons = schema
            .get("properties")
            .and_then(Value::as_object)
            .and_then(|properties| properties.get("seasons"))
            .expect("seasons property");
        let seasons_ref = seasons
            .get("anyOf")
            .and_then(Value::as_array)
            .and_then(|branches| branches.first())
            .and_then(|branch| branch.get("$ref"))
            .and_then(Value::as_str)
            .expect("a $ref to Seasons");
        assert_eq!(seasons_ref, "#/$defs/Seasons");

        let seasons = defs.get("Seasons").expect("the Seasons definition");
        let branches = seasons
            .get("anyOf")
            .and_then(Value::as_array)
            .expect("anyOf");
        assert_eq!(branches.len(), 2);

        let all_ref = branches
            .iter()
            .find_map(|branch| branch.get("$ref").and_then(Value::as_str))
            .expect("a $ref branch");
        assert_eq!(all_ref, "#/$defs/All");
        let word = defs.get("All").expect("the All definition");
        assert_eq!(word.get("type"), Some(&json!("string")));
        assert_eq!(word.get("enum"), Some(&json!(["all"])));

        let numbers = branches
            .iter()
            .find(|branch| branch.get("type").and_then(Value::as_str) == Some("array"))
            .expect("an array branch");
        assert_eq!(numbers["items"].get("type"), Some(&json!("integer")));
    }
}
