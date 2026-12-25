//! Plex PIN sign-in.

use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;
use url::form_urlencoded;
use uuid::Uuid;

use crate::config::Config;

const PRODUCT: &str = "Seerrvant";
const POLL_INTERVAL: Duration = Duration::from_millis(500);

pub struct Plex {
    http: reqwest::Client,
    base: String,
    client_id: String,
    wait: Duration,
}

/// A Plex sign-in in progress.
#[derive(Clone)]
pub struct Pin {
    id: u64,
    code: String,
}

/// Can sign in to the user's whole Plex account, so it has no `Debug`.
pub struct PlexToken(String);

impl PlexToken {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Plex {
    pub fn new(config: &Config) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                // An env proxy would carry the Plex token through a third party.
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base: config.plex_url.clone(),
            // Must stay the same across restarts, or Plex lists a new device each time.
            client_id: Uuid::new_v5(&Uuid::NAMESPACE_URL, config.public_url.as_bytes()).to_string(),
            wait: config.plex_wait,
        })
    }

    pub async fn create_pin(&self) -> Result<Pin, reqwest::Error> {
        #[derive(Deserialize)]
        struct Response {
            id: u64,
            code: String,
        }
        let url = format!("{}/api/v2/pins?strong=true", self.base);
        let Response { id, code } = self.send(self.http.post(url)).await?.json().await?;
        Ok(Pin { id, code })
    }

    /// Where the user approves the sign-in. Plex then sends them to `return_to`.
    pub fn sign_in_url(&self, pin: &Pin, return_to: &str) -> String {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("clientID", &self.client_id)
            .append_pair("code", &pin.code)
            .append_pair("context[device][product]", PRODUCT)
            .append_pair("forwardUrl", return_to)
            .finish()
            // Plex reads this in the browser, where `+` isn't a space.
            .replace('+', "%20");
        format!("https://app.plex.tv/auth/#!?{query}")
    }

    /// Waits briefly for the approval, which can lag the user's return.
    /// Returns `None` if the user hasn't approved it.
    pub async fn wait_for_token(&self, pin: &Pin) -> Result<Option<PlexToken>, reqwest::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Response {
            auth_token: Option<String>,
        }
        let url = format!("{}/api/v2/pins/{}", self.base, pin.id);
        let deadline = Instant::now() + self.wait;
        loop {
            let response: Response = self.send(self.http.get(&url)).await?.json().await?;
            if let Some(token) = response.auth_token.filter(|token| !token.is_empty()) {
                return Ok(Some(PlexToken(token)));
            }
            if Instant::now() + POLL_INTERVAL > deadline {
                return Ok(None);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, reqwest::Error> {
        request
            .header("Accept", "application/json")
            .header("X-Plex-Product", PRODUCT)
            .header("X-Plex-Client-Identifier", &self.client_id)
            .send()
            .await?
            .error_for_status()
    }
}
