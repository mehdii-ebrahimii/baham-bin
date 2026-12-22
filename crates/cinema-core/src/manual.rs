//! Manual Time Sync: a purely contractual, offline synchronization mode.
//!
//! Two people agree on (position, start instant, rate) over any channel they like. No network
//! connection exists between the devices. The start instant is stored as a UTC timestamp and
//! the offline scheduler waits for it using the monotonic clock (see `clock`).
//!
//! The Sync Code is self-contained (no server, no resolve step) and never contains local file
//! paths, URLs or tokens.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::state::{MAX_RATE, MIN_RATE};

pub const SYNC_CODE_PREFIX: &str = "BBMS1";
pub const SYNC_CODE_VERSION: u32 = 1;
pub const DEFAULT_START_LEAD_MS: f64 = 25_000.0;
pub const MAX_TITLE_CHARS: usize = 80;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeContract {
    pub title: String,
    /// Session position at `start_at_utc_ms` (milliseconds).
    pub position_ms: f64,
    /// Contractual start instant (UTC milliseconds since Unix epoch).
    pub start_at_utc_ms: f64,
    pub rate: f64,
    pub duration_ms: Option<f64>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SyncCodeError {
    #[error("empty sync code")]
    Empty,
    #[error("not a Baham Bin sync code")]
    BadPrefix,
    #[error("unsupported sync code version")]
    UnsupportedVersion,
    #[error("malformed sync code")]
    Malformed,
    #[error("checksum mismatch")]
    ChecksumMismatch,
    #[error("invalid field: {0}")]
    InvalidField(&'static str),
}

#[derive(Serialize, Deserialize)]
struct SyncCodePayload {
    v: u32,
    n: String,
    p: f64,
    s: f64,
    r: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    d: Option<f64>,
}

fn clean_title(title: &str) -> String {
    let t: String = title.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    if t.chars().count() > MAX_TITLE_CHARS {
        t.chars().take(MAX_TITLE_CHARS).collect()
    } else {
        t.to_string()
    }
}

fn checksum_hex(data: &[u8]) -> String {
    let h = blake3::hash(data);
    h.to_hex()[..8].to_string()
}

impl TimeContract {
    pub fn new(title: impl Into<String>, position_ms: f64, start_at_utc_ms: f64, rate: f64) -> Self {
        Self { title: clean_title(&title.into()), position_ms, start_at_utc_ms, rate, duration_ms: None }
    }

    pub fn validate(&self) -> Result<(), SyncCodeError> {
        if !self.position_ms.is_finite() || !(0.0..=3_600_000_000.0).contains(&self.position_ms) {
            return Err(SyncCodeError::InvalidField("position"));
        }
        // Accept years 2000..2100 as sane UTC timestamps.
        if !self.start_at_utc_ms.is_finite() || !(946_684_800_000.0..=4_102_444_800_000.0).contains(&self.start_at_utc_ms) {
            return Err(SyncCodeError::InvalidField("start"));
        }
        if !self.rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&self.rate) {
            return Err(SyncCodeError::InvalidField("rate"));
        }
        if let Some(d) = self.duration_ms {
            if !d.is_finite() || d <= 0.0 {
                return Err(SyncCodeError::InvalidField("duration"));
            }
        }
        Ok(())
    }

    /// Self-contained code: `BBMS1.<base64url(json)>.<checksum8>`.
    pub fn to_sync_code(&self) -> Result<String, SyncCodeError> {
        self.validate()?;
        let payload = SyncCodePayload {
            v: SYNC_CODE_VERSION,
            n: clean_title(&self.title),
            p: self.position_ms.round(),
            s: self.start_at_utc_ms.round(),
            r: (self.rate * 1000.0).round() / 1000.0,
            d: self.duration_ms.map(|d| d.round()),
        };
        let json = serde_json::to_vec(&payload).map_err(|_| SyncCodeError::Malformed)?;
        let b64 = URL_SAFE_NO_PAD.encode(&json);
        let sum = checksum_hex(format!("{SYNC_CODE_PREFIX}.{b64}").as_bytes());
        Ok(format!("{SYNC_CODE_PREFIX}.{b64}.{sum}"))
    }

    pub fn from_sync_code(input: &str) -> Result<Self, SyncCodeError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(SyncCodeError::Empty);
        }
        // Allow the code to be pasted inside a longer message: find a BBMS1. token.
        let token = extract_sync_code_token(input).ok_or(SyncCodeError::BadPrefix)?;
        let mut parts = token.split('.');
        let prefix = parts.next().ok_or(SyncCodeError::BadPrefix)?;
        let b64 = parts.next().ok_or(SyncCodeError::Malformed)?;
        let sum = parts.next().ok_or(SyncCodeError::Malformed)?;
        if parts.next().is_some() {
            return Err(SyncCodeError::Malformed);
        }
        if prefix != SYNC_CODE_PREFIX {
            return Err(SyncCodeError::BadPrefix);
        }
        if b64.len() > 1024 || sum.len() != 8 {
            return Err(SyncCodeError::Malformed);
        }
        let expected = checksum_hex(format!("{SYNC_CODE_PREFIX}.{b64}").as_bytes());
        if !crate::security::constant_time_eq(sum.as_bytes(), expected.as_bytes()) {
            return Err(SyncCodeError::ChecksumMismatch);
        }
        let json = URL_SAFE_NO_PAD.decode(b64).map_err(|_| SyncCodeError::Malformed)?;
        let payload: SyncCodePayload = serde_json::from_slice(&json).map_err(|_| SyncCodeError::Malformed)?;
        if payload.v != SYNC_CODE_VERSION {
            return Err(SyncCodeError::UnsupportedVersion);
        }
        let contract = TimeContract {
            title: clean_title(&payload.n),
            position_ms: payload.p,
            start_at_utc_ms: payload.s,
            rate: payload.r,
            duration_ms: payload.d,
        };
        contract.validate()?;
        Ok(contract)
    }

    /// Human readable sync card text (still self-contained: includes the Sync Code).
    pub fn to_sync_text(&self) -> Result<String, SyncCodeError> {
        let code = self.to_sync_code()?;
        Ok(format!(
            "BAHAM BIN SYNC v1\nTitle: {}\nPosition: {}\nStart (UTC): {}\nRate: {:.3}x\nCode: {}",
            clean_title(&self.title),
            format_timecode(self.position_ms),
            format_utc_iso(self.start_at_utc_ms),
            self.rate,
            code
        ))
    }

    /// Parse either a bare Sync Code or a full Sync Card text pasted by the user.
    pub fn parse(input: &str) -> Result<Self, SyncCodeError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(SyncCodeError::Empty);
        }
        // A Sync Code anywhere in the text is authoritative.
        if extract_sync_code_token(input).is_some() {
            return Self::from_sync_code(input);
        }
        // Otherwise parse the human readable fields.
        let mut title = String::new();
        let mut position = None;
        let mut start = None;
        let mut rate = 1.0f64;
        let mut duration = None;
        let mut saw_field = false;
        for line in input.lines() {
            let line = line.trim();
            let Some((key, value)) = line.split_once(':') else { continue };
            let key_l = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key_l.as_str() {
                "title" => {
                    title = clean_title(value);
                    saw_field = true;
                }
                "position" => {
                    position = Some(parse_timecode(value).ok_or(SyncCodeError::InvalidField("position"))?);
                    saw_field = true;
                }
                "start (utc)" | "start" => {
                    start = Some(parse_utc_iso(value).ok_or(SyncCodeError::InvalidField("start"))?);
                    saw_field = true;
                }
                "rate" => {
                    let v = value.trim_end_matches(['x', 'X']).trim();
                    rate = v.parse::<f64>().map_err(|_| SyncCodeError::InvalidField("rate"))?;
                    saw_field = true;
                }
                "duration" => {
                    duration = Some(parse_timecode(value).ok_or(SyncCodeError::InvalidField("duration"))?);
                }
                _ => {}
            }
        }
        if !saw_field {
            return Err(SyncCodeError::Malformed);
        }
        let contract = TimeContract {
            title,
            position_ms: position.ok_or(SyncCodeError::InvalidField("position"))?,
            start_at_utc_ms: start.ok_or(SyncCodeError::InvalidField("start"))?,
            rate,
            duration_ms: duration,
        };
        contract.validate()?;
        Ok(contract)
    }

    /// Suggested start time for a sync card created "now": 20–30 s ahead (default 25 s).
    pub fn suggested_start(now_utc_ms: f64) -> f64 {
        now_utc_ms + DEFAULT_START_LEAD_MS
    }
}

fn extract_sync_code_token(input: &str) -> Option<&str> {
    let start = input.find(&format!("{SYNC_CODE_PREFIX}."))?;
    let rest = &input[start..];
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Contractual timeline used by the offline scheduler / offline timeline correction.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineTimeline {
    pub initial_position_ms: f64,
    pub start_at_utc_ms: f64,
    pub rate: f64,
    pub duration_ms: Option<f64>,
}

impl OfflineTimeline {
    pub fn from_contract(c: &TimeContract) -> Self {
        Self { initial_position_ms: c.position_ms, start_at_utc_ms: c.start_at_utc_ms, rate: c.rate, duration_ms: c.duration_ms }
    }

    pub fn is_started(&self, now_utc_ms: f64) -> bool {
        now_utc_ms >= self.start_at_utc_ms
    }

    pub fn remaining_ms(&self, now_utc_ms: f64) -> f64 {
        (self.start_at_utc_ms - now_utc_ms).max(0.0)
    }

    /// Expected position of the contractual timeline at `now_utc_ms`.
    /// Before the start instant the player must be parked at the initial position.
    pub fn expected_position(&self, now_utc_ms: f64) -> f64 {
        let elapsed = (now_utc_ms - self.start_at_utc_ms).max(0.0);
        let pos = self.initial_position_ms + elapsed * self.rate;
        match self.duration_ms {
            Some(d) if d.is_finite() && d > 0.0 => pos.clamp(0.0, d),
            _ => pos.max(0.0),
        }
    }

    /// How late a device is if it starts "now" (used when a user wants to join a passed start).
    pub fn late_by_ms(&self, now_utc_ms: f64) -> f64 {
        (now_utc_ms - self.start_at_utc_ms).max(0.0)
    }
}

// ---------------------------------------------------------------------------------------------
// UTC / timecode helpers (no chrono dependency; pure integer civil-date math).
// ---------------------------------------------------------------------------------------------

/// Days since 1970-01-01 from a proleptic Gregorian civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as i64;
    let mp = ((m + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date from days since 1970-01-01 → (year, month 1..12, day 1..31).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Format UTC milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn format_utc_iso(utc_ms: f64) -> String {
    let total = utc_ms.floor() as i64;
    let ms = total.rem_euclid(1000);
    let secs = total.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    let (h, mi, s) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
}

/// Parse `YYYY-MM-DDTHH:MM:SS(.mmm)?Z` (also accepts a space instead of `T` or a `+00:00` suffix).
pub fn parse_utc_iso(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s.strip_suffix('Z').or_else(|| s.strip_suffix("+00:00")).or_else(|| s.strip_suffix("+0000"))?;
    let (date, time) = s.split_once(['T', ' '])?;
    let mut dp = date.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    let mo: u32 = dp.next()?.parse().ok()?;
    let d: u32 = dp.next()?.parse().ok()?;
    if dp.next().is_some() || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut tp = time.split(':');
    let h: i64 = tp.next()?.parse().ok()?;
    let mi: i64 = tp.next()?.parse().ok()?;
    let sec_part = tp.next()?;
    if tp.next().is_some() || !(0..=23).contains(&h) || !(0..=59).contains(&mi) {
        return None;
    }
    let (sec, frac) = match sec_part.split_once('.') {
        Some((a, b)) => {
            if b.is_empty() || !b.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let mut fb = b.to_string();
            while fb.len() < 3 {
                fb.push('0');
            }
            fb.truncate(3);
            (a.parse::<i64>().ok()?, fb.parse::<i64>().ok()?)
        }
        None => (sec_part.parse::<i64>().ok()?, 0),
    };
    if !(0..=60).contains(&sec) {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    Some((days * 86_400 + h * 3600 + mi * 60 + sec) as f64 * 1000.0 + frac as f64)
}

/// `HH:MM:SS.mmm` (hours may exceed 24 for long content).
pub fn format_timecode(ms: f64) -> String {
    let ms = ms.max(0.0);
    let total_ms = ms.round() as i64;
    let millis = total_ms.rem_euclid(1000);
    let total_secs = total_ms.div_euclid(1000);
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}.{millis:03}")
}

/// `HH:MM:SS` or `MM:SS` (for countdown displays).
pub fn format_hms(ms: f64) -> String {
    let total_secs = (ms.max(0.0) / 1000.0).floor() as i64;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Parse `HH:MM:SS.mmm`, `MM:SS.mmm` or `SS.mmm`.
pub fn parse_timecode(input: &str) -> Option<f64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut seconds = 0.0f64;
    for (i, part) in parts.iter().enumerate() {
        let v: f64 = part.trim().parse().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        let is_last = i == parts.len() - 1;
        if !is_last && v.fract() != 0.0 {
            return None;
        }
        seconds = seconds * 60.0 + v;
    }
    Some(seconds * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> TimeContract {
        TimeContract::new("فیلم آزمایشی", 1_475_320.0, 1_797_806_745_000.0, 1.0)
    }

    #[test]
    fn sync_code_roundtrip() {
        let c = contract();
        let code = c.to_sync_code().unwrap();
        assert!(code.starts_with("BBMS1."));
        let back = TimeContract::from_sync_code(&code).unwrap();
        assert_eq!(back.title, c.title);
        assert!((back.position_ms - c.position_ms).abs() < 1.0);
        assert!((back.start_at_utc_ms - c.start_at_utc_ms).abs() < 1.0);
        assert!((back.rate - c.rate).abs() < 1e-9);
    }

    #[test]
    fn tampered_code_is_rejected() {
        let code = contract().to_sync_code().unwrap();
        let mut parts: Vec<String> = code.split('.').map(|s| s.to_string()).collect();
        // Flip one character of the payload.
        let mut b = parts[1].clone().into_bytes();
        b[3] = if b[3] == b'A' { b'B' } else { b'A' };
        parts[1] = String::from_utf8(b).unwrap();
        let tampered = parts.join(".");
        assert_eq!(TimeContract::from_sync_code(&tampered), Err(SyncCodeError::ChecksumMismatch));
        assert_eq!(TimeContract::from_sync_code("hello world"), Err(SyncCodeError::BadPrefix));
        assert_eq!(TimeContract::from_sync_code("BBMS1.abc.12345678"), Err(SyncCodeError::ChecksumMismatch));
        // Valid checksum over a non-base64 payload → Malformed.
        let bad = format!("BBMS1.@@@.{}", &blake3::hash(b"BBMS1.@@@").to_hex()[..8]);
        assert_eq!(TimeContract::from_sync_code(&bad), Err(SyncCodeError::Malformed));
    }

    #[test]
    fn code_never_contains_paths_or_urls() {
        let c = TimeContract::new("secret-movie", 1000.0, 1_797_806_745_000.0, 1.0);
        let code = c.to_sync_code().unwrap();
        let json = URL_SAFE_NO_PAD.decode(code.split('.').nth(1).unwrap()).unwrap();
        let text = String::from_utf8(json).unwrap();
        assert!(!text.contains("http"));
        assert!(!text.contains("/home"));
        assert!(!text.contains("://"));
        // Only the compact contract fields are present.
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let obj = parsed.as_object().unwrap();
        for k in obj.keys() {
            assert!(matches!(k.as_str(), "v" | "n" | "p" | "s" | "r" | "d"), "unexpected key {k}");
        }
    }

    #[test]
    fn sync_text_roundtrip_and_parse() {
        let c = contract();
        let text = c.to_sync_text().unwrap();
        assert!(text.contains("Start (UTC): 2026-12-20T"));
        let back = TimeContract::parse(&text).unwrap();
        assert_eq!(back.title, c.title);
        // Parsing human-readable fields without the code line also works.
        let no_code: String = text.lines().filter(|l| !l.starts_with("Code:")).collect::<Vec<_>>().join("\n");
        let back2 = TimeContract::parse(&no_code).unwrap();
        assert!((back2.position_ms - 1_475_320.0).abs() < 1e-6);
        assert!((back2.start_at_utc_ms - c.start_at_utc_ms).abs() < 1e-6);
    }

    #[test]
    fn code_extracted_from_surrounding_chat_text() {
        let code = contract().to_sync_code().unwrap();
        let msg = format!("بیا فیلم را با هم ببینیم! {code} زود باش");
        let back = TimeContract::parse(&msg).unwrap();
        assert_eq!(back.title, "فیلم آزمایشی");
    }

    #[test]
    fn invalid_contracts_are_rejected() {
        assert!(TimeContract::new("x", -5.0, 1_797_806_745_000.0, 1.0).validate().is_err());
        assert!(TimeContract::new("x", 0.0, 1_797_806_745_000.0, 10.0).validate().is_err());
        assert!(TimeContract::new("x", 0.0, 12.0, 1.0).validate().is_err());
    }

    #[test]
    fn utc_format_parse_roundtrip_including_midnight() {
        // 2026-12-20T23:59:59.250Z
        let ms = parse_utc_iso("2026-12-20T23:59:59.250Z").unwrap();
        assert_eq!(format_utc_iso(ms), "2026-12-20T23:59:59.250Z");
        assert_eq!(format_utc_iso(ms + 1000.0), "2026-12-21T00:00:00.250Z");
        assert_eq!(format_utc_iso(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(parse_utc_iso("2026-12-20 10:00:00Z"), parse_utc_iso("2026-12-20T10:00:00.000Z"));
        assert_eq!(parse_utc_iso("2026-13-40T10:00:00Z"), None);
    }

    #[test]
    fn timecode_helpers() {
        assert_eq!(format_timecode(1_475_320.0), "00:24:35.320");
        assert_eq!(parse_timecode("00:24:35.320"), Some(1_475_320.0));
        assert_eq!(parse_timecode("24:35.5"), Some(1_475_500.0));
        assert_eq!(parse_timecode("12.25"), Some(12_250.0));
        assert_eq!(parse_timecode("abc"), None);
        assert_eq!(format_hms(65_000.0), "01:05");
        assert_eq!(format_hms(3_665_000.0), "1:01:05");
    }

    #[test]
    fn offline_timeline_before_and_after_start() {
        let c = TimeContract::new("M", 1_475_320.0, 100_000.0, 1.0);
        let tl = OfflineTimeline::from_contract(&c);
        assert!(!tl.is_started(90_000.0));
        assert_eq!(tl.expected_position(90_000.0), 1_475_320.0);
        assert_eq!(tl.remaining_ms(90_000.0), 10_000.0);
        assert_eq!(tl.expected_position(100_000.0), 1_475_320.0);
        assert!((tl.expected_position(105_000.0) - 1_480_320.0).abs() < 1e-6);
        assert_eq!(tl.late_by_ms(105_000.0), 5_000.0);
        // 1.5x rate
        let c2 = TimeContract::new("M", 0.0, 100_000.0, 1.5);
        let tl2 = OfflineTimeline::from_contract(&c2);
        assert!((tl2.expected_position(102_000.0) - 3_000.0).abs() < 1e-6);
    }
}
