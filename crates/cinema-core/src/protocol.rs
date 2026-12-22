//! Versioned, transport-independent sync protocol.
//!
//! Every websocket frame is a JSON `Envelope` carrying a protocol version, a unique message
//! id, optional session/epoch/sequence metadata and a typed `Message` payload. The protocol
//! knows nothing about the transport (WebSocket / in-memory channel / tests).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ids::generate_message_id;
use crate::media::{MediaDescriptor, MediaMatchResult};
use crate::state::{PlaybackState, ScheduledCommand};
use crate::statemachine::PlayerPhase;

pub const PROTOCOL_VERSION: u32 = 1;
/// Hard cap for a single encoded message. Larger frames are rejected before parsing.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;
pub const MAX_ID_LEN: usize = 96;
pub const MAX_TOKEN_LEN: usize = 256;
pub const MAX_NAME_LEN: usize = 64;
pub const MAX_TEXT_LEN: usize = 512;
/// Maximum number of Unicode scalar values accepted in a chat message.
pub const MAX_CHAT_CHARS: usize = 500;
pub const MAX_REASONS: usize = 16;
pub const MAX_WARNINGS: usize = 16;
pub const WS_PATH: &str = "/ws";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    Guest,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    /// Only the host may change playback.
    HostOnly,
    /// Every guest may submit play/pause/seek/rate intents; the host authority orders them.
    Shared,
    /// Guests must be granted control by the host before their playback intents apply.
    RequestControl,
    /// Guests can only watch and send reactions.
    GuestViewOnly,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BufferingPolicy {
    /// One device buffering pauses the whole session and resumes through a ready barrier.
    Strict,
    /// Other devices keep playing; the stalled device catches up to the session timeline.
    Independent,
}

impl Default for ControlMode {
    fn default() -> Self {
        ControlMode::Shared
    }
}

impl Default for BufferingPolicy {
    fn default() -> Self {
        BufferingPolicy::Strict
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub protocol_version: u32,
    pub device_id: String,
    pub device_name: String,
    pub app_version: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JoinRequest {
    pub session_id: String,
    pub token: String,
    pub device_id: String,
    pub device_name: String,
}

/// Re-authentication after a dropped connection (uses the same per-guest token).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthRequest {
    pub session_id: String,
    pub token: String,
    pub device_id: String,
    pub last_state_revision: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AuthResult {
    pub accepted: bool,
    /// True while the host is waiting for a human to approve the guest.
    pub pending: bool,
    pub reason: Option<String>,
    pub role: Option<Role>,
    pub session_id: String,
    pub epoch: u64,
    pub host_device_id: String,
    pub host_name: String,
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
    pub state: Option<PlaybackState>,
    pub media: Option<MediaDescriptor>,
    pub participants: Vec<Participant>,
    pub server_time_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LeaveNotice {
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: String,
    pub epoch: u64,
    pub host: Participant,
    pub participants: Vec<Participant>,
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
    pub media: Option<MediaDescriptor>,
    pub state: PlaybackState,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfoMsg {
    pub media: MediaDescriptor,
    pub revision: u64,
    /// True when sent by the host (session media), false when a guest reports its local media.
    pub from_host: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaMatchMsg {
    pub revision: u64,
    pub result: MediaMatchResult,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClockSyncRequest {
    /// Client monotonic time at send (ms).
    pub t0: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClockSyncResponse {
    /// Echo of the client's send timestamp.
    pub t0: f64,
    /// Host time at receive.
    pub t1: f64,
    /// Host time at send.
    pub t2: f64,
    /// Id of the request message being answered (for correlation).
    pub request_id_len: u8,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrepareAction {
    StartPlayback,
    Resume,
    Seek,
    RateChange,
    Hold,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrepareRequest {
    pub prep_id: String,
    pub media_revision: u64,
    pub action: PrepareAction,
    pub target_position_ms: f64,
    pub base_rate: f64,
    /// Host time by which the device should have reported READY.
    pub deadline_host_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrepareMsg {
    pub prep: PrepareRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReadyMsg {
    pub prep_id: String,
    pub media_revision: u64,
    pub position_ms: f64,
    pub buffered_ms: Option<f64>,
    /// False means "not ready" (same as NOT_READY, kept for symmetry).
    pub ready: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotReadyMsg {
    pub prep_id: String,
    pub media_revision: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledCommandMsg {
    pub command: ScheduledCommand,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BufferingNotice {
    pub media_revision: u64,
    pub position_ms: f64,
    pub buffered_ms: Option<f64>,
    pub seq: u64,
    /// For BUFFERING_ENDED: true when the device has enough buffer and is ready to resume.
    #[serde(default)]
    pub ready: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryMsg {
    pub position_ms: f64,
    pub playback_rate: f64,
    /// Guest's estimate of host time when this telemetry was produced.
    pub sent_at_host_ms: f64,
    pub buffered_ms: Option<f64>,
    pub buffering: bool,
    pub dropped_frames: u64,
    pub hwdec: String,
    pub player_state: PlayerPhase,
    pub media_revision: u64,
    pub last_command_id: Option<String>,
    pub last_seq: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PartnerTelemetry {
    pub position_ms: f64,
    pub playback_rate: f64,
    pub sent_at_host_ms: f64,
    pub buffered_ms: Option<f64>,
    pub buffering: bool,
    pub dropped_frames: u64,
    pub hwdec: String,
    pub player_state: PlayerPhase,
    pub media_revision: u64,
    pub last_command_id: Option<String>,
    pub last_seq: u64,
    /// Host time at which this telemetry was received.
    pub received_host_ms: f64,
}

impl PartnerTelemetry {
    /// Estimate the partner's position at `host_now_ms`.
    pub fn estimated_position(&self, host_now_ms: f64) -> f64 {
        if self.player_state == PlayerPhase::Playing && self.playback_rate > 0.0 {
            let elapsed = (host_now_ms - self.sent_at_host_ms).clamp(-1_000.0, 5_000.0);
            (self.position_ms + elapsed * self.playback_rate).max(0.0)
        } else {
            self.position_ms
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StateSnapshot {
    pub state: PlaybackState,
    pub host_time_ms: f64,
    pub acked_command_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AckStatus {
    Ok,
    Duplicate,
    Stale,
    Rejected,
    Unauthorized,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AckMsg {
    pub ack_id: String,
    pub seq_acked: Option<u64>,
    pub status: AckStatus,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatMsg {
    pub sent_at_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CancelMsg {
    pub target_command_id: Option<String>,
    pub prep_id: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResyncRequest {
    pub media_revision: u64,
    pub current_position_ms: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    pub fatal: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionEndMsg {
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostTransferPhase {
    Propose,
    Accept,
    Commit,
    Abort,
}

/// Handoff details the *new* host sends back with `HostTransferPhase::Accept` (its own embedded
/// server's self-contained invite code) and that the old host relays to every guest with
/// `HostTransferPhase::Commit`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostHandoff {
    /// Self-contained `BBINV1…` invite code of the new host's embedded server.
    pub invite_code: String,
    /// Display name of the new host device.
    pub host_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostTransferMsg {
    pub phase: HostTransferPhase,
    pub new_epoch: u64,
    pub new_host_device_id: String,
    pub state: Option<PlaybackState>,
    /// Accept / Commit: how to reach the new host's server. None for Propose / Abort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HostHandoff>,
    /// Abort: why the transfer was cancelled (`declined`, `timeout`, `prepare_failed`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReactionMsg {
    pub kind: String,
    pub position_ms: f64,
    pub from_name: Option<String>,
}

/// Chat message relayed by the host authority to every session participant. Plain text only;
/// the sender's identity is always filled in by the authority, never trusted from the wire.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatMsg {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device_id: Option<String>,
}

/// User intent, separate from player events and authoritative commands.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "intent", rename_all = "snake_case")]
pub enum UserIntent {
    Play,
    Pause,
    TogglePlay,
    Seek { position_ms: f64 },
    SeekBy { delta_ms: f64 },
    SetRate { rate: f64 },
    RequestControl,
    ReleaseControl,
    Reaction { kind: String },
    Chat { text: String },
    ReadyToResume,
    Intermission,
}

impl UserIntent {
    /// Whether applying this intent changes playback state (and therefore needs permission).
    pub fn affects_playback(&self) -> bool {
        matches!(
            self,
            UserIntent::Play
                | UserIntent::Pause
                | UserIntent::TogglePlay
                | UserIntent::Seek { .. }
                | UserIntent::SeekBy { .. }
                | UserIntent::SetRate { .. }
                | UserIntent::Intermission
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UserIntentMsg {
    pub intent: UserIntent,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Participant {
    pub device_id: String,
    pub name: String,
    pub role: Role,
    pub connected: bool,
    pub ready: bool,
    pub control_granted: bool,
    /// Latest match status reported for this participant's local media.
    pub media_matched: bool,
    pub joined_host_ms: f64,
    pub last_seen_host_ms: f64,
    pub telemetry: Option<PartnerTelemetry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Message {
    Hello(Hello),
    Join(JoinRequest),
    Auth(AuthRequest),
    AuthResult(AuthResult),
    Leave(LeaveNotice),
    SessionInfo(SessionInfo),
    MediaInfo(MediaInfoMsg),
    MediaMatch(MediaMatchMsg),
    ClockSyncRequest(ClockSyncRequest),
    ClockSyncResponse(ClockSyncResponse),
    UserIntent(UserIntentMsg),
    Prepare(PrepareMsg),
    Ready(ReadyMsg),
    NotReady(NotReadyMsg),
    SchedulePlay(ScheduledCommandMsg),
    SchedulePause(ScheduledCommandMsg),
    Seek(ScheduledCommandMsg),
    RateChange(ScheduledCommandMsg),
    BufferingStarted(BufferingNotice),
    BufferingEnded(BufferingNotice),
    StateSnapshot(StateSnapshot),
    Telemetry(TelemetryMsg),
    Heartbeat(HeartbeatMsg),
    Ack(AckMsg),
    Cancel(CancelMsg),
    ResyncRequest(ResyncRequest),
    Error(ProtocolError),
    SessionEnd(SessionEndMsg),
    HostTransfer(HostTransferMsg),
    Reaction(ReactionMsg),
    Chat(ChatMsg),
}

impl Message {
    /// Short type name matching the wire tag (useful for logs that must not leak payloads).
    pub fn kind(&self) -> &'static str {
        match self {
            Message::Hello(_) => "HELLO",
            Message::Join(_) => "JOIN",
            Message::Auth(_) => "AUTH",
            Message::AuthResult(_) => "AUTH_RESULT",
            Message::Leave(_) => "LEAVE",
            Message::SessionInfo(_) => "SESSION_INFO",
            Message::MediaInfo(_) => "MEDIA_INFO",
            Message::MediaMatch(_) => "MEDIA_MATCH",
            Message::ClockSyncRequest(_) => "CLOCK_SYNC_REQUEST",
            Message::ClockSyncResponse(_) => "CLOCK_SYNC_RESPONSE",
            Message::UserIntent(_) => "USER_INTENT",
            Message::Prepare(_) => "PREPARE",
            Message::Ready(_) => "READY",
            Message::NotReady(_) => "NOT_READY",
            Message::SchedulePlay(_) => "SCHEDULE_PLAY",
            Message::SchedulePause(_) => "SCHEDULE_PAUSE",
            Message::Seek(_) => "SEEK",
            Message::RateChange(_) => "RATE_CHANGE",
            Message::BufferingStarted(_) => "BUFFERING_STARTED",
            Message::BufferingEnded(_) => "BUFFERING_ENDED",
            Message::StateSnapshot(_) => "STATE_SNAPSHOT",
            Message::Telemetry(_) => "TELEMETRY",
            Message::Heartbeat(_) => "HEARTBEAT",
            Message::Ack(_) => "ACK",
            Message::Cancel(_) => "CANCEL",
            Message::ResyncRequest(_) => "RESYNC_REQUEST",
            Message::Error(_) => "ERROR",
            Message::SessionEnd(_) => "SESSION_END",
            Message::HostTransfer(_) => "HOST_TRANSFER",
            Message::Reaction(_) => "REACTION",
            Message::Chat(_) => "CHAT",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub v: u32,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub payload: Message,
}

#[derive(Debug, Error, PartialEq)]
pub enum ProtocolViolation {
    #[error("message too large: {0} bytes")]
    TooLarge(usize),
    #[error("malformed message: {0}")]
    Malformed(String),
    #[error("unsupported protocol version {0}")]
    UnsupportedVersion(u32),
    #[error("invalid field: {0}")]
    InvalidField(&'static str),
}

impl Envelope {
    pub fn new(payload: Message) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id: generate_message_id(),
            session_id: None,
            epoch: None,
            seq: None,
            reply_to: None,
            payload,
        }
    }

    pub fn with_session(mut self, session_id: &str, epoch: u64) -> Self {
        self.session_id = Some(session_id.to_string());
        self.epoch = Some(epoch);
        self
    }

    pub fn with_seq(mut self, seq: u64) -> Self {
        self.seq = Some(seq);
        self
    }

    pub fn encode(&self) -> Result<Vec<u8>, ProtocolViolation> {
        let bytes = serde_json::to_vec(self).map_err(|e| ProtocolViolation::Malformed(e.to_string()))?;
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(ProtocolViolation::TooLarge(bytes.len()));
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolViolation> {
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(ProtocolViolation::TooLarge(bytes.len()));
        }
        let env: Envelope = serde_json::from_slice(bytes).map_err(|e| ProtocolViolation::Malformed(e.to_string()))?;
        env.validate()?;
        Ok(env)
    }

    /// Structural validation applied to every incoming message before any state change.
    pub fn validate(&self) -> Result<(), ProtocolViolation> {
        if self.v != PROTOCOL_VERSION {
            return Err(ProtocolViolation::UnsupportedVersion(self.v));
        }
        check_id(&self.id, "envelope.id")?;
        if let Some(s) = &self.session_id {
            check_len(s, 1, MAX_ID_LEN, "session_id")?;
        }
        if let Some(r) = &self.reply_to {
            check_id(r, "reply_to")?;
        }
        match &self.payload {
            Message::Hello(h) => {
                check_len(&h.device_id, 1, MAX_ID_LEN, "device_id")?;
                check_len(&h.device_name, 1, MAX_NAME_LEN, "device_name")?;
                check_len(&h.app_version, 1, 32, "app_version")?;
                if h.capabilities.len() > 16 {
                    return Err(ProtocolViolation::InvalidField("capabilities"));
                }
                for c in &h.capabilities {
                    check_len(c, 1, 32, "capability")?;
                }
            }
            Message::Join(j) => {
                check_len(&j.session_id, 1, MAX_ID_LEN, "session_id")?;
                check_secret(&j.token)?;
                check_len(&j.device_id, 1, MAX_ID_LEN, "device_id")?;
                check_len(&j.device_name, 1, MAX_NAME_LEN, "device_name")?;
            }
            Message::Auth(a) => {
                check_len(&a.session_id, 1, MAX_ID_LEN, "session_id")?;
                check_secret(&a.token)?;
                check_len(&a.device_id, 1, MAX_ID_LEN, "device_id")?;
            }
            Message::AuthResult(a) => {
                check_len(&a.session_id, 1, MAX_ID_LEN, "session_id")?;
                check_opt_len(a.reason.as_deref(), MAX_TEXT_LEN, "reason")?;
                // Rejected auth results (unknown/expired token) carry no host identity.
                if a.accepted || a.pending {
                    check_len(&a.host_device_id, 1, MAX_ID_LEN, "host_device_id")?;
                    check_len(&a.host_name, 1, MAX_NAME_LEN, "host_name")?;
                } else {
                    check_len(&a.host_device_id, 0, MAX_ID_LEN, "host_device_id")?;
                    check_len(&a.host_name, 0, MAX_NAME_LEN, "host_name")?;
                }
                if a.participants.len() > 32 {
                    return Err(ProtocolViolation::InvalidField("participants"));
                }
                if let Some(m) = &a.media {
                    validate_media(m)?;
                }
            }
            Message::Leave(l) => check_opt_len(l.reason.as_deref(), MAX_TEXT_LEN, "reason")?,
            Message::SessionInfo(s) => {
                check_len(&s.session_id, 1, MAX_ID_LEN, "session_id")?;
                if s.participants.len() > 32 {
                    return Err(ProtocolViolation::InvalidField("participants"));
                }
                if let Some(m) = &s.media {
                    validate_media(m)?;
                }
            }
            Message::MediaInfo(m) => validate_media(&m.media)?,
            Message::MediaMatch(m) => {
                if m.result.reasons.len() > MAX_REASONS || m.result.warnings.len() > MAX_WARNINGS {
                    return Err(ProtocolViolation::InvalidField("match_result"));
                }
                for r in &m.result.reasons {
                    check_len(r, 1, MAX_TEXT_LEN, "reason")?;
                }
                if !m.result.suggested_offset_ms.is_finite() || m.result.suggested_offset_ms.abs() > 86_400_000.0 {
                    return Err(ProtocolViolation::InvalidField("suggested_offset_ms"));
                }
            }
            Message::ClockSyncRequest(c) => check_time(c.t0, "t0")?,
            Message::ClockSyncResponse(c) => {
                check_time(c.t0, "t0")?;
                check_time(c.t1, "t1")?;
                check_time(c.t2, "t2")?;
            }
            Message::UserIntent(u) => validate_intent(&u.intent)?,
            Message::Prepare(p) => {
                check_id(&p.prep.prep_id, "prep_id")?;
                check_position(p.prep.target_position_ms)?;
                check_rate(p.prep.base_rate)?;
                check_time(p.prep.deadline_host_ms, "deadline")?;
            }
            Message::Ready(r) => {
                check_id(&r.prep_id, "prep_id")?;
                check_position(r.position_ms)?;
                if let Some(b) = r.buffered_ms {
                    if !b.is_finite() || b < 0.0 {
                        return Err(ProtocolViolation::InvalidField("buffered_ms"));
                    }
                }
            }
            Message::NotReady(n) => {
                check_id(&n.prep_id, "prep_id")?;
                check_len(&n.reason, 1, MAX_TEXT_LEN, "reason")?;
            }
            Message::SchedulePlay(m) | Message::SchedulePause(m) | Message::Seek(m) | Message::RateChange(m) => {
                validate_command(&m.command)?;
            }
            Message::BufferingStarted(b) | Message::BufferingEnded(b) => check_position(b.position_ms)?,
            Message::StateSnapshot(s) => {
                check_position(s.state.current.position_ms)?;
                check_rate(s.state.current.rate)?;
                check_time(s.state.current.start_host_ms, "start_host_ms")?;
                if let Some(c) = &s.state.scheduled {
                    validate_command(c)?;
                }
            }
            Message::Telemetry(t) => {
                check_position(t.position_ms)?;
                check_rate(t.playback_rate)?;
                check_time(t.sent_at_host_ms, "sent_at_host_ms")?;
                check_len(&t.hwdec, 0, 32, "hwdec")?;
            }
            Message::Heartbeat(h) => check_time(h.sent_at_ms, "sent_at_ms")?,
            Message::Ack(a) => {
                check_id(&a.ack_id, "ack_id")?;
                check_opt_len(a.detail.as_deref(), MAX_TEXT_LEN, "detail")?;
            }
            Message::Cancel(c) => {
                if let Some(id) = &c.target_command_id {
                    check_id(id, "target_command_id")?;
                }
                if let Some(id) = &c.prep_id {
                    check_id(id, "prep_id")?;
                }
                check_len(&c.reason, 1, MAX_TEXT_LEN, "reason")?;
            }
            Message::ResyncRequest(r) => {
                check_position(r.current_position_ms)?;
                check_len(&r.reason, 1, MAX_TEXT_LEN, "reason")?;
            }
            Message::Error(e) => {
                check_len(&e.code, 1, 48, "code")?;
                check_len(&e.message, 0, MAX_TEXT_LEN, "message")?;
            }
            Message::SessionEnd(e) => check_len(&e.reason, 1, MAX_TEXT_LEN, "reason")?,
            Message::HostTransfer(h) => {
                check_len(&h.new_host_device_id, 1, MAX_ID_LEN, "new_host_device_id")?;
                if h.new_epoch == 0 || h.new_epoch > 1_000_000 {
                    return Err(ProtocolViolation::InvalidField("new_epoch"));
                }
                if let Some(handoff) = &h.handoff {
                    check_len(&handoff.invite_code, 1, 2048, "invite_code")?;
                    check_len(&handoff.host_name, 0, MAX_NAME_LEN, "host_name")?;
                }
                if let Some(reason) = &h.reason {
                    check_len(reason, 0, MAX_TEXT_LEN, "reason")?;
                }
                if let Some(state) = &h.state {
                    if !state.current.position_ms.is_finite() || !state.current.rate.is_finite() || !state.base_rate.is_finite() {
                        return Err(ProtocolViolation::InvalidField("state"));
                    }
                }
            }
            Message::Reaction(r) => {
                check_len(&r.kind, 1, 32, "kind")?;
                check_position(r.position_ms)?;
            }
            Message::Chat(c) => {
                validate_chat_text(&c.text)?;
                check_opt_len(c.from_name.as_deref(), MAX_NAME_LEN, "from_name")?;
                if let Some(id) = &c.from_device_id {
                    check_id(id, "from_device_id")?;
                }
            }
        }
        Ok(())
    }
}

fn check_id(s: &str, field: &'static str) -> Result<(), ProtocolViolation> {
    check_len(s, 1, MAX_ID_LEN, field)?;
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')) {
        return Err(ProtocolViolation::InvalidField(field));
    }
    Ok(())
}

fn check_len(s: &str, min: usize, max: usize, field: &'static str) -> Result<(), ProtocolViolation> {
    if s.len() < min || s.len() > max {
        return Err(ProtocolViolation::InvalidField(field));
    }
    if s.chars().any(|c| c.is_control()) {
        return Err(ProtocolViolation::InvalidField(field));
    }
    Ok(())
}

fn check_opt_len(s: Option<&str>, max: usize, field: &'static str) -> Result<(), ProtocolViolation> {
    if let Some(s) = s {
        if s.len() > max || s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return Err(ProtocolViolation::InvalidField(field));
        }
    }
    Ok(())
}

fn check_secret(s: &str) -> Result<(), ProtocolViolation> {
    check_len(s, 16, MAX_TOKEN_LEN, "token")?;
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return Err(ProtocolViolation::InvalidField("token"));
    }
    Ok(())
}

fn check_time(t: f64, field: &'static str) -> Result<(), ProtocolViolation> {
    if !t.is_finite() || t.abs() > 4_102_444_800_000.0 {
        // Year 2100 limit on any timestamp (covers wall & monotonic-derived values).
        return Err(ProtocolViolation::InvalidField(field));
    }
    Ok(())
}

fn check_position(p: f64) -> Result<(), ProtocolViolation> {
    // 1000 hours cap - generous for any real media, rejects absurd values.
    if !p.is_finite() || !(0.0..=3_600_000_000.0).contains(&p) {
        return Err(ProtocolViolation::InvalidField("position_ms"));
    }
    Ok(())
}

fn check_rate(r: f64) -> Result<(), ProtocolViolation> {
    if !r.is_finite() || !(0.25..=4.0).contains(&r) {
        return Err(ProtocolViolation::InvalidField("rate"));
    }
    Ok(())
}

fn validate_command(c: &ScheduledCommand) -> Result<(), ProtocolViolation> {
    check_id(&c.command_id, "command_id")?;
    check_position(c.target_position_ms)?;
    check_rate(c.playback_rate)?;
    check_time(c.execute_at_host_ms, "execute_at_host_ms")?;
    check_opt_len(c.issued_by.as_deref(), MAX_ID_LEN, "issued_by")?;
    check_opt_len(c.issued_by_name.as_deref(), MAX_NAME_LEN, "issued_by_name")?;
    check_opt_len(c.reason.as_deref(), MAX_TEXT_LEN, "reason")?;
    if c.countdown_ms > 60_000 {
        return Err(ProtocolViolation::InvalidField("countdown_ms"));
    }
    Ok(())
}

fn validate_intent(intent: &UserIntent) -> Result<(), ProtocolViolation> {
    match intent {
        UserIntent::Seek { position_ms } => check_position(*position_ms)?,
        UserIntent::SeekBy { delta_ms } => {
            if !delta_ms.is_finite() || delta_ms.abs() > 3_600_000_000.0 {
                return Err(ProtocolViolation::InvalidField("delta_ms"));
            }
        }
        UserIntent::SetRate { rate } => check_rate(*rate)?,
        UserIntent::Reaction { kind } => check_len(kind, 1, 32, "kind")?,
        UserIntent::Chat { text } => validate_chat_text(text)?,
        _ => {}
    }
    Ok(())
}

/// Validates chat text on the wire: 1..=MAX_CHAT_CHARS Unicode characters, no control
/// characters other than newline/tab, and no bidi override/isolate characters (they could be
/// used to visually spoof another participant's name).
fn validate_chat_text(text: &str) -> Result<(), ProtocolViolation> {
    let count = text.chars().count();
    if count == 0 || count > MAX_CHAT_CHARS {
        return Err(ProtocolViolation::InvalidField("text"));
    }
    for c in text.chars() {
        if c == '\n' || c == '\t' {
            continue;
        }
        if c.is_control() || is_bidi_control(c) {
            return Err(ProtocolViolation::InvalidField("text"));
        }
    }
    Ok(())
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Normalises untrusted chat text before it is stored, broadcast or rendered: trims, turns tabs
/// into spaces, converts CR/CRLF to LF, drops control and bidi-override characters, collapses
/// runs of blank lines, and caps the result at MAX_CHAT_CHARS characters. Returns `None` when
/// nothing meaningful is left.
pub fn clean_chat_text(raw: &str) -> Option<String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    let mut count = 0usize;
    let mut newlines = 0usize;
    let mut pending_space = false;
    for ch in normalized.chars() {
        let mapped = match ch {
            '\t' => Some(' '),
            '\n' => Some('\n'),
            c if c.is_control() || is_bidi_control(c) => None,
            c => Some(c),
        };
        let Some(c) = mapped else { continue };
        if c == '\n' {
            // Never start with a blank line, never keep more than one empty line in a row.
            if count == 0 {
                continue;
            }
            // Drop trailing spaces at the end of the previous line.
            while out.ends_with(' ') {
                out.pop();
                count -= 1;
            }
            if newlines >= 2 || out.is_empty() {
                continue;
            }
            newlines += 1;
            pending_space = false;
        } else if c == ' ' {
            // Collapse runs of spaces (leading ones are dropped).
            if count == 0 || pending_space {
                continue;
            }
            pending_space = true;
            newlines = 0;
        } else {
            pending_space = false;
            newlines = 0;
        }
        if count >= MAX_CHAT_CHARS {
            break;
        }
        out.push(c);
        count += 1;
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn validate_media(m: &MediaDescriptor) -> Result<(), ProtocolViolation> {
    check_len(&m.title, 0, 200, "media.title")?;
    check_opt_len(m.file_name.as_deref(), 255, "media.file_name")?;
    check_opt_len(m.container.as_deref(), 48, "media.container")?;
    check_opt_len(m.content_hash.as_deref(), 96, "media.content_hash")?;
    check_opt_len(m.fingerprint.as_deref(), 96, "media.fingerprint")?;
    if m.video.len() > 16 || m.audio.len() > 32 {
        return Err(ProtocolViolation::InvalidField("media.tracks"));
    }
    for v in &m.video {
        check_len(&v.codec, 0, 32, "video.codec")?;
        if v.width > 16_384 || v.height > 16_384 {
            return Err(ProtocolViolation::InvalidField("video.size"));
        }
    }
    for a in &m.audio {
        check_len(&a.codec, 0, 32, "audio.codec")?;
    }
    if let Some(d) = m.duration_ms {
        if !d.is_finite() || d < 0.0 || d > 3_600_000_000.0 {
            return Err(ProtocolViolation::InvalidField("media.duration_ms"));
        }
    }
    if let Some(s) = m.size_bytes {
        if s > 1 << 50 {
            return Err(ProtocolViolation::InvalidField("media.size_bytes"));
        }
    }
    Ok(())
}

/// Replay / duplicate / stale-message guard for one sender.
///
/// Messages from a given sender must carry strictly increasing `seq` values. A message with an
/// already-seen `(seq, id)` is a duplicate (re-ACK, do not re-execute). A message with
/// `seq <= last_seq` that was never seen is stale (e.g. reordered or lost) and must be dropped.
#[derive(Clone, Debug, Default)]
pub struct SeqGuard {
    last_seq: Option<u64>,
    seen: VecDeque<(u64, String)>,
    cap: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeqVerdict {
    Fresh,
    Duplicate,
    Stale,
}

impl SeqGuard {
    pub fn new() -> Self {
        Self { last_seq: None, seen: VecDeque::new(), cap: 128 }
    }

    pub fn classify(&self, seq: u64, id: &str) -> SeqVerdict {
        if let Some(last) = self.last_seq {
            if self.seen.iter().any(|(s, i)| *s == seq && i == id) {
                return SeqVerdict::Duplicate;
            }
            if seq <= last {
                return SeqVerdict::Stale;
            }
        }
        SeqVerdict::Fresh
    }

    pub fn commit(&mut self, seq: u64, id: &str) {
        self.last_seq = Some(seq);
        self.seen.push_back((seq, id.to_string()));
        while self.seen.len() > self.cap {
            self.seen.pop_front();
        }
    }

    pub fn last_seq(&self) -> Option<u64> {
        self.last_seq
    }
}

/// Set of recently executed command ids. Command execution is idempotent: a command whose id
/// is already present must not be executed again.
#[derive(Clone, Debug)]
pub struct CommandDedup {
    order: VecDeque<String>,
    cap: usize,
}

impl Default for CommandDedup {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandDedup {
    pub fn new() -> Self {
        Self { order: VecDeque::new(), cap: 64 }
    }

    pub fn contains(&self, command_id: &str) -> bool {
        self.order.iter().any(|c| c == command_id)
    }

    /// Returns true when the command is new and was recorded.
    pub fn record(&mut self, command_id: &str) -> bool {
        if self.contains(command_id) {
            return false;
        }
        self.order.push_back(command_id.to_string());
        while self.order.len() > self.cap {
            self.order.pop_front();
        }
        true
    }

    pub fn clear(&mut self) {
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::CommandAction;

    fn sample_cmd() -> ScheduledCommand {
        ScheduledCommand {
            command_id: "cmd-abc".into(),
            sequence: 3,
            session_epoch: 1,
            media_revision: 1,
            state_revision: 2,
            action: CommandAction::Play,
            target_position_ms: 1000.0,
            playback_rate: 1.0,
            execute_at_host_ms: 1_700_000_000_000.0,
            countdown_ms: 3000,
            issued_by: Some("dev-1".into()),
            issued_by_name: Some("Ali".into()),
            reason: None,
        }
    }

    #[test]
    fn roundtrip_all_message_kinds() {
        let msgs = vec![
            Message::Hello(Hello { protocol_version: 1, device_id: "dev-a".into(), device_name: "Ali".into(), app_version: "0.1.0".into(), capabilities: vec!["hls".into()] }),
            Message::ClockSyncRequest(ClockSyncRequest { t0: 1234.5 }),
            Message::ClockSyncResponse(ClockSyncResponse { t0: 1.0, t1: 2.0, t2: 3.0, request_id_len: 0 }),
            Message::SchedulePlay(ScheduledCommandMsg { command: sample_cmd() }),
            Message::UserIntent(UserIntentMsg { intent: UserIntent::Seek { position_ms: 5000.0 } }),
            Message::Reaction(ReactionMsg { kind: "heart".into(), position_ms: 100.0, from_name: Some("Sara".into()) }),
        ];
        for m in msgs {
            let env = Envelope::new(m).with_session("BB-TEST-1234", 1).with_seq(7);
            let bytes = env.encode().unwrap();
            let back = Envelope::decode(&bytes).unwrap();
            assert_eq!(back, env);
        }
    }

    #[test]
    fn rejects_invalid_payloads() {
        let bad = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::SetRate { rate: 40.0 } }));
        assert_eq!(bad.encode().unwrap().len(), bad.encode().unwrap().len());
        let bytes = serde_json::to_vec(&bad).unwrap();
        assert_eq!(Envelope::decode(&bytes), Err(ProtocolViolation::InvalidField("rate")));

        let mut env = Envelope::new(Message::Hello(Hello { protocol_version: 1, device_id: "d".into(), device_name: "n".into(), app_version: "1".into(), capabilities: vec![] }));
        env.v = 99;
        assert_eq!(Envelope::decode(&serde_json::to_vec(&env).unwrap()), Err(ProtocolViolation::UnsupportedVersion(99)));

        // Oversized frame is rejected before parsing.
        let big = vec![b' '; MAX_MESSAGE_BYTES + 1];
        assert!(matches!(Envelope::decode(&big), Err(ProtocolViolation::TooLarge(_))));

        // Token with illegal characters
        let join = Envelope::new(Message::Join(JoinRequest { session_id: "s".into(), token: "bad token with spaces!!".into(), device_id: "d".into(), device_name: "n".into() }));
        assert_eq!(Envelope::decode(&serde_json::to_vec(&join).unwrap()), Err(ProtocolViolation::InvalidField("token")));
    }

    #[test]
    fn seq_guard_classifies_duplicate_and_stale() {
        let mut g = SeqGuard::new();
        assert_eq!(g.classify(1, "m1"), SeqVerdict::Fresh);
        g.commit(1, "m1");
        assert_eq!(g.classify(1, "m1"), SeqVerdict::Duplicate);
        assert_eq!(g.classify(1, "m-other"), SeqVerdict::Stale);
        assert_eq!(g.classify(2, "m2"), SeqVerdict::Fresh);
        g.commit(2, "m2");
        assert_eq!(g.classify(1, "m1"), SeqVerdict::Duplicate);
        assert_eq!(g.classify(0, "m0"), SeqVerdict::Stale);
        assert_eq!(g.classify(5, "m5"), SeqVerdict::Fresh);
    }

    #[test]
    fn command_dedup_remembers_recent_ids() {
        let mut d = CommandDedup::new();
        assert!(d.record("c1"));
        assert!(!d.record("c1"));
        assert!(d.record("c2"));
    }
}
