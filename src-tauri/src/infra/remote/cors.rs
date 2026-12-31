use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginDecision {
    /// Native / non-browser client sent no `Origin` header.
    NoOrigin,
    /// Browser `Origin` header exact-matched an explicitly allowed origin.
    Allowed(String),
    /// Browser `Origin` header is not in the allowlist and must be rejected.
    Denied,
}

/// Normalize an HTTP/Tauri origin string to `scheme://host[:port]` (lowercased scheme & host,
/// no trailing slash or path). Returns `None` if malformed.
pub fn normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme_lc = scheme.to_ascii_lowercase();
    if !matches!(scheme_lc.as_str(), "http" | "https" | "tauri") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("{scheme_lc}://{}", authority.to_ascii_lowercase()))
}

/// Collect configured extra allowed origins from `ONE_ALLOWED_ORIGINS` (comma-separated).
pub fn load_configured_allowed_origins() -> Vec<String> {
    std::env::var("ONE_ALLOWED_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .filter_map(normalize_origin)
        .collect()
}

/// Evaluate whether an incoming HTTP or WebSocket request's `Origin` header is permitted.
pub fn evaluate_origin(
    origin_header: Option<&str>,
    host_header: Option<&str>,
    forwarded_proto: Option<&str>,
    tunnel_public_url: Option<&str>,
    extra_allowed: &[String],
    local_port: u16,
) -> OriginDecision {
    let Some(raw_origin) = origin_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return OriginDecision::NoOrigin;
    };
    let Some(origin) = normalize_origin(raw_origin) else {
        return OriginDecision::Denied;
    };

    let mut allowed = BTreeSet::new();

    // 1. Local gateway loopback origins
    allowed.insert(format!("http://127.0.0.1:{local_port}"));
    allowed.insert(format!("http://localhost:{local_port}"));
    allowed.insert(format!("http://[::1]:{local_port}"));

    // 2. Same-origin derived from request Host header (supports LAN IP / custom domain proxy)
    if let Some(host) = host_header
        .map(|h| h.split(',').next().unwrap_or("").trim())
        .filter(|h| !h.is_empty())
    {
        let proto = forwarded_proto
            .map(|p| p.split(',').next().unwrap_or("http").trim().to_ascii_lowercase())
            .filter(|p| p == "http" || p == "https")
            .unwrap_or_else(|| "http".to_string());
        if let Some(same) = normalize_origin(&format!("{proto}://{host}")) {
            allowed.insert(same);
        }
        // Also accept https same-host when TLS terminates upstream without X-Forwarded-Proto
        if let Some(same_tls) = normalize_origin(&format!("https://{host}")) {
            allowed.insert(same_tls);
        }
    }

    // 3. Active managed Cloudflare Tunnel origin
    if let Some(pub_url) = tunnel_public_url.and_then(normalize_origin) {
        allowed.insert(pub_url);
    }

    // 4. Tauri desktop WebView origins
    allowed.insert("tauri://localhost".to_string());
    allowed.insert("https://tauri.localhost".to_string());
    allowed.insert("http://tauri.localhost".to_string());

    // 5. Local Vite dev server origins in debug builds
    if cfg!(debug_assertions) {
        for dev in [
            "http://localhost:1420",
            "http://127.0.0.1:1420",
            "http://localhost:5173",
            "http://127.0.0.1:5173",
        ] {
            allowed.insert(dev.to_string());
        }
    }

    // 6. Explicitly configured allowlist
    for extra in extra_allowed {
        if let Some(norm) = normalize_origin(extra) {
            allowed.insert(norm);
        }
    }

    if allowed.contains(&origin) {
        OriginDecision::Allowed(origin)
    } else {
        OriginDecision::Denied
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_no_origin_for_native_clients() {
        assert_eq!(
            evaluate_origin(None, Some("127.0.0.1:18765"), None, None, &[], 18765),
            OriginDecision::NoOrigin
        );
    }

    #[test]
    fn allows_same_origin_tunnel_and_configured_origins() {
        assert_eq!(
            evaluate_origin(
                Some("http://127.0.0.1:18765"),
                Some("127.0.0.1:18765"),
                None,
                None,
                &[],
                18765
            ),
            OriginDecision::Allowed("http://127.0.0.1:18765".to_string())
        );
        assert_eq!(
            evaluate_origin(
                Some("https://demo.trycloudflare.com"),
                Some("127.0.0.1:18765"),
                None,
                Some("https://demo.trycloudflare.com/path"),
                &[],
                18765
            ),
            OriginDecision::Allowed("https://demo.trycloudflare.com".to_string())
        );
        assert_eq!(
            evaluate_origin(
                Some("https://app.one.internal"),
                Some("127.0.0.1:18765"),
                None,
                None,
                &["https://app.one.internal".to_string()],
                18765
            ),
            OriginDecision::Allowed("https://app.one.internal".to_string())
        );
    }

    #[test]
    fn denies_unknown_or_spoofed_origins() {
        for bad in [
            "https://evil.example",
            "https://demo.trycloudflare.com.evil.example",
            "null",
            "javascript://alert(1)",
            "http://user@127.0.0.1:18765",
        ] {
            assert_eq!(
                evaluate_origin(
                    Some(bad),
                    Some("127.0.0.1:18765"),
                    None,
                    Some("https://demo.trycloudflare.com"),
                    &[],
                    18765
                ),
                OriginDecision::Denied,
                "origin should be denied: {bad}"
            );
        }
    }
}
