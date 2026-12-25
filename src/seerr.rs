//! Seerr client. Apart from sign-in, every call is tied to one user's session.

use std::{fmt, time::Duration};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{HeaderValue, StatusCode, header};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{config::Config, plex::PlexToken};

const SESSION_COOKIE: &str = "connect.sid";
const MAX_SESSION_LENGTH: usize = 512;
const READ_ATTEMPTS: u32 = 3;

/// The value of Seerr's session cookie. Whoever holds it is signed in as that user.
#[derive(Clone)]
pub struct Session(String);

impl Session {
    /// Accepts only a signed Express session, so the value can't add other
    /// cookies or headers.
    fn parse(value: &str) -> Option<Self> {
        let valid = value.len() <= MAX_SESSION_LENGTH
            && value
                .strip_prefix("s%3A")
                .and_then(|rest| rest.split_once('.'))
                .is_some_and(|(id, signature)| !id.is_empty() && !signature.is_empty())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"%._-".contains(&b));
        valid.then(|| Self(value.to_owned()))
    }

    /// The token given to the MCP client. The cookie contains `%`, which a
    /// bearer token can't. This is encoding, not encryption.
    pub fn to_token(&self) -> String {
        URL_SAFE_NO_PAD.encode(&self.0)
    }

    pub fn from_token(token: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(token).ok()?;
        Self::parse(std::str::from_utf8(&bytes).ok()?)
    }

    fn cookie(&self) -> HeaderValue {
        let mut value = HeaderValue::try_from(format!("{SESSION_COOKIE}={}", self.0))
            .expect("session was validated");
        value.set_sensitive(true);
        value
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Session(..)")
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: u64,
    pub display_name: String,
}

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    // True for a Plex account and a local account alike, so neither caller's
    // log line or page can name the wrong method.
    #[error("this account has no access to Seerr")]
    AccessDenied,
    #[error("Seerr sign-in failed: {0}")]
    Failed(String),
}

/// The sign-in methods Seerr's public settings say are turned on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Methods {
    pub plex: bool,
    pub password: bool,
}

/// An account password. It has no `Debug`, like [`crate::plex::PlexToken`],
/// so no log line or panic can print it by accident.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    /// Never log the result.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("the Seerr session has ended")]
    Ended,
    #[error("could not check the Seerr session: {0}")]
    Unavailable(String),
}

/// An error from a call made by a tool. The messages are shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum SeerrError {
    #[error("Seerr refused this: {0}")]
    Refused(String),
    #[error("Seerr couldn't find this title or item")]
    NotFound,
    #[error("Seerr returned an error ({status}): {message}")]
    Status { status: u16, message: String },
    #[error("Seerr could not be reached. Try again later")]
    Unreachable,
    #[error("Seerr sent a response this server doesn't understand")]
    BadResponse,
}

#[derive(Clone)]
pub struct Seerr {
    http: reqwest::Client,
    api: String,
}

impl Seerr {
    pub fn new(config: &Config) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(concat!("seerrvant-mcp/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(20))
                // A redirect could carry the session to another server.
                .redirect(reqwest::redirect::Policy::none())
                // An env proxy would carry the session cookie through a third party.
                .no_proxy()
                .build()?,
            api: format!("{}/api/v1", config.seerr_url),
        })
    }

    /// Exchanges a Plex token for a Seerr session.
    pub async fn login(&self, token: PlexToken) -> Result<Session, LoginError> {
        let response = self
            .http
            .post(format!("{}/auth/plex", self.api))
            .json(&serde_json::json!({ "authToken": token.expose() }))
            .send()
            .await
            .map_err(|error| LoginError::Failed(error.without_url().to_string()))?;
        login_response(response).await
    }

    /// Exchanges an email address and password for a Seerr session. Never
    /// retried: Seerr answers a wrong password itself, and a retry would
    /// count as another guess.
    pub async fn login_with_password(
        &self,
        email: &str,
        password: &Password,
    ) -> Result<Session, LoginError> {
        let response = self
            .http
            .post(format!("{}/auth/local", self.api))
            .json(&serde_json::json!({ "email": email, "password": password.expose() }))
            .send()
            .await
            .map_err(|error| LoginError::Failed(error.without_url().to_string()))?;
        login_response(response).await
    }

    /// Which sign-in methods Seerr offers, read from its public settings.
    /// One attempt, no retry, and a short timeout: a slow or unreachable
    /// Seerr must not hold up the consent page. When the settings can't be
    /// read, both methods are offered; Seerr still has the last word.
    pub async fn sign_in_methods(&self) -> Methods {
        let offer_both = Methods {
            plex: true,
            password: true,
        };
        let response = match self
            .http
            .get(format!("{}/settings/public", self.api))
            .timeout(Duration::from_secs(3))
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => response,
            Ok(response) => {
                tracing::warn!(
                    status = response.status().as_u16(),
                    "could not read Seerr's public settings, offering every sign-in method"
                );
                return offer_both;
            }
            Err(error) => {
                // The URL can name the owner's server, so it stays out.
                tracing::warn!(
                    error = %error.without_url(),
                    "could not read Seerr's public settings, offering every sign-in method"
                );
                return offer_both;
            }
        };
        let settings: Value = match response.json().await {
            Ok(settings) => settings,
            Err(error) => {
                tracing::warn!(
                    error = %error.without_url(),
                    "could not read Seerr's public settings, offering every sign-in method"
                );
                return offer_both;
            }
        };
        Methods {
            plex: plex_offered(&settings),
            password: password_offered(&settings),
        }
    }

    pub fn as_user(&self, session: Session) -> UserClient {
        UserClient {
            seerr: self.clone(),
            session,
        }
    }
}

/// The answer handling both sign-in routes share: a 200 must carry a session
/// cookie, Seerr's own 403 is an access denial, and anything else — including
/// a 403 from a proxy in front of Seerr — is a failure.
async fn login_response(response: reqwest::Response) -> Result<Session, LoginError> {
    let status = response.status();
    if status == StatusCode::OK {
        return session_from(response.headers())
            .ok_or_else(|| LoginError::Failed("no session cookie in the response".into()));
    }
    match (status, seerr_message(response).await) {
        (StatusCode::FORBIDDEN, Some(_)) => Err(LoginError::AccessDenied),
        _ => Err(LoginError::Failed(format!("status {status}"))),
    }
}

/// Seerr allows Plex sign-in when no media server is configured, or when the
/// media server is Plex and its login setting isn't off. A field that is
/// missing or has the wrong type can't say "off", so it counts as on.
fn plex_offered(settings: &Value) -> bool {
    match settings.get("mediaServerType").and_then(Value::as_u64) {
        Some(4) => true,
        Some(1) => settings.get("mediaServerLogin").and_then(Value::as_bool) != Some(false),
        // Jellyfin and Emby are readable answers: Seerr has no Plex to offer.
        Some(2) | Some(3) => false,
        _ => true,
    }
}

fn password_offered(settings: &Value) -> bool {
    settings
        .get("localLogin")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// Calls Seerr as one signed-in user.
#[derive(Clone)]
pub struct UserClient {
    seerr: Seerr,
    session: Session,
}

impl UserClient {
    /// Who is signed in, or [`SessionError::Ended`].
    pub async fn me(&self) -> Result<User, SessionError> {
        let response = self
            .request(reqwest::Method::GET, "/auth/me")
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|error| SessionError::Unavailable(error.without_url().to_string()))?;

        let status = response.status();
        match status {
            StatusCode::OK => response
                .json()
                .await
                .map_err(|_| SessionError::Unavailable("unexpected response".into())),
            // A proxy in front of Seerr can also answer 403. That must not
            // sign people out, so only trust Seerr's own error.
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                match seerr_message(response).await {
                    Some(_) => Err(SessionError::Ended),
                    None => Err(SessionError::Unavailable(format!(
                        "{status} from something in front of Seerr"
                    ))),
                }
            }
            _ => Err(SessionError::Unavailable(format!("status {status}"))),
        }
    }

    /// Reads are safe to repeat, so brief failures are retried.
    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, SeerrError> {
        let path = with_query(path, query);
        let mut attempt = 1;
        loop {
            let result = self.request(reqwest::Method::GET, &path).send().await;
            let failed = match &result {
                Ok(response) => response.status().is_server_error(),
                Err(_) => true,
            };
            if failed && attempt < READ_ATTEMPTS {
                tokio::time::sleep(Duration::from_millis(200) * attempt).await;
                attempt += 1;
                continue;
            }
            let response = check(result.map_err(|_| SeerrError::Unreachable)?).await?;
            return response.json().await.map_err(|_| SeerrError::BadResponse);
        }
    }

    /// Never retried, because the first attempt may have worked.
    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<(StatusCode, T), SeerrError> {
        let response = self
            .request(reqwest::Method::POST, path)
            .json(body)
            .send()
            .await
            .map_err(|_| SeerrError::Unreachable)?;
        let response = check(response).await?;
        let status = response.status();
        let body = response.json().await.map_err(|_| SeerrError::BadResponse)?;
        Ok((status, body))
    }

    /// Never retried, because the first attempt may have worked. The answer
    /// is not read, because Seerr answers 204 with an empty body; the caller
    /// decides which statuses count as success.
    pub async fn delete(&self, path: &str) -> Result<StatusCode, SeerrError> {
        let response = self
            .request(reqwest::Method::DELETE, path)
            .send()
            .await
            .map_err(|_| SeerrError::Unreachable)?;
        if !response.status().is_success() {
            return Err(failure(response).await);
        }
        Ok(response.status())
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.seerr
            .http
            .request(method, format!("{}{path}", self.seerr.api))
            .header(header::COOKIE, self.session.cookie())
            .header(header::ACCEPT, "application/json")
    }
}

/// Seerr rejects reserved characters in queries, so encode everything.
fn with_query(path: &str, query: &[(&str, &str)]) -> String {
    let encode = |value| utf8_percent_encode(value, NON_ALPHANUMERIC).to_string();
    let query: Vec<_> = query
        .iter()
        .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
        .collect();
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", query.join("&"))
    }
}

fn session_from(headers: &http::HeaderMap) -> Option<Session> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|cookie| cookie.to_str().ok()?.split(';').next()?.split_once('='))
        .find(|(name, _)| name.trim() == SESSION_COOKIE)
        .and_then(|(_, value)| Session::parse(value.trim()))
}

async fn check(response: reqwest::Response) -> Result<reqwest::Response, SeerrError> {
    if response.status().is_success() {
        return Ok(response);
    }
    Err(failure(response).await)
}

/// The error one of Seerr's own failure responses describes.
async fn failure(response: reqwest::Response) -> SeerrError {
    let status = response.status();
    let message = seerr_message(response).await;
    match (status, message) {
        // A proxy in front of Seerr can also answer 404. That doesn't mean the
        // item is gone, so only trust Seerr's own error.
        (StatusCode::NOT_FOUND, Some(_)) => SeerrError::NotFound,
        (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, Some(message)) => {
            SeerrError::Refused(message)
        }
        (_, message) => SeerrError::Status {
            status: status.as_u16(),
            message: message.unwrap_or_else(|| "no details given".into()),
        },
    }
}

/// The message from one of Seerr's own errors, or `None` if the response came
/// from something else, such as Cloudflare.
async fn seerr_message(response: reqwest::Response) -> Option<String> {
    let body: Value = response.json().await.ok()?;
    if body.get("cloudflare_error").is_some() {
        return None;
    }
    ["message", "error"]
        .iter()
        .find_map(|key| body.get(key)?.as_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_round_trips() {
        let session = Session::parse("s%3Aabc_-123.sig%2Bn%2Fature").unwrap();
        let token = session.to_token();
        assert!(!token.contains(['%', '+', '/', '=']));
        assert_eq!(Session::from_token(&token).unwrap().0, session.0);
    }

    #[test]
    fn rejects_values_that_are_not_a_session() {
        for value in [
            "",
            "abc",
            "s%3A",
            "s%3A.",
            "s%3Aabc",
            "s%3Aabc.",
            "s%3Aabc.sig; other=1",
            "s%3Aabc.sig\r\nX-API-Key: 1",
            "s%3Aabc.sig,x",
            "s%3Aabc.sig x",
            "s%3Aabc.s\u{ef}g",
            &format!("s%3Aabc.{}", "a".repeat(600)),
        ] {
            let token = URL_SAFE_NO_PAD.encode(value);
            assert!(Session::from_token(&token).is_none(), "{value:?}");
        }
        assert!(Session::from_token("not base64!").is_none());
    }

    #[test]
    fn encodes_queries() {
        assert_eq!(
            with_query("/search", &[("query", "What's up, Doc? & more")]),
            "/search?query=What%27s%20up%2C%20Doc%3F%20%26%20more"
        );
    }
}
