//! Where a client may receive its code. A mistake here leaks sessions, so
//! addresses are compared as text instead of being parsed and normalized.

use url::Url;

/// Web apps that work without setup. Only add an address that the app's own
/// maker publishes. ADR 13 lists where each one comes from.
const KNOWN: [(&str, &str); 5] = [
    ("https://claude.ai/api/mcp/auth_callback", "Claude"),
    (
        "https://chatgpt.com/connector_platform_oauth_redirect",
        "ChatGPT",
    ),
    ("https://www.cursor.com/agents/mcp/oauth/callback", "Cursor"),
    ("https://vscode.dev/redirect", "VS Code"),
    ("https://insiders.vscode.dev/redirect", "VS Code Insiders"),
];

/// The Gemini app adds an ID of its own for each connected app. Other services
/// that link with Google share this host, so the prefix has to stay this long.
/// See ADR 14.
const GEMINI: [&str; 2] = [
    "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-",
    "https://oauth-redirect.googleusercontent.com/a/user_bound_custom-mcp-",
];

/// Who a code would go to, as far as the address can tell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Client {
    Known(&'static str),
    /// An app on the user's own computer. It could be any app.
    Loopback,
    /// Listed by the server owner in `ALLOWED_REDIRECT_URIS`.
    Listed,
}

/// The client an address belongs to, or `None` if it isn't allowed.
pub fn client(uri: &str, listed: &[String]) -> Option<Client> {
    if let Some((_, name)) = KNOWN.iter().find(|(known, _)| *known == uri) {
        Some(Client::Known(name))
    } else if is_gemini(uri) {
        Some(Client::Known("Gemini"))
    } else if is_loopback(uri) {
        Some(Client::Loopback)
    } else if listed.iter().any(|listed| listed == uri) {
        Some(Client::Listed)
    } else {
        None
    }
}

fn is_gemini(uri: &str) -> bool {
    GEMINI
        .iter()
        .filter_map(|prefix| uri.strip_prefix(prefix))
        .any(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
}

/// `http://localhost` or `http://127.0.0.1`, with any port and a plain path.
/// Desktop apps listen on a port that changes each time.
fn is_loopback(uri: &str) -> bool {
    ["http://localhost", "http://127.0.0.1"]
        .iter()
        .filter_map(|host| uri.strip_prefix(host))
        .any(|rest| {
            let (port, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            (port.is_empty() || port.strip_prefix(':').is_some_and(is_port))
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
        })
}

fn is_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|port| port > 0)
}

/// Checks an address from `ALLOWED_REDIRECT_URIS`: `https`, or an app's own
/// scheme such as `cursor://`.
pub fn is_listable(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    // Browsers handle these themselves, so they can't lead back to an app.
    let unsafe_scheme = matches!(
        url.scheme(),
        "http" | "ws" | "wss" | "ftp" | "file" | "javascript" | "data" | "blob" | "vbscript"
    );
    // Text that changes when parsed could pass the check and lead elsewhere.
    url.as_str() == uri
        && uri.contains("://")
        && !unsafe_scheme
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

/// The origin of an allowed address, such as `https://claude.ai`.
pub fn origin(uri: &str) -> &str {
    let host = uri.find("://").map_or(0, |start| start + 3);
    let end = uri[host..]
        .find(['/', '?'])
        .map_or(uri.len(), |end| host + end);
    &uri[..end]
}

/// What the page's security policy has to allow for a form to end up here.
/// Browsers don't agree on hosts in an app's own scheme, so that is `cursor:`.
pub fn policy_source(uri: &str) -> &str {
    match uri.split_once("://") {
        Some(("http" | "https", _)) | None => origin(uri),
        Some((scheme, _)) => &uri[..=scheme.len()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: &str = "https://claude.ai/api/mcp/auth_callback";

    #[test]
    fn allows_known_clients() {
        for (uri, name) in KNOWN {
            assert_eq!(client(uri, &[]), Some(Client::Known(name)), "{uri}");
            assert!(is_listable(uri), "{uri}");
        }
    }

    #[test]
    fn allows_gemini_with_any_id() {
        for prefix in GEMINI {
            for id in [
                "0123456789abcdef01234567",
                "0123456789abcdef01234567-seerrvant-mcp_example_com",
            ] {
                let uri = format!("{prefix}{id}");
                assert_eq!(client(&uri, &[]), Some(Client::Known("Gemini")), "{uri}");
            }
            for id in [
                "",
                "a/b",
                "a/../b",
                "..",
                "a?x=1",
                "a#x",
                "a%2fb",
                "a b",
                "a\r\nX: y",
                "a.b",
                "é",
                "*",
            ] {
                let uri = format!("{prefix}{id}");
                assert_eq!(client(&uri, &[]), None, "{uri}");
            }
        }
        for uri in [
            "https://oauth-redirect.googleusercontent.com/r/some-project",
            "https://oauth-redirect.googleusercontent.com/r/xuser_bound_custom-mcp-abc",
            "https://oauth-redirect.googleusercontent.com/x/user_bound_custom-mcp-abc",
            "https://oauth-redirect-sandbox.googleusercontent.com/r/user_bound_custom-mcp-abc",
            "https://oauth-redirect.googleusercontent.com.evil.com/r/user_bound_custom-mcp-abc",
            "https://oauth-redirect.googleusercontent.com@evil.com/r/user_bound_custom-mcp-abc",
            "https://evil.com/r/user_bound_custom-mcp-abc",
            "http://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-abc",
        ] {
            assert_eq!(client(uri, &[]), None, "{uri}");
        }
    }

    #[test]
    fn allows_apps_on_this_computer() {
        for uri in [
            "http://localhost:3118/callback",
            "http://127.0.0.1:65535/callback",
            "http://localhost/callback",
            "http://127.0.0.1:33418/",
            "http://127.0.0.1/",
            "http://127.0.0.1:1456/mcp/oauth/callback",
            "http://127.0.0.1:5000/oauth_callback",
            "http://localhost:5000",
        ] {
            assert_eq!(client(uri, &[]), Some(Client::Loopback), "{uri}");
        }
    }

    #[test]
    fn rejects_everything_else() {
        for uri in [
            "",
            "https://claude.ai",
            "http://claude.ai/api/mcp/auth_callback",
            "https://claude.ai/api/mcp/auth_callback/",
            "https://claude.ai/api/mcp/auth_callback?x=1",
            "https://claude.ai/api/mcp/auth_callback#x",
            "https://claude.ai.evil.com/api/mcp/auth_callback",
            "https://claude.ai@evil.com/api/mcp/auth_callback",
            "https://chatgpt.com/connector/oauth/abc",
            "https://vscode.dev/redirect?url=https://evil.com",
            "cursor://anysphere.cursor-mcp/oauth/callback",
            "https://localhost:3118/callback",
            "http://localhost.evil.com/callback",
            "http://localhost@evil.com/callback",
            "http://localhost:80@evil.com/callback",
            "http://localhost\\@evil.com/callback",
            "http://localhost:/callback",
            "http://localhost:0/callback",
            "http://localhost:+80/callback",
            "http://localhost:99999/callback",
            "http://localhost:80/callback?x=/callback",
            "http://localhost:80/callback#x",
            "http://localhost:80/call back",
            "http://localhost:80/callback\r\nX: y",
            "http://127.0.0.1.evil.com/",
            "http://127.0.0.10/",
            "javascript:alert(1)//callback",
        ] {
            assert_eq!(client(uri, &[]), None, "{uri}");
        }
    }

    #[test]
    fn listed_addresses_match_exactly() {
        let listed = ["https://chat.example.com/oauth/callback".to_owned()];
        assert_eq!(client(&listed[0], &listed), Some(Client::Listed));
        assert_eq!(client(CLAUDE, &listed), Some(Client::Known("Claude")));
        for uri in [
            "https://chat.example.com/oauth/callback/",
            "https://chat.example.com/oauth/callback?x=1",
            "https://chat.example.com/",
            "https://CHAT.example.com/oauth/callback",
        ] {
            assert_eq!(client(uri, &listed), None, "{uri}");
        }
    }

    #[test]
    fn checks_addresses_before_listing_them() {
        for uri in [
            "https://chat.example.com:8443/oauth/callback",
            "https://chat.example.com/callback?app=1",
            "cursor://anysphere.cursor-mcp/oauth/callback",
        ] {
            assert!(is_listable(uri), "{uri}");
        }
        for uri in [
            "*",
            "https://*.example.com/callback",
            "http://chat.example.com/callback",
            "https://chat.example.com",
            "https://CHAT.example.com/callback",
            "https://chat.example.com/a/../callback",
            "https://user@chat.example.com/callback",
            "https://chat.example.com/callback#x",
            "https://chat.example.com;x/callback",
            "chat.example.com/callback",
            "cursor:callback",
            "cursor:///callback",
            "javascript://example.com/%0aalert(1)",
            "data://text/html",
            "file://host/callback",
        ] {
            assert!(!is_listable(uri), "{uri}");
        }
    }

    #[test]
    fn finds_origin_and_policy_source() {
        for (uri, expected_origin, expected_source) in [
            (CLAUDE, "https://claude.ai", "https://claude.ai"),
            (
                "http://localhost:1/callback",
                "http://localhost:1",
                "http://localhost:1",
            ),
            (
                "http://localhost:1",
                "http://localhost:1",
                "http://localhost:1",
            ),
            (
                "cursor://anysphere.cursor-mcp/oauth/callback",
                "cursor://anysphere.cursor-mcp",
                "cursor:",
            ),
        ] {
            assert_eq!(origin(uri), expected_origin);
            assert_eq!(policy_source(uri), expected_source);
        }
    }
}
