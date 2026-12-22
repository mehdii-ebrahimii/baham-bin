//! Serializable types shared with the Svelte frontend (camelCase JSON) and small pure helpers
//! (preferences, invite codec, UI DTOs).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use cinema_core::diagnostics::{ChartPoint, MetricsSummary};
use cinema_core::media::{MediaDescriptor, MediaMatchResult};
use cinema_core::protocol::{BufferingPolicy, ControlMode, Role};
use cinema_core::state::{BufferingInfo, PlaybackState};
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_media::mpv::{PlayerStatus, TrackInfo, VideoInfo};
use cinema_media::source::HlsVariant;
use cinema_media::source::ProbeReport;
use cinema_net::tailscale::{PingRoute, TailscaleStatus};
use cinema_net::LocalInterface;

// ---------------------------------------------------------------------------------------------
// Preferences
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    // Playback & picture (per-user, never shared with the session)
    pub volume: f64,
    pub muted: bool,
    pub rate: f64,
    pub hwdec: bool,
    pub audio_track: Option<i64>,
    pub subtitle_track: Option<i64>,
    pub subtitles_enabled: bool,
    pub sub_font: String,
    pub sub_size: i64,
    pub sub_color: String,
    pub sub_border: i64,
    pub sub_delay_ms: f64,
    pub audio_delay_ms: f64,
    pub aspect: Option<String>,
    pub zoom: String,
    // Experience
    pub countdown_sound: bool,
    pub countdown_duration_ms: u32,
    pub manual_lead_ms: f64,
    pub manual_sound: bool,
    pub ambient_mode: bool,
    pub resume_playback: bool,
    pub auto_next: bool,
    pub cinematic: bool,
    // Session defaults
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
    pub auto_approve_guests: bool,
    pub port: u16,
    pub network_countdown_ms: u32,
    // Sync tuning (advanced, diagnostics → settings)
    pub deadband_ms: f64,
    pub soft_max_ms: f64,
    pub hard_resync_ms: f64,
    pub max_rate_correction: f64,
    pub manual_offset_ms: f64,
    pub auto_hash: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            volume: 80.0,
            muted: false,
            rate: 1.0,
            hwdec: true,
            audio_track: None,
            subtitle_track: None,
            subtitles_enabled: true,
            sub_font: "Vazirmatn".into(),
            sub_size: 46,
            sub_color: "#FFFFFF".into(),
            sub_border: 2,
            sub_delay_ms: 0.0,
            audio_delay_ms: 0.0,
            aspect: None,
            zoom: "fit".into(),
            countdown_sound: true,
            countdown_duration_ms: 3_000,
            manual_lead_ms: 25_000.0,
            manual_sound: true,
            ambient_mode: false,
            resume_playback: true,
            auto_next: true,
            cinematic: true,
            control_mode: ControlMode::Shared,
            buffering_policy: BufferingPolicy::Strict,
            auto_approve_guests: false,
            port: cinema_net::DEFAULT_PORT,
            network_countdown_ms: 3_000,
            deadband_ms: 100.0,
            soft_max_ms: 700.0,
            hard_resync_ms: 1_200.0,
            max_rate_correction: 0.03,
            manual_offset_ms: 0.0,
            auto_hash: true,
        }
    }
}

impl Preferences {
    pub fn sanitize(mut self) -> Self {
        self.volume = self.volume.clamp(0.0, 100.0);
        self.rate = self.rate.clamp(0.25, 4.0);
        self.sub_size = self.sub_size.clamp(16, 120);
        self.sub_border = self.sub_border.clamp(0, 10);
        self.countdown_duration_ms = self.countdown_duration_ms.clamp(0, 10_000);
        self.manual_lead_ms = self.manual_lead_ms.clamp(5_000.0, 300_000.0);
        self.port = if self.port < 1024 { cinema_net::DEFAULT_PORT } else { self.port };
        self.network_countdown_ms = self.network_countdown_ms.clamp(0, 10_000);
        self.deadband_ms = self.deadband_ms.clamp(30.0, 400.0);
        self.soft_max_ms = self.soft_max_ms.clamp(self.deadband_ms + 100.0, 2_000.0);
        self.hard_resync_ms = self.hard_resync_ms.clamp(self.soft_max_ms + 100.0, 5_000.0);
        self.max_rate_correction = self.max_rate_correction.clamp(0.0, 0.08);
        self.manual_offset_ms = self.manual_offset_ms.clamp(-600_000.0, 600_000.0);
        self.zoom = match self.zoom.as_str() {
            "fill" | "zoom" => self.zoom,
            _ => "fit".into(),
        };
        self
    }

    pub fn drift_config(&self) -> cinema_core::sync::DriftConfig {
        let d = cinema_core::sync::DriftConfig::default();
        cinema_core::sync::DriftConfig {
            deadband_ms: self.deadband_ms,
            exit_deadband_ms: (self.deadband_ms * 0.6).min(self.deadband_ms - 10.0).max(10.0),
            soft_max_ms: self.soft_max_ms,
            hard_threshold_ms: self.hard_resync_ms,
            max_rate_correction: self.max_rate_correction,
            ..d
        }
    }

    pub fn lead_config(&self) -> cinema_core::sync::LeadConfig {
        cinema_core::sync::LeadConfig::default()
    }
}

// ---------------------------------------------------------------------------------------------
// Modes & manual sync
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Solo,
    ManualSync,
    Host,
    Guest,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ManualState {
    Idle,
    Armed,
    Missed,
    Running,
    Suspended,
    Finished,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostStartOptions {
    /// "auto" | "tailscale" | "lan" | a concrete allowed IP literal.
    pub bind_ip: Option<String>,
    pub port: Option<u16>,
    pub control_mode: Option<ControlMode>,
    pub buffering_policy: Option<BufferingPolicy>,
    pub auto_approve: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JoinOptions {
    /// Full invite code / invite text (pasted or shared by the host).
    pub invite: Option<String>,
    /// Manual fields (used when `invite` is empty). Tailscale IP / MagicDNS name / LAN IP.
    pub host: Option<String>,
    pub port: Option<u16>,
    pub session_id: Option<String>,
    pub token: Option<String>,
    pub tls: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkUi {
    pub tailscale: TailscaleStatus,
    pub interfaces: Vec<LocalInterface>,
    pub lan: Vec<LocalInterface>,
    pub tailscale_ip: Option<String>,
    pub hint: String,
}

// ---------------------------------------------------------------------------------------------
// UI snapshots
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaUi {
    /// Display-safe source (URLs are redacted: no query/token).
    pub display_source: String,
    pub source_kind: String,
    pub title: String,
    pub duration_ms: Option<f64>,
    pub loaded: bool,
    pub network: bool,
    pub seekable: bool,
    pub is_live: bool,
    pub video: VideoInfo,
    pub tracks: Vec<TrackInfo>,
    pub hls_variants: Vec<HlsVariant>,
    pub hls_bitrate: Option<String>,
    pub size_bytes: Option<u64>,
    pub fingerprint: Option<String>,
    pub content_hash: Option<String>,
    pub full_hash_state: String,
    pub descriptor: Option<MediaDescriptor>,
    pub probe: Option<ProbeReport>,
    pub from_remote_peer: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistUi {
    pub title: String,
    pub display_source: String,
    pub source_kind: String,
    pub duration_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeUi {
    pub source_key: String,
    pub title: String,
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerUi {
    pub device_id: String,
    pub name: String,
    pub role: Role,
    pub connected: bool,
    pub ready: bool,
    pub media_matched: bool,
    pub control_granted: bool,
    pub match_state: String,
    pub match_result: Option<MediaMatchResult>,
    pub offset_ms: f64,
    pub telemetry_position_ms: Option<f64>,
    pub telemetry_buffering: bool,
    pub telemetry_hwdec: Option<String>,
    pub telemetry_dropped_frames: Option<u64>,
    pub telemetry_state: Option<PlayerPhase>,
    pub estimated_position_ms: Option<f64>,
    pub drift_ms: Option<f64>,
    pub last_seen_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BarrierUi {
    pub prep_id: String,
    pub action: String,
    pub target_position_ms: f64,
    pub required: Vec<String>,
    pub ready: Vec<String>,
    pub missing: Vec<String>,
    pub deadline_host_ms: f64,
    pub is_host_ready: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CountdownUi {
    pub command_id: String,
    pub action: String,
    pub execute_at_host_ms: f64,
    pub countdown_ms: u32,
    pub remaining_ms: f64,
    pub target_position_ms: f64,
    pub by_name: Option<String>,
    pub reason: Option<String>,
    /// True when this device still has to prepare for the pending command.
    pub preparing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingGuestUi {
    pub conn_id: u64,
    pub device_id: String,
    pub device_name: String,
    pub requested_at_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRequestUi {
    pub device_id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteUi {
    pub session_id: String,
    pub host: String,
    pub port: u16,
    pub token: String,
    pub expires_at_ms: f64,
    /// Single-line invite code to copy/paste (no server lookup needed).
    pub code: String,
    pub text: String,
    pub addresses: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetUi {
    pub kind: String,
    pub bind_ip: String,
    pub port: u16,
    pub addresses: Vec<String>,
    pub relay_hint: Option<PingRoute>,
}

/// Host-transfer banner state shown in the Watch Together panel (host and guest views).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferUi {
    /// "proposed" (host waits for the target) · "committing" (target accepted) ·
    /// "incoming" (guest is asked to accept) · "preparing" (guest accepted, starting its server) ·
    /// "migrating" (guest is joining the new host)
    pub phase: String,
    pub new_host_device_id: String,
    pub new_host_name: String,
    pub new_epoch: u64,
    pub remaining_ms: Option<f64>,
    pub can_cancel: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUi {
    pub role: Role,
    pub session_id: String,
    pub epoch: u64,
    pub phase: SessionPhase,
    pub participants: Vec<PartnerUi>,
    pub partner: Option<PartnerUi>,
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
    pub state: Option<PlaybackState>,
    pub predicted_position_ms: f64,
    pub base_rate: f64,
    pub clock_offset_ms: f64,
    pub rtt_ms: f64,
    pub jitter_ms: f64,
    pub uncertainty_ms: f64,
    pub clock_calibrated: bool,
    pub drift_ms: Option<f64>,
    pub rate_correction: f64,
    pub effective_rate: f64,
    pub buffering: Option<BufferingInfo>,
    pub barrier: Option<BarrierUi>,
    pub countdown: Option<CountdownUi>,
    pub pending_guests: Vec<PendingGuestUi>,
    pub control_requests: Vec<ControlRequestUi>,
    pub invite: Option<InviteUi>,
    pub net: Option<NetUi>,
    pub connected: bool,
    pub auth_accepted: bool,
    pub pending_approval: bool,
    pub reconnect_attempt: Option<u32>,
    pub next_retry_ms: Option<u64>,
    pub host_media: Option<MediaDescriptor>,
    pub media_required: bool,
    pub match_result: Option<MediaMatchResult>,
    pub local_media_matched: Option<bool>,
    pub media_revision: u64,
    pub degraded: bool,
    pub manual_fallback_available: bool,
    pub last_error: Option<String>,
    pub status_line: Option<String>,
    pub transfer: Option<TransferUi>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualUi {
    pub state: ManualState,
    pub contract: Option<cinema_core::manual::TimeContract>,
    pub start_at_utc_ms: Option<f64>,
    pub position_ms: Option<f64>,
    pub rate: f64,
    pub remaining_ms: f64,
    pub prep_ready: bool,
    pub prep_detail: String,
    pub expected_position_ms: Option<f64>,
    pub drift_ms: Option<f64>,
    pub rate_correction: f64,
    pub suspended_reason: Option<String>,
    pub clock_jump_warning: Option<String>,
    pub late_by_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineUi {
    pub available: bool,
    pub error: Option<String>,
    pub library_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub now_ms: f64,
    pub app_version: String,
    pub device_id: String,
    pub device_name: String,
    pub mode: Mode,
    pub session_phase: SessionPhase,
    pub player_phase: PlayerPhase,
    pub engine: EngineUi,
    pub media: Option<MediaUi>,
    pub playlist: Vec<PlaylistUi>,
    pub playlist_index: usize,
    pub playlist_name: Option<String>,
    pub session: Option<SessionUi>,
    pub manual: ManualUi,
    pub prefs: Preferences,
    pub resume: Option<ResumeUi>,
    pub is_favorite: bool,
    pub fullscreen: bool,
    pub mini_player: bool,
    pub ambient_mode: bool,
    pub history_count: usize,
    pub bookmarks_count: usize,
    pub playback_state: Option<PlaybackState>,
    pub predicted_position_ms: f64,
    pub base_rate: f64,
    pub tailscale: TailscaleStatus,
    pub interfaces: Vec<LocalInterface>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerUi {
    pub status: Option<PlayerStatus>,
    pub engine_available: bool,
    pub engine_error: Option<String>,
    pub mode: Mode,
    pub target_position_ms: Option<f64>,
    pub drift_ms: Option<f64>,
    pub rate_correction: f64,
    pub expected_rate: Option<f64>,
    pub ambient_rgb: Option<[u8; 3]>,
    pub buffer_hint: String,
    pub predicted_stall: bool,
    pub partner_position_ms: Option<f64>,
    pub fullscreen: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeUi {
    pub id: u64,
    pub kind: String,
    pub code: String,
    pub message: String,
    pub at_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionUi {
    pub kind: String,
    pub from_name: Option<String>,
    pub at_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatUi {
    pub text: String,
    pub from_name: Option<String>,
    pub from_device_id: Option<String>,
    pub at_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCommand {
    pub command: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryUi {
    pub history: Vec<cinema_store::HistoryEntry>,
    pub playlists: Vec<cinema_store::Playlist>,
    pub bookmarks: Vec<cinema_store::Bookmark>,
    pub favorites: Vec<String>,
    pub sessions: Vec<cinema_store::SessionRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    pub snapshot: AppSnapshot,
    pub player: PlayerUi,
    pub library: LibraryUi,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCardResult {
    pub code: String,
    pub text: String,
    pub contract: cinema_core::manual::TimeContract,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsSnapshot {
    pub now_ms: f64,
    pub mode: Mode,
    pub session_phase: SessionPhase,
    pub player_phase: PlayerPhase,
    pub connection_status: String,
    pub route: Option<PingRoute>,
    pub peer: Option<String>,
    pub endpoint: Option<String>,
    pub rtt_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub clock_offset_ms: Option<f64>,
    pub clock_uncertainty_ms: Option<f64>,
    pub clock_samples: usize,
    pub clock_calibrated: bool,
    pub local_position_ms: f64,
    pub target_position_ms: Option<f64>,
    pub partner_positions: Vec<PartnerEstimateUi>,
    pub drift_ms: Option<f64>,
    pub rate_correction: f64,
    pub effective_rate: f64,
    pub base_rate: f64,
    pub buffered_ms: Option<f64>,
    pub buffer_hint: String,
    pub last_heartbeat_age_ms: Option<f64>,
    pub last_state_revision: Option<u64>,
    pub last_command_id: Option<String>,
    pub exactly_on_contract: Option<bool>,
    pub reconnect_attempts: u32,
    pub dropped_frames: u64,
    pub decoder_dropped_frames: u64,
    pub hwdec_requested: Option<String>,
    pub hwdec_current: Option<String>,
    pub hwdec_failed: bool,
    pub decoder_vo: Option<String>,
    pub hard_resyncs: u32,
    pub soft_adjustments: u32,
    pub metrics: MetricsSummary,
    pub drift_history: Vec<ChartPoint>,
    pub rtt_history: Vec<ChartPoint>,
    pub tailscale: TailscaleStatus,
    pub last_error: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerEstimateUi {
    pub device_id: String,
    pub name: String,
    pub position_ms: f64,
    pub drift_ms: f64,
    pub buffering: bool,
    pub buffered_ms: Option<f64>,
    pub hwdec: Option<String>,
    pub dropped_frames: u64,
}

// ---------------------------------------------------------------------------------------------
// Invite code (self-contained, no server lookup)
// ---------------------------------------------------------------------------------------------

pub const INVITE_PREFIX: &str = "BBINV1";

#[derive(Serialize, Deserialize)]
struct InvitePayload {
    v: u32,
    s: String,
    h: String,
    p: u16,
    t: String,
}

pub fn make_invite_code(session_id: &str, host: &str, port: u16, token: &str) -> String {
    let payload = InvitePayload { v: 1, s: session_id.to_string(), h: host.to_string(), p: port, t: token.to_string() };
    let json = serde_json::to_vec(&payload).unwrap_or_default();
    let b64 = URL_SAFE_NO_PAD.encode(&json);
    let sum = blake3::hash(format!("{INVITE_PREFIX}.{b64}").as_bytes()).to_hex()[..8].to_string();
    format!("{INVITE_PREFIX}.{b64}.{sum}")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ParsedInvite {
    pub session_id: String,
    pub host: String,
    pub port: u16,
    pub token: String,
}

pub fn format_invite_text(session_id: &str, host: &str, port: u16, token: &str) -> String {
    let code = make_invite_code(session_id, host, port, token);
    format!("BAHAM BIN INVITE v1\nSession: {session_id}\nHost: {host}\nPort: {port}\nToken: {token}\nCode: {code}")
}

pub fn parse_invite(input: &str) -> Result<ParsedInvite, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("دعوت‌نامه خالی است".into());
    }
    if let Some(start) = input.find(&format!("{INVITE_PREFIX}.")) {
        let rest = &input[start..];
        let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
        let token = &rest[..end];
        let mut parts = token.split('.');
        let _prefix = parts.next();
        let b64 = parts.next().ok_or("کد دعوت ناقص است")?;
        let sum = parts.next().ok_or("کد دعوت ناقص است")?;
        if parts.next().is_some() || b64.len() > 2048 || sum.len() != 8 {
            return Err("کد دعوت نامعتبر است".into());
        }
        let expected = blake3::hash(format!("{INVITE_PREFIX}.{b64}").as_bytes()).to_hex()[..8].to_string();
        if sum != expected {
            return Err("کد دعوت دست‌کاری شده یا ناقص است".into());
        }
        let json = URL_SAFE_NO_PAD.decode(b64).map_err(|_| "کد دعوت نامعتبر است")?;
        let payload: InvitePayload = serde_json::from_slice(&json).map_err(|_| "کد دعوت نامعتبر است")?;
        if payload.v != 1 {
            return Err("نسخهٔ کد دعوت پشتیبانی نمی‌شود".into());
        }
        validate_invite_fields(&payload.s, &payload.h, payload.p, &payload.t)?;
        return Ok(ParsedInvite { session_id: payload.s, host: payload.h, port: payload.p, token: payload.t });
    }
    // Human readable fields
    let mut session = None;
    let mut host = None;
    let mut port = None;
    let mut token = None;
    for line in input.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().to_string();
        match k.as_str() {
            "session" => session = Some(v),
            "host" => host = Some(v),
            "port" => port = v.parse::<u16>().ok(),
            "token" => token = Some(v),
            _ => {}
        }
    }
    let (Some(session_id), Some(host), Some(port), Some(token)) = (session, host, port, token) else {
        return Err("اطلاعات دعوت کامل نیست (Session, Host, Port, Token)".into());
    };
    validate_invite_fields(&session_id, &host, port, &token)?;
    Ok(ParsedInvite { session_id, host, port, token })
}

pub fn validate_invite_fields(session_id: &str, host: &str, port: u16, token: &str) -> Result<(), String> {
    if session_id.is_empty() || session_id.len() > 64 || !session_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("شناسهٔ نشست نامعتبر است".into());
    }
    if host.is_empty() || host.len() > 253 || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']')) {
        return Err("نشانی میزبان نامعتبر است".into());
    }
    if port == 0 {
        return Err("پورت نامعتبر است".into());
    }
    if token.len() < 16 || token.len() > 256 || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("توکن دعوت نامعتبر است".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_code_roundtrip_and_tamper_detection() {
        let code = make_invite_code("BB-ABCD-1234", "100.101.102.103", 47821, "abcdefghijklmnopqrstuvwxyz012345");
        assert!(code.starts_with("BBINV1."));
        let p = parse_invite(&code).unwrap();
        assert_eq!(p.session_id, "BB-ABCD-1234");
        assert_eq!(p.host, "100.101.102.103");
        assert_eq!(p.port, 47821);
        assert_eq!(p.token, "abcdefghijklmnopqrstuvwxyz012345");
        // Embedded in a chat message
        let p2 = parse_invite(&format!("بیا تماشا کنیم {code}")).unwrap();
        assert_eq!(p2, p);
        // Tampered
        let mut parts: Vec<String> = code.split('.').map(|s| s.to_string()).collect();
        parts[1].replace_range(2..3, "A");
        assert!(parse_invite(&parts.join(".")).is_err());
    }

    #[test]
    fn invite_text_roundtrip() {
        let text = format_invite_text("BB-ABCD-1234", "sara-pc.tail1234.ts.net", 47821, "abcdefghijklmnopqrstuvwxyz012345");
        let p = parse_invite(&text).unwrap();
        assert_eq!(p.host, "sara-pc.tail1234.ts.net");
        let without_code: String = text.lines().filter(|l| !l.starts_with("Code:")).collect::<Vec<_>>().join("\n");
        assert_eq!(parse_invite(&without_code).unwrap(), p);
        assert!(parse_invite("").is_err());
        assert!(parse_invite("hello").is_err());
        assert!(validate_invite_fields("bad session", "1.2.3.4", 80, "abcdefghijklmnopqrstuvwx").is_err());
        assert!(validate_invite_fields("BB-1", "1.2.3.4", 0, "abcdefghijklmnopqrstuvwx").is_err());
        assert!(validate_invite_fields("BB-1", "1.2.3.4", 80, "short").is_err());
    }

    #[test]
    fn preferences_sanitize_clamps_values() {
        let mut p = Preferences::default();
        p.volume = 400.0;
        p.rate = 99.0;
        p.port = 80;
        p.hard_resync_ms = 100.0;
        p.soft_max_ms = 50.0;
        let p = p.sanitize();
        assert_eq!(p.volume, 100.0);
        assert_eq!(p.rate, 4.0);
        assert_eq!(p.port, cinema_net::DEFAULT_PORT);
        assert!(p.hard_resync_ms > p.soft_max_ms);
        assert!(p.soft_max_ms > p.deadband_ms);
        // JSON roundtrip with missing fields falls back to defaults
        let partial: Preferences = serde_json::from_str(r#"{"volume": 55, "cinematic": false}"#).unwrap();
        assert_eq!(partial.volume, 55.0);
        assert!(!partial.cinematic);
        assert_eq!(partial.control_mode, ControlMode::Shared);
    }
}
