//! Where a client may receive its code. A mistake here leaks sessions, so
//! addresses are compared as text instead of being parsed and normalized.

const CLAUDE: &str = "https://claude.ai/api/mcp/auth_callback";

pub fn is_allowed(uri: &str) -> bool {
    uri == CLAUDE || is_loopback(uri)
}

/// `http://localhost[:port]/callback`, used by Claude Code.
pub fn is_loopback(uri: &str) -> bool {
    ["http://localhost", "http://127.0.0.1"]
        .iter()
        .filter_map(|host| uri.strip_prefix(host)?.strip_suffix("/callback"))
        .any(|port| port.is_empty() || port.strip_prefix(':').is_some_and(is_port))
}

fn is_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|port| port > 0)
}

/// The origin of an allowed address, such as `https://claude.ai`.
pub fn origin(uri: &str) -> &str {
    let host = uri.find("://").map_or(0, |start| start + 3);
    let end = uri[host..].find('/').map_or(uri.len(), |end| host + end);
    &uri[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_claude() {
        for uri in [
            CLAUDE,
            "http://localhost:3118/callback",
            "http://127.0.0.1:65535/callback",
            "http://localhost/callback",
        ] {
            assert!(is_allowed(uri), "{uri}");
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
            "https://localhost:3118/callback",
            "http://localhost.evil.com/callback",
            "http://localhost:80@evil.com/callback",
            "http://localhost:/callback",
            "http://localhost:0/callback",
            "http://localhost:+80/callback",
            "http://localhost:99999/callback",
            "http://localhost:80/other/callback",
            "http://localhost:80/callback?x=/callback",
            "javascript:alert(1)//callback",
        ] {
            assert!(!is_allowed(uri), "{uri}");
        }
    }

    #[test]
    fn finds_origin() {
        assert_eq!(origin(CLAUDE), "https://claude.ai");
        assert_eq!(origin("http://localhost:1/callback"), "http://localhost:1");
    }
}
