use std::time::Duration;

use url::Url;

use crate::oauth::redirect;

#[derive(Clone, Debug)]
pub struct Config {
    /// No trailing slash.
    pub seerr_url: String,
    /// Origin only, no trailing slash.
    pub public_url: String,
    pub port: u16,
    /// Where sign-in codes may be sent, besides the built-in addresses.
    pub allowed_redirect_uris: Vec<String>,

    // Fixed in production; tests override these.
    pub plex_url: String,
    pub sign_in_ttl: Duration,
    pub code_ttl: Duration,
    /// How long to wait for Plex to confirm a sign-in after the user returns.
    pub plex_wait: Duration,
    /// Password sign-in: how many tries one address may use in the window.
    pub password_try_limit: usize,
    /// The same, across every address.
    pub password_total_limit: usize,
    /// The sliding window the password tries are counted in.
    pub password_try_window: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is required")]
    Missing(&'static str),
    #[error("{0} {1}")]
    Invalid(&'static str, &'static str),
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let var = |name| {
            std::env::var(name)
                .ok()
                .filter(|value| !value.is_empty())
                .ok_or(ConfigError::Missing(name))
        };
        let mut config = Self::new(&var("SEERR_URL")?, &var("PUBLIC_URL")?, port_from_env()?)?;
        if let Ok(uris) = var("ALLOWED_REDIRECT_URIS") {
            config.allowed_redirect_uris = parse_redirect_uris(&uris)?;
        }
        Ok(config)
    }

    pub fn new(seerr_url: &str, public_url: &str, port: u16) -> Result<Self, ConfigError> {
        Ok(Self {
            seerr_url: parse_seerr_url(seerr_url)?,
            public_url: parse_public_url(public_url)?,
            port,
            allowed_redirect_uris: Vec::new(),
            plex_url: "https://plex.tv".into(),
            sign_in_ttl: Duration::from_secs(10 * 60),
            code_ttl: Duration::from_secs(60),
            plex_wait: Duration::from_secs(5),
            password_try_limit: 5,
            password_total_limit: 50,
            password_try_window: Duration::from_secs(15 * 60),
        })
    }

    /// The MCP endpoint, which is also the OAuth resource identifier.
    pub fn resource(&self) -> String {
        format!("{}/mcp", self.public_url)
    }

    pub fn public_host(&self) -> String {
        self.public_url
            .split_once("://")
            .map_or("", |(_, host)| host)
            .to_owned()
    }
}

pub fn port_from_env() -> Result<u16, ConfigError> {
    match std::env::var("PORT") {
        Ok(port) if !port.is_empty() => port
            .parse()
            .map_err(|_| ConfigError::Invalid("PORT", "must be a port number")),
        _ => Ok(8080),
    }
}

/// Exact addresses, separated by commas or spaces.
fn parse_redirect_uris(value: &str) -> Result<Vec<String>, ConfigError> {
    value
        .split([',', ' ', '\n'])
        .filter(|uri| !uri.is_empty())
        .map(|uri| {
            redirect::is_listable(uri)
                .then(|| uri.to_owned())
                .ok_or(ConfigError::Invalid(
                    "ALLOWED_REDIRECT_URIS",
                    "must be full addresses separated by commas, such as \
                     https://chat.example.com/oauth/callback, with no wildcards",
                ))
        })
        .collect()
}

fn parse(name: &'static str, value: &str) -> Result<Url, ConfigError> {
    let invalid = |problem| Err(ConfigError::Invalid(name, problem));
    let Ok(url) = Url::parse(value) else {
        return invalid("must be a full URL");
    };
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return invalid("must start with http:// or https://");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return invalid("must not contain a username or password");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return invalid("must not contain a query or fragment");
    }
    Ok(url)
}

fn parse_seerr_url(value: &str) -> Result<String, ConfigError> {
    let url = parse("SEERR_URL", value)?;
    // An easy mistake is pasting the address of the login page.
    if url.path() != "/" {
        return Err(ConfigError::Invalid(
            "SEERR_URL",
            "must be Seerr's address with no path, such as http://seerr:5055",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

fn parse_public_url(value: &str) -> Result<String, ConfigError> {
    let url = parse("PUBLIC_URL", value)?;
    if url.path() != "/" {
        return Err(ConfigError::Invalid(
            "PUBLIC_URL",
            "must not contain a path",
        ));
    }
    if url.scheme() != "https" && url.host_str() != Some("localhost") {
        return Err(ConfigError::Invalid("PUBLIC_URL", "must use https"));
    }
    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        let config = Config::new("http://seerr:5055/", "https://mcp.example.com/", 1).unwrap();
        assert_eq!(config.seerr_url, "http://seerr:5055");
        assert_eq!(config.public_url, "https://mcp.example.com");
        assert_eq!(config.resource(), "https://mcp.example.com/mcp");
        assert_eq!(config.public_host(), "mcp.example.com");
    }

    #[test]
    fn reads_redirect_addresses() {
        let uris = parse_redirect_uris("https://a.example/cb, app://host/cb,").unwrap();
        assert_eq!(uris, ["https://a.example/cb", "app://host/cb"]);
        assert!(parse_redirect_uris("https://a.example/cb,https://*.example/cb").is_err());
    }

    #[test]
    fn rejects_unsafe_or_mistaken_urls() {
        let seerr = "http://seerr:5055";
        for public in [
            "http://mcp.example.com",
            "https://mcp.example.com/path",
            "https://user:pass@mcp.example.com",
            "ftp://mcp.example.com",
            "mcp.example.com",
        ] {
            assert!(Config::new(seerr, public, 1).is_err(), "{public}");
        }
        assert!(Config::new("https://seerr.example.com/login", "https://a.example", 1).is_err());
        assert!(Config::new(seerr, "http://localhost:8080", 1).is_ok());
    }
}
