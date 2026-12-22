//! Media descriptors and content matching.
//!
//! Two devices never transfer the video itself. Each device plays its own copy (or its own
//! stream URL) and the session only shares *timeline coordinates*. Matching decides whether
//! two descriptors describe the same timeline; quality differences (resolution, codec,
//! bitrate, container) are warnings, not rejections.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    LocalFile,
    DirectUrl,
    Hls,
    Dash,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VideoStreamInfo {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
    pub bitrate_bps: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamInfo {
    pub codec: String,
    pub channels: Option<u32>,
    pub bitrate_bps: Option<u64>,
}

/// Portable description of a media source. Deliberately contains **no local file paths,
/// no URLs and no tokens** - it is the only media information shared over the network.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaDescriptor {
    pub title: String,
    pub source_kind: SourceKind,
    /// Display-only base name (never a full path).
    pub file_name: Option<String>,
    pub size_bytes: Option<u64>,
    pub duration_ms: Option<f64>,
    pub container: Option<String>,
    pub video: Vec<VideoStreamInfo>,
    pub audio: Vec<AudioStreamInfo>,
    /// Full-file BLAKE3 when computed (local files only): `blake3:<hex>`.
    pub content_hash: Option<String>,
    /// Sampled content fingerprint (local files only): `sample1:<hex>`.
    pub fingerprint: Option<String>,
}

impl Default for SourceKind {
    fn default() -> Self {
        SourceKind::LocalFile
    }
}

impl MediaDescriptor {
    pub fn display_resolution(&self) -> Option<(u32, u32)> {
        self.video.first().map(|v| (v.width, v.height))
    }

    pub fn primary_video_codec(&self) -> Option<&str> {
        self.video.first().map(|v| v.codec.as_str())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatchStatus {
    /// Byte-identical content (same full hash).
    Exact,
    /// Same timeline, different encoding/quality or same sampled fingerprint.
    Equivalent,
    /// Very close durations, no strong identity proof.
    Probable,
    /// Constant timeline difference detected; offset must be confirmed by the user.
    OffsetRequired,
    /// Durations differ so much that the edit is probably different (extended cut etc.).
    DifferentCut,
    /// Incompatible or clearly different content.
    Mismatch,
    /// Not enough information to decide; manual confirmation required.
    Unverified,
}

impl MatchStatus {
    /// Whether the session timeline can be trusted without manual confirmation.
    pub fn is_timeline_compatible(&self) -> bool {
        matches!(self, MatchStatus::Exact | MatchStatus::Equivalent | MatchStatus::Probable)
    }
    pub fn is_blocking(&self) -> bool {
        matches!(self, MatchStatus::DifferentCut | MatchStatus::Mismatch)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatchWarning {
    ResolutionDiffers,
    CodecDiffers,
    BitrateDiffers,
    ContainerDiffers,
    AudioDiffers,
    DurationDelta,
    HashUnavailable,
    FingerprintDiffers,
    OffsetSuggested,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaMatchResult {
    pub status: MatchStatus,
    pub score: u8,
    pub duration_delta_ms: Option<f64>,
    /// `local_position = session_position + offset_ms` (suggested for OffsetRequired).
    pub suggested_offset_ms: f64,
    pub timeline_compatible: bool,
    pub warnings: Vec<MatchWarning>,
    pub reasons: Vec<String>,
}

/// Duration difference below which timelines are considered aligned without confirmation.
pub const DURATION_ALIGNED_MS: f64 = 500.0;
/// Above this difference the edit itself is considered different.
pub const DURATION_DIFFERENT_CUT_MS: f64 = 3_000.0;

pub fn normalize_title(title: &str) -> String {
    let mut out = String::new();
    let mut last_space = true;
    for ch in title.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_alphanumeric() {
            out.push(ch);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

/// Compare host media against a guest's local media and decide whether they share a timeline.
pub fn evaluate_match(host: &MediaDescriptor, guest: &MediaDescriptor) -> MediaMatchResult {
    let mut warnings = Vec::new();
    let mut reasons = Vec::new();
    let mut score: i32 = 60;

    // Quality differences are informational only.
    match (host.video.first(), guest.video.first()) {
        (Some(h), Some(g)) => {
            if (h.width, h.height) != (g.width, g.height) {
                warnings.push(MatchWarning::ResolutionDiffers);
                score -= 5;
                reasons.push(format!("resolution {}x{} vs {}x{}", h.width, h.height, g.width, g.height));
            }
            if !h.codec.is_empty() && !g.codec.is_empty() && h.codec != g.codec {
                warnings.push(MatchWarning::CodecDiffers);
                score -= 8;
                reasons.push(format!("video codec {} vs {}", h.codec, g.codec));
            }
            if let (Some(a), Some(b)) = (h.bitrate_bps, g.bitrate_bps) {
                if a != b {
                    warnings.push(MatchWarning::BitrateDiffers);
                    score -= 3;
                }
            }
        }
        _ => {}
    }
    match (host.audio.first(), guest.audio.first()) {
        (Some(h), Some(g)) => {
            if !h.codec.is_empty() && !g.codec.is_empty() && h.codec != g.codec {
                warnings.push(MatchWarning::AudioDiffers);
                score -= 2;
            }
        }
        _ => {}
    }
    if let (Some(a), Some(b)) = (&host.container, &guest.container) {
        if !a.is_empty() && !b.is_empty() && a != b {
            warnings.push(MatchWarning::ContainerDiffers);
            score -= 2;
        }
    }

    let duration_delta = match (host.duration_ms, guest.duration_ms) {
        (Some(h), Some(g)) if h > 0.0 && g > 0.0 => Some(g - h),
        _ => None,
    };
    let abs_delta = duration_delta.map(|d| d.abs());

    let title_sim = {
        let a = normalize_title(&host.title);
        let b = normalize_title(&guest.title);
        if a.is_empty() || b.is_empty() {
            false
        } else {
            a == b || a.contains(&b) || b.contains(&a)
        }
    };

    // 1. Strong identity proofs.
    if let (Some(h), Some(g)) = (&host.content_hash, &guest.content_hash) {
        if h == g && !h.is_empty() {
            reasons.push("identical content hash".into());
            return MediaMatchResult {
                status: MatchStatus::Exact,
                score: 100,
                duration_delta_ms: duration_delta,
                suggested_offset_ms: 0.0,
                timeline_compatible: true,
                warnings,
                reasons,
            };
        }
        warnings.push(MatchWarning::HashUnavailable); // hash present but differs → bytes differ
        score -= 4;
    } else {
        warnings.push(MatchWarning::HashUnavailable);
    }
    if let (Some(h), Some(g)) = (&host.fingerprint, &guest.fingerprint) {
        if h == g && !h.is_empty() {
            reasons.push("identical sampled fingerprint".into());
            return MediaMatchResult {
                status: MatchStatus::Equivalent,
                score: 95,
                duration_delta_ms: duration_delta,
                suggested_offset_ms: 0.0,
                timeline_compatible: true,
                warnings,
                reasons,
            };
        }
        // Different sampled bytes can simply be a different encode; do not fail on it.
        warnings.push(MatchWarning::FingerprintDiffers);
    }

    // 2. Duration-based reasoning.
    match abs_delta {
        Some(d) if d <= DURATION_ALIGNED_MS => {
            warnings.push(MatchWarning::DurationDelta);
            score += 25;
            if title_sim {
                score += 5;
                reasons.push("title matches".into());
            }
            reasons.push(format!("duration delta {:.0} ms", d));
            MediaMatchResult {
                status: if d < 50.0 { MatchStatus::Equivalent } else { MatchStatus::Probable },
                score: score.clamp(0, 99) as u8,
                duration_delta_ms: duration_delta,
                suggested_offset_ms: 0.0,
                timeline_compatible: true,
                warnings,
                reasons,
            }
        }
        Some(d) if d < DURATION_DIFFERENT_CUT_MS => {
            warnings.push(MatchWarning::DurationDelta);
            warnings.push(MatchWarning::OffsetSuggested);
            reasons.push(format!("constant timeline difference of {:.0} ms; confirm offset", d));
            // Guest copy is longer by delta → its position is ahead by delta (e.g. different intro).
            let suggested = duration_delta.unwrap_or(0.0);
            MediaMatchResult {
                status: MatchStatus::OffsetRequired,
                score: 45,
                duration_delta_ms: duration_delta,
                suggested_offset_ms: suggested,
                timeline_compatible: false,
                warnings,
                reasons,
            }
        }
        Some(d) => {
            warnings.push(MatchWarning::DurationDelta);
            reasons.push(format!("duration difference of {:.1} s indicates a different cut", d / 1000.0));
            MediaMatchResult {
                status: MatchStatus::DifferentCut,
                score: 10,
                duration_delta_ms: duration_delta,
                suggested_offset_ms: 0.0,
                timeline_compatible: false,
                warnings,
                reasons,
            }
        }
        None => {
            reasons.push("duration unavailable; manual confirmation required".into());
            MediaMatchResult {
                status: MatchStatus::Unverified,
                score: score.clamp(0, 50) as u8,
                duration_delta_ms: None,
                suggested_offset_ms: 0.0,
                timeline_compatible: false,
                warnings,
                reasons,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(name: &str, dur_ms: f64, w: u32, codec: &str) -> MediaDescriptor {
        MediaDescriptor {
            title: name.into(),
            source_kind: SourceKind::LocalFile,
            file_name: Some(format!("{name}.mkv")),
            size_bytes: Some(1_000),
            duration_ms: Some(dur_ms),
            container: Some("matroska".into()),
            video: vec![VideoStreamInfo { codec: codec.into(), width: w, height: w * 9 / 16, fps: Some(24.0), bitrate_bps: Some(4_000_000) }],
            audio: vec![AudioStreamInfo { codec: "aac".into(), channels: Some(2), bitrate_bps: Some(128_000) }],
            content_hash: None,
            fingerprint: None,
        }
    }

    #[test]
    fn identical_hash_is_exact() {
        let mut a = desc("Movie", 7_200_000.0, 1920, "h264");
        let mut b = desc("movie.1080p.other-name", 7_200_000.0, 1280, "hevc");
        a.content_hash = Some("blake3:aa".into());
        b.content_hash = Some("blake3:aa".into());
        let r = evaluate_match(&a, &b);
        assert_eq!(r.status, MatchStatus::Exact);
        assert!(r.timeline_compatible);
    }

    #[test]
    fn different_names_same_duration_different_quality_is_probable() {
        let a = desc("Inception.2010.1080p", 8_880_000.0, 1920, "h264");
        let b = desc("something_else_720p", 8_880_200.0, 1280, "hevc");
        let r = evaluate_match(&a, &b);
        assert_eq!(r.status, MatchStatus::Probable);
        assert!(r.timeline_compatible);
        assert!(r.warnings.contains(&MatchWarning::ResolutionDiffers));
        assert!(r.warnings.contains(&MatchWarning::CodecDiffers));
    }

    #[test]
    fn small_constant_delta_requires_offset_confirmation() {
        let a = desc("Movie", 8_880_000.0, 1920, "h264");
        let b = desc("Movie", 8_881_200.0, 1920, "h264");
        let r = evaluate_match(&a, &b);
        assert_eq!(r.status, MatchStatus::OffsetRequired);
        assert!(!r.timeline_compatible);
        assert!((r.suggested_offset_ms - 1_200.0).abs() < 1e-6);
    }

    #[test]
    fn extended_cut_is_detected() {
        let a = desc("Movie", 8_880_000.0, 1920, "h264");
        let b = desc("Movie EXTENDED", 9_240_000.0, 1920, "h264");
        let r = evaluate_match(&a, &b);
        assert_eq!(r.status, MatchStatus::DifferentCut);
        assert!(r.status.is_blocking());
    }

    #[test]
    fn missing_duration_needs_manual_confirmation() {
        let mut a = desc("Movie", 1000.0, 1920, "h264");
        let mut b = desc("Movie", 1000.0, 1920, "h264");
        a.duration_ms = None;
        b.duration_ms = None;
        let r = evaluate_match(&a, &b);
        assert_eq!(r.status, MatchStatus::Unverified);
        assert!(!r.timeline_compatible);
    }
}
