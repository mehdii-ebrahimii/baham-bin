//! Security primitives: constant-time comparison, token redaction, URL validation (SSRF
//! guard), rate limiting and display-name sanitising. Pure logic, no I/O.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use thiserror::Error;

pub const MAX_URL_LEN: usize = 2048;

/// Constant-time byte comparison (length is not secret for our fixed-size tokens).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Never log tokens. This returns a fixed placeholder.
pub fn redact_secret(_secret: &str) -> &'static str {
    "[redacted]"
}

/// Remove query string and fragment (where tokens usually live) and credentials from a URL for
/// logs and diagnostics.
pub fn redact_url(raw: &str) -> String {
    let raw = raw.trim();
    let (base, _) = raw.split_once(['?', '#']).unwrap_or((raw, ""));
    if let Some((scheme, rest)) = base.split_once("://") {
        let host_part = rest.split_once('/').map(|(h, _)| h).unwrap_or(rest);
        let host = host_part.rsplit_once('@').map(|(_, h)| h).unwrap_or(host_part);
        let path = rest.split_once('/').map(|(_, p)| format!("/{p}")).unwrap_or_default();
        format!("{scheme}://{host}{path}")
    } else {
        base.to_string()
    }
}

/// Make a user supplied display name safe for UI and logs.
pub fn sanitize_display_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    let mut out: String = trimmed.chars().take(64).collect();
    if out.is_empty() {
        out = "مهمان".to_string();
    }
    out
}

/// Strip everything after the last path separator so remote peers only ever see a base name.
pub fn display_basename(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let cleaned: String = base.chars().filter(|c| !c.is_control()).take(200).collect();
    cleaned
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlPolicy {
    /// URL typed by the local user: private/LAN hosts are allowed (e.g. a NAS media server).
    LocalUser,
    /// URL received from another device: private, loopback, link-local and CGNAT targets are
    /// blocked to prevent SSRF against the local machine, LAN and Tailnet.
    RemotePeer,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UrlRejection {
    #[error("empty url")]
    Empty,
    #[error("url too long")]
    TooLong,
    #[error("unsupported scheme")]
    UnsupportedScheme,
    #[error("missing host")]
    MissingHost,
    #[error("credentials in url are not allowed")]
    CredentialsNotAllowed,
    #[error("host is blocked: {0}")]
    BlockedHost(&'static str),
    #[error("address is blocked: {0}")]
    BlockedAddress(&'static str),
    #[error("port is not allowed")]
    InvalidPort,
    #[error("malformed url")]
    Malformed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlInfo {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub literal_ip: Option<IpAddr>,
    pub has_query: bool,
}

/// Parse and validate an HTTP(S) media URL.
pub fn validate_media_url(raw: &str, policy: UrlPolicy) -> Result<UrlInfo, UrlRejection> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(UrlRejection::Empty);
    }
    if raw.len() > MAX_URL_LEN {
        return Err(UrlRejection::TooLong);
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(UrlRejection::Malformed);
    }
    let (scheme_raw, rest) = raw.split_once("://").ok_or(UrlRejection::UnsupportedScheme)?;
    let scheme = scheme_raw.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80u16,
        "https" => 443u16,
        _ => return Err(UrlRejection::UnsupportedScheme),
    };
    // Authority ends at the first '/', '?' or '#'.
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let tail = &rest[auth_end..];
    if authority.is_empty() {
        return Err(UrlRejection::MissingHost);
    }
    if authority.contains('@') {
        return Err(UrlRejection::CredentialsNotAllowed);
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal
        let close = stripped.find(']').ok_or(UrlRejection::Malformed)?;
        let host = &stripped[..close];
        let after = &stripped[close + 1..];
        let port = if after.is_empty() {
            default_port
        } else if let Some(p) = after.strip_prefix(':') {
            parse_port(p)?
        } else {
            return Err(UrlRejection::Malformed);
        };
        (host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        // rsplit: a bare IPv6 literal without brackets would be rejected as malformed host below.
        (h.to_string(), parse_port(p)?)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() || host.len() > 253 {
        return Err(UrlRejection::MissingHost);
    }

    let literal_ip = host.parse::<IpAddr>().ok();
    if literal_ip.is_none() {
        validate_hostname(&host, policy)?;
    } else if let Some(ip) = literal_ip {
        if let Some(reason) = ip_blocked(ip, policy) {
            return Err(UrlRejection::BlockedAddress(reason));
        }
    }

    let path = tail.split(['?', '#']).next().unwrap_or("").to_string();
    Ok(UrlInfo {
        scheme,
        host,
        port,
        path,
        literal_ip,
        has_query: tail.contains('?'),
    })
}

fn parse_port(p: &str) -> Result<u16, UrlRejection> {
    if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UrlRejection::InvalidPort);
    }
    let port: u16 = p.parse().map_err(|_| UrlRejection::InvalidPort)?;
    if port == 0 {
        return Err(UrlRejection::InvalidPort);
    }
    Ok(port)
}

fn validate_hostname(host: &str, policy: UrlPolicy) -> Result<(), UrlRejection> {
    let host_l = host.to_ascii_lowercase();
    let host_l = host_l.trim_end_matches('.');
    if host_l.is_empty() || host_l.starts_with('.') || host_l.contains("..") {
        return Err(UrlRejection::Malformed);
    }
    let labels: Vec<&str> = host_l.split('.').collect();
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return Err(UrlRejection::Malformed);
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(UrlRejection::Malformed);
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(UrlRejection::Malformed);
        }
    }
    // Reject numeric-looking hosts that are not canonical dotted-quad IPv4 (e.g. 2130706433,
    // 0x7f.1, 0177.0.0.1) - classic SSRF bypasses.
    let last = *labels.last().unwrap();
    if last.chars().all(|c| c.is_ascii_digit()) && host.parse::<Ipv4Addr>().is_err() {
        return Err(UrlRejection::Malformed);
    }
    if labels.len() == 1 {
        // Single-label host names (e.g. "nas", "localhost") are not routable on the public
        // internet; remote peers may not point us at local names.
        if policy == UrlPolicy::RemotePeer {
            return Err(UrlRejection::BlockedHost("single_label_host"));
        }
        return Ok(());
    }
    if host_l == "localhost" || host_l.ends_with(".localhost") {
        return match policy {
            UrlPolicy::RemotePeer => Err(UrlRejection::BlockedHost("loopback_hostname")),
            UrlPolicy::LocalUser => Ok(()),
        };
    }
    if policy == UrlPolicy::RemotePeer {
        const BLOCKED_SUFFIXES: &[&str] = &[".local", ".internal", ".lan", ".home.arpa", ".ts.net", ".arpa", ".onion"];
        for suffix in BLOCKED_SUFFIXES {
            if host_l.ends_with(suffix) {
                return Err(UrlRejection::BlockedHost("private_hostname"));
            }
        }
    }
    Ok(())
}

/// SSRF guard for resolved addresses. Returns a reason when the address must not be fetched.
pub fn ip_blocked(ip: IpAddr, policy: UrlPolicy) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => ipv4_blocked(v4, policy),
        IpAddr::V6(v6) => ipv6_blocked(v6, policy),
    }
}

fn ipv4_blocked(ip: Ipv4Addr, policy: UrlPolicy) -> Option<&'static str> {
    let o = ip.octets();
    if ip.is_unspecified() {
        return Some("unspecified");
    }
    if ip.is_broadcast() || ip.is_multicast() {
        return Some("broadcast_or_multicast");
    }
    if o[0] == 169 && o[1] == 254 {
        return Some("link_local");
    }
    if ip.is_loopback() {
        return match policy {
            UrlPolicy::RemotePeer => Some("loopback"),
            UrlPolicy::LocalUser => None,
        };
    }
    let private = o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168);
    let cgnat = o[0] == 100 && (64..=127).contains(&o[1]); // includes Tailscale 100.64.0.0/10
    if private || cgnat {
        return match policy {
            UrlPolicy::RemotePeer => Some("private_network"),
            UrlPolicy::LocalUser => None,
        };
    }
    None
}

fn ipv6_blocked(ip: Ipv6Addr, policy: UrlPolicy) -> Option<&'static str> {
    if ip.is_unspecified() || ip.is_multicast() {
        return Some("unspecified_or_multicast");
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return ipv4_blocked(v4, policy);
    }
    let seg = ip.segments();
    let loopback = ip == Ipv6Addr::LOCALHOST;
    let link_local = (seg[0] & 0xffc0) == 0xfe80;
    let unique_local = (seg[0] & 0xfe00) == 0xfc00; // fc00::/7 includes Tailscale fd7a:115c:a1e0::/48
    match policy {
        UrlPolicy::RemotePeer => {
            if loopback {
                Some("loopback")
            } else if link_local {
                Some("link_local")
            } else if unique_local {
                Some("private_network")
            } else {
                None
            }
        }
        UrlPolicy::LocalUser => {
            if link_local {
                Some("link_local")
            } else {
                None
            }
        }
    }
}

/// Simple token-bucket rate limiter (pure, caller supplies time).
#[derive(Debug, Clone)]
pub struct RateLimiter {
    rate_per_sec: f64,
    burst: f64,
    tokens: f64,
    last_ms: Option<f64>,
}

impl RateLimiter {
    pub fn new(rate_per_sec: f64, burst: f64) -> Self {
        Self { rate_per_sec, burst: burst.max(1.0), tokens: burst.max(1.0), last_ms: None }
    }

    pub fn allow(&mut self, now_ms: f64) -> bool {
        if let Some(last) = self.last_ms {
            let elapsed = ((now_ms - last) / 1000.0).max(0.0);
            self.tokens = (self.tokens + elapsed * self.rate_per_sec).min(self.burst);
        }
        self.last_ms = Some(now_ms);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Check that a relative asset name inside an archive/extracted directory cannot escape its
/// root (path traversal guard used for subtitle names and cache entries).
pub fn is_safe_relative_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 {
        return false;
    }
    if name.starts_with('/') || name.starts_with('\\') || name.contains("..") || name.contains(':') {
        return false;
    }
    !name.chars().any(|c| c.is_control() || c == '\0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_urls_are_accepted_for_everyone() {
        let u = validate_media_url("https://example.com/video/movie.mp4?token=abc", UrlPolicy::RemotePeer).unwrap();
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/video/movie.mp4");
        assert!(u.has_query);
        let u2 = validate_media_url("http://8.8.8.8:8080/a.m3u8", UrlPolicy::RemotePeer).unwrap();
        assert_eq!(u2.port, 8080);
    }

    #[test]
    fn remote_peer_cannot_reach_private_targets() {
        for url in [
            "http://127.0.0.1:8080/x.mp4",
            "http://localhost/x.mp4",
            "http://192.168.1.10/x.mp4",
            "http://10.0.0.5/x.mp4",
            "http://172.16.4.2/x.mp4",
            "http://100.64.1.2:9000/x.mp4", // Tailnet CGNAT
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]/x.mp4",
            "http://[fd7a:115c:a1e0::1]/x.mp4",
            "http://[fe80::1]/x.mp4",
            "http://nas.local/x.mp4",
            "http://my-pc.ts.net/x.mp4",
            "http://router/x.mp4",
            "http://2130706433/x.mp4",
            "http://0x7f.0.0.1/x.mp4",
            "http://0177.0.0.1/x.mp4",
        ] {
            assert!(validate_media_url(url, UrlPolicy::RemotePeer).is_err(), "should block {url}");
        }
    }

    #[test]
    fn local_user_can_use_lan_servers_but_not_other_schemes() {
        assert!(validate_media_url("http://192.168.1.10:8096/video.mp4", UrlPolicy::LocalUser).is_ok());
        assert!(validate_media_url("http://127.0.0.1:8096/video.mp4", UrlPolicy::LocalUser).is_ok());
        assert!(validate_media_url("http://localhost:8096/video.mp4", UrlPolicy::LocalUser).is_ok());
        assert_eq!(validate_media_url("file:///etc/passwd", UrlPolicy::LocalUser), Err(UrlRejection::UnsupportedScheme));
        assert_eq!(validate_media_url("ftp://example.com/a.mp4", UrlPolicy::LocalUser), Err(UrlRejection::UnsupportedScheme));
        assert_eq!(validate_media_url("javascript:alert(1)", UrlPolicy::LocalUser), Err(UrlRejection::UnsupportedScheme));
        assert_eq!(validate_media_url("http://user:pass@example.com/a.mp4", UrlPolicy::LocalUser), Err(UrlRejection::CredentialsNotAllowed));
        assert_eq!(validate_media_url("http://169.254.169.254/x", UrlPolicy::LocalUser), Err(UrlRejection::BlockedAddress("link_local")));
    }

    #[test]
    fn redaction_strips_query_and_credentials() {
        assert_eq!(redact_url("https://user:pw@cdn.example.com/a/b.mp4?sig=secret#t"), "https://cdn.example.com/a/b.mp4");
        assert_eq!(redact_url("http://192.168.1.4:8080/x.m3u8?token=1"), "http://192.168.1.4:8080/x.m3u8");
    }

    #[test]
    fn rate_limiter_limits_burst() {
        let mut rl = RateLimiter::new(2.0, 3.0);
        assert!(rl.allow(0.0));
        assert!(rl.allow(0.0));
        assert!(rl.allow(0.0));
        assert!(!rl.allow(0.0));
        assert!(rl.allow(500.0));
        assert!(!rl.allow(600.0));
        assert!(rl.allow(1000.0));
    }

    #[test]
    fn constant_time_eq_and_names() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert_eq!(sanitize_display_name("  \u{0}Ali\n "), "Ali");
        assert_eq!(sanitize_display_name(""), "مهمان");
        assert!(is_safe_relative_name("sub.srt"));
        assert!(!is_safe_relative_name("../etc/passwd"));
        assert!(!is_safe_relative_name("/abs/path"));
        assert_eq!(display_basename("/home/a/movies/فيلم.mkv"), "فيلم.mkv");
    }
}
