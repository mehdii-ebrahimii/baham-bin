//! Source resolution and probing.
//!
//! - `classify_source`: turns user input (path or URL) into a validated local file or stream
//!   kind (direct URL, HLS, DASH).
//! - `probe_url`: checks reachability, HTTP Range (seekability), HLS variant lists / live
//!   status and DASH static/dynamic manifests. Redirect hops are re-validated against the
//!   chosen URL policy so a public URL cannot redirect into the LAN/localhost (SSRF).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use cinema_core::media::SourceKind;
use cinema_core::security::{redact_url, validate_media_url, UrlPolicy};

use crate::MediaError;

pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &["mp4", "mkv", "avi", "webm", "mov", "mpeg", "mpg", "ts", "m4v", "m2ts", "mts", "flv", "wmv", "3gp", "ogv"];

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedSource {
    LocalFile { path: PathBuf, kind: SourceKind },
    Url { url: String, kind: SourceKind },
}

impl ResolvedSource {
    pub fn kind(&self) -> SourceKind {
        match self {
            ResolvedSource::LocalFile { kind, .. } | ResolvedSource::Url { kind, .. } => *kind,
        }
    }
    pub fn url(&self) -> String {
        match self {
            ResolvedSource::LocalFile { path, .. } => path.to_string_lossy().into_owned(),
            ResolvedSource::Url { url, .. } => url.clone(),
        }
    }
}

pub fn is_supported_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn is_supported_subtitle_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "srt" | "ass" | "ssa" | "vtt" | "sub"))
        .unwrap_or(false)
}

fn kind_from_url_path(path_lower: &str) -> SourceKind {
    if path_lower.ends_with(".m3u8") || path_lower.ends_with(".m3u") {
        SourceKind::Hls
    } else if path_lower.ends_with(".mpd") {
        SourceKind::Dash
    } else {
        SourceKind::DirectUrl
    }
}

/// Classify raw user input as local file or URL. URLs are validated (scheme, credentials,
/// host syntax) with the local-user policy; local files must exist and be regular files.
pub fn classify_source(input: &str) -> Result<ResolvedSource, MediaError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(MediaError::Source("empty source".into()));
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let info = validate_media_url(raw, UrlPolicy::LocalUser).map_err(|e| MediaError::Source(e.to_string()))?;
        let path_lower = info.path.to_ascii_lowercase();
        let kind = kind_from_url_path(&path_lower);
        return Ok(ResolvedSource::Url { url: raw.to_string(), kind });
    }
    if lower.contains("://") || lower.starts_with("file:") || lower.starts_with("rtsp:") || lower.starts_with("rtmp:") || lower.starts_with("smb:") {
        return Err(MediaError::Source("unsupported URL scheme (only http/https and local files are allowed)".into()));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(MediaError::Source("local file path must be absolute".into()));
    }
    let meta = std::fs::metadata(&path).map_err(|e| MediaError::Source(format!("cannot open file: {e}")))?;
    if !meta.is_file() {
        return Err(MediaError::Source("not a regular file".into()));
    }
    Ok(ResolvedSource::LocalFile { path, kind: SourceKind::LocalFile })
}

// ---------------------------------------------------------------------------------------------
// HLS / DASH parsing (lightweight, dependency-free)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HlsVariant {
    pub name: String,
    pub bandwidth_bps: u64,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
    /// Variant URI as written in the playlist (relative or absolute).
    pub uri: String,
}

pub fn is_hls_master(text: &str) -> bool {
    text.contains("#EXT-X-STREAM-INF")
}

/// Parse an HLS master playlist into variants sorted by ascending bandwidth.
pub fn parse_hls_master(text: &str) -> Vec<HlsVariant> {
    let mut out = Vec::new();
    let mut pending: Option<(u64, Option<(u32, u32)>, Option<String>)> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let mut bandwidth = 0u64;
            let mut resolution = None;
            let mut codecs = None;
            for part in rest.split(',') {
                let part = part.trim();
                if let Some(v) = part.strip_prefix("BANDWIDTH=") {
                    bandwidth = v.trim_matches('"').parse().unwrap_or(0);
                } else if let Some(v) = part.strip_prefix("RESOLUTION=") {
                    if let Some((w, h)) = v.split_once('x') {
                        resolution = Some((w.parse().unwrap_or(0), h.parse().unwrap_or(0)));
                    }
                } else if let Some(v) = part.strip_prefix("CODECS=") {
                    codecs = Some(v.trim_matches('"').to_string());
                }
            }
            pending = Some((bandwidth, resolution, codecs));
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some((bandwidth, resolution, codecs)) = pending.take() {
                let name = match resolution {
                    Some((w, h)) if w > 0 && h > 0 => format!("{h}p"),
                    _ => format!("{} kbps", bandwidth / 1000),
                };
                out.push(HlsVariant { name, bandwidth_bps: bandwidth, resolution, codecs, uri: line.to_string() });
            }
        }
    }
    out.sort_by_key(|v| v.bandwidth_bps);
    out
}

/// A media playlist is live when it has no `#EXT-X-ENDLIST`.
pub fn hls_media_is_live(text: &str) -> bool {
    !text.contains("#EXT-X-ENDLIST") && !text.contains("#EXT-X-PLAYLIST-TYPE:VOD")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DashRepresentation {
    pub id: String,
    pub bandwidth_bps: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub codecs: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashInfo {
    /// MPD `type="dynamic"` → live stream.
    pub is_dynamic: bool,
    pub duration_ms: Option<f64>,
    pub representations: Vec<DashRepresentation>,
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    // Find `name="..."` or `name='...'` inside the tag text.
    let idx = tag.find(&format!("{name}=\""))?;
    let rest = &tag[idx + name.len() + 2..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Parse an ISO-8601 duration like `PT1H2M3.500S`.
pub fn parse_iso8601_duration_ms(s: &str) -> Option<f64> {
    let s = s.trim();
    let rest = s.strip_prefix("PT").or_else(|| s.strip_prefix("pt"))?;
    let mut total = 0.0f64;
    let mut num = String::new();
    let mut any = false;
    for ch in rest.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else {
            let v: f64 = num.parse().ok()?;
            num.clear();
            match ch {
                'H' | 'h' => total += v * 3_600_000.0,
                'M' | 'm' => total += v * 60_000.0,
                'S' | 's' => total += v * 1000.0,
                _ => return None,
            }
            any = true;
        }
    }
    if !num.is_empty() || !any {
        return None;
    }
    Some(total)
}

/// Minimal MPD scan: enough to detect live streams and list quality representations.
pub fn parse_mpd(text: &str) -> DashInfo {
    let mut info = DashInfo::default();
    if let Some(start) = text.find("<MPD") {
        let end = text[start..].find('>').map(|i| start + i).unwrap_or(text.len());
        let tag = &text[start..end];
        info.is_dynamic = xml_attr(tag, "type").map(|t| t.eq_ignore_ascii_case("dynamic")).unwrap_or(false);
        info.duration_ms = xml_attr(tag, "mediaPresentationDuration").and_then(|d| parse_iso8601_duration_ms(&d));
    }
    let mut pos = 0;
    while let Some(found) = text[pos..].find("<Representation") {
        let s = pos + found;
        let e = text[s..].find('>').map(|i| s + i).unwrap_or(text.len());
        let tag = &text[s..e];
        let id = xml_attr(tag, "id").unwrap_or_default();
        let bandwidth = xml_attr(tag, "bandwidth").and_then(|b| b.parse().ok()).unwrap_or(0);
        let width = xml_attr(tag, "width").and_then(|b| b.parse().ok());
        let height = xml_attr(tag, "height").and_then(|b| b.parse().ok());
        let codecs = xml_attr(tag, "codecs");
        if !id.is_empty() || bandwidth > 0 {
            info.representations.push(DashRepresentation { id, bandwidth_bps: bandwidth, width, height, codecs });
        }
        pos = e.max(s + 1);
        if pos >= text.len() {
            break;
        }
    }
    info.representations.sort_by_key(|r| r.bandwidth_bps);
    info
}

// ---------------------------------------------------------------------------------------------
// Network probing
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    pub reachable: bool,
    pub status: Option<u16>,
    pub content_type: Option<String>,
    pub accepts_ranges: bool,
    pub seekable: bool,
    pub is_live: bool,
    pub kind: SourceKind,
    pub hls_variants: Vec<HlsVariant>,
    pub dash: Option<DashInfo>,
    pub content_length: Option<u64>,
    pub final_url_redacted: Option<String>,
    pub error: Option<String>,
}

const MAX_PLAYLIST_BYTES: usize = 2 * 1024 * 1024;

fn build_client(policy: UrlPolicy) -> Result<reqwest::Client, MediaError> {
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        match validate_media_url(attempt.url().as_str(), policy) {
            Ok(_) => attempt.follow(),
            Err(_) => attempt.error("redirect target rejected by URL policy"),
        }
    });
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(6))
        .redirect(redirect)
        .user_agent(format!("BahamBin/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| MediaError::Network(e.to_string()))
}

async fn read_limited(mut resp: reqwest::Response, max: usize) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len as usize > max {
            return Err("response too large".into());
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len() + chunk.len() > max {
            return Err("response too large".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Probe a user-entered or shared URL. Always uses the given URL policy for redirects.
pub async fn probe_url_with_policy(raw_url: &str, policy: UrlPolicy) -> ProbeReport {
    let mut report = ProbeReport::default();
    let info = match validate_media_url(raw_url, policy) {
        Ok(i) => i,
        Err(e) => {
            report.error = Some(e.to_string());
            return report;
        }
    };
    let path_lower = info.path.to_ascii_lowercase();
    report.kind = kind_from_url_path(&path_lower);
    let client = match build_client(policy) {
        Ok(c) => c,
        Err(e) => {
            report.error = Some(e.to_string());
            return report;
        }
    };

    // 1. Metadata request: HEAD, falling back to a tiny ranged GET.
    let mut accepts_ranges = false;
    let mut content_type: Option<String> = None;
    let mut content_length: Option<u64> = None;
    let mut status_ok = false;
    let mut final_url = raw_url.to_string();

    match client.head(raw_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            status_ok = true;
            report.status = Some(resp.status().as_u16());
            accepts_ranges = resp.headers().get("accept-ranges").map(|v| v.to_str().unwrap_or("").to_ascii_lowercase().contains("bytes")).unwrap_or(false);
            content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
            content_length = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok());
            final_url = resp.url().to_string();
        }
        _ => match client.get(raw_url).header("Range", "bytes=0-1023").send().await {
            Ok(resp) => {
                let st = resp.status();
                if st.is_success() {
                    status_ok = true;
                    report.status = Some(st.as_u16());
                    accepts_ranges = st.as_u16() == 206
                        || resp.headers().get("accept-ranges").map(|v| v.to_str().unwrap_or("").to_ascii_lowercase().contains("bytes")).unwrap_or(false);
                    content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
                    if st.as_u16() == 206 {
                        if let Some(cr) = resp.headers().get("content-range").and_then(|v| v.to_str().ok()) {
                            content_length = cr.rsplit('/').next().and_then(|s| s.parse().ok());
                        }
                    } else {
                        content_length = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok());
                    }
                    final_url = resp.url().to_string();
                } else {
                    report.status = Some(st.as_u16());
                    report.error = Some(format!("HTTP {}", st.as_u16()));
                }
            }
            Err(e) => {
                report.error = Some(if e.is_timeout() { "connection timed out".into() } else { format!("connection failed: {e}") });
                return report;
            }
        },
    }
    if !status_ok {
        return report;
    }
    report.reachable = true;
    report.accepts_ranges = accepts_ranges;
    report.content_type = content_type.clone();
    report.content_length = content_length;
    report.final_url_redacted = Some(redact_url(&final_url));

    let ct_lower = content_type.unwrap_or_default().to_ascii_lowercase();
    let looks_hls = report.kind == SourceKind::Hls || ct_lower.contains("mpegurl");
    let looks_dash = report.kind == SourceKind::Dash || ct_lower.contains("dash+xml");

    if looks_hls {
        report.kind = SourceKind::Hls;
        match client.get(&final_url).send().await {
            Ok(resp) if resp.status().is_success() => match read_limited(resp, MAX_PLAYLIST_BYTES).await {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    if is_hls_master(&text) {
                        report.hls_variants = parse_hls_master(&text);
                        report.is_live = report.hls_variants.is_empty() && hls_media_is_live(&text);
                        report.seekable = !report.is_live;
                    } else {
                        report.is_live = hls_media_is_live(&text);
                        report.seekable = !report.is_live;
                    }
                }
                Err(e) => report.error = Some(e),
            },
            Ok(resp) => report.error = Some(format!("playlist HTTP {}", resp.status().as_u16())),
            Err(e) => report.error = Some(format!("playlist fetch failed: {e}")),
        }
    } else if looks_dash {
        report.kind = SourceKind::Dash;
        match client.get(&final_url).send().await {
            Ok(resp) if resp.status().is_success() => match read_limited(resp, MAX_PLAYLIST_BYTES).await {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    let dash = parse_mpd(&text);
                    report.is_live = dash.is_dynamic;
                    report.seekable = !dash.is_dynamic;
                    if report.content_length.is_none() {
                        report.content_length = dash.duration_ms.map(|d| d as u64);
                    }
                    report.dash = Some(dash);
                }
                Err(e) => report.error = Some(e),
            },
            Ok(resp) => report.error = Some(format!("manifest HTTP {}", resp.status().as_u16())),
            Err(e) => report.error = Some(format!("manifest fetch failed: {e}")),
        }
    } else {
        // Direct video URL: seekability depends on HTTP Range support.
        report.seekable = accepts_ranges;
        report.is_live = false;
    }
    report
}

/// Probe a URL typed by the local user.
pub async fn probe_url(url: &str) -> ProbeReport {
    probe_url_with_policy(url, UrlPolicy::LocalUser).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS=\"avc1.4d401e,mp4a.40.2\"\n360p/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1280x720\n720p/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\n1080p/index.m3u8\n";

    #[test]
    fn hls_master_variants_are_parsed_and_sorted() {
        assert!(is_hls_master(MASTER));
        let v = parse_hls_master(MASTER);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].name, "360p");
        assert_eq!(v[0].uri, "360p/index.m3u8");
        assert_eq!(v[2].bandwidth_bps, 5_000_000);
        assert_eq!(v[2].resolution, Some((1920, 1080)));
        assert!(!is_hls_master("#EXTM3U\n#EXTINF:10,\nseg0.ts\n#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn hls_live_detection() {
        assert!(hls_media_is_live("#EXTM3U\n#EXTINF:6,\nseg.ts\n"));
        assert!(!hls_media_is_live("#EXTM3U\n#EXTINF:6,\nseg.ts\n#EXT-X-ENDLIST\n"));
        assert!(!hls_media_is_live("#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:6,\nseg.ts\n"));
    }

    #[test]
    fn dash_mpd_parsing() {
        let mpd = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1H2M3.5S">
  <Period><AdaptationSet mimeType="video/mp4">
    <Representation id="v1" bandwidth="1200000" width="1280" height="720" codecs="avc1.4d401f"/>
    <Representation id="v2" bandwidth="4200000" width="1920" height="1080" codecs="hev1.1.6"/>
  </AdaptationSet></Period></MPD>"#;
        let d = parse_mpd(mpd);
        assert!(!d.is_dynamic);
        assert!((d.duration_ms.unwrap() - (3_600_000.0 + 2.0 * 60_000.0 + 3_500.0)).abs() < 1e-6);
        assert_eq!(d.representations.len(), 2);
        assert_eq!(d.representations[0].id, "v1");
        assert_eq!(d.representations[1].height, Some(1080));
        let live = parse_mpd(r#"<MPD type="dynamic"><Period></Period></MPD>"#);
        assert!(live.is_dynamic);
        assert_eq!(parse_iso8601_duration_ms("PT1M30S"), Some(90_000.0));
        assert_eq!(parse_iso8601_duration_ms("PT45.5S"), Some(45_500.0));
        assert_eq!(parse_iso8601_duration_ms("nonsense"), None);
    }

    #[test]
    fn classify_local_and_url_sources() {
        let dir = std::env::temp_dir().join(format!("cinema-src-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("movie.mkv");
        std::fs::write(&file, b"x").unwrap();
        let r = classify_source(file.to_str().unwrap()).unwrap();
        assert_eq!(r.kind(), SourceKind::LocalFile);
        assert!(classify_source("/definitely/not/here.mp4").is_err());
        assert!(classify_source("relative/path.mp4").is_err());
        assert!(classify_source("file:///etc/passwd").is_err());
        assert!(classify_source("rtsp://example.com/x").is_err());
        std::fs::remove_dir_all(&dir).ok();

        let hls = classify_source("https://cdn.example.com/live/master.m3u8?token=abc").unwrap();
        assert_eq!(hls.kind(), SourceKind::Hls);
        let dash = classify_source("https://cdn.example.com/movie/manifest.MPD").unwrap();
        assert_eq!(dash.kind(), SourceKind::Dash);
        let direct = classify_source("https://cdn.example.com/movie.mp4?token=abc").unwrap();
        assert_eq!(direct.kind(), SourceKind::DirectUrl);
    }
}
