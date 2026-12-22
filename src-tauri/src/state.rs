//! Application state shared by Tauri commands and the runtime loop.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc::UnboundedSender;

use cinema_core::clock::ClockManager;
use cinema_core::diagnostics::DiagnosticsCollector;
use cinema_core::manual::{OfflineTimeline, TimeContract};
use cinema_core::media::{MediaDescriptor, MediaMatchResult};
use cinema_core::protocol::{BufferingPolicy, ControlMode, Participant};
use cinema_core::state::PlaybackState;
use cinema_core::session::SessionAuthority;
use cinema_core::statemachine::{PlayerFsm, SessionFsm};
use cinema_core::sync::{LocalPlayback, PlaybackFollower, SharedClock};
use cinema_media::buffer::{BufferConfig, BufferManager};
use cinema_media::source::{HlsVariant, ProbeReport, ResolvedSource};
use cinema_media::{MpvEngine, PlayerStatus};
use cinema_net::{ClientCtl, ServerCtl};
use cinema_store::Store;

use crate::overlay::OverlayManager;
use crate::surface::VideoSurface;
use crate::types::*;

pub struct AppState {
    pub inner: Arc<Inner>,
}

pub enum RuntimeEvent {
    Engine(cinema_media::EngineEvent),
    HashDone { source: String, result: Result<String, String> },
    Server { generation: u64, event: cinema_net::ServerEvent },
    Client { generation: u64, event: cinema_net::ClientEvent },
    OpenSources { sources: Vec<String>, autoplay: bool },
    /// The guest that accepted a host transfer finished (or failed) preparing its own server.
    TransferPrepared { ok: Result<Box<PendingHostActivation>, String> },
    /// URL probing finished in a background task; the runtime performs the actual load.
    Probed { items: Vec<Result<crate::runtime::media::ProbedSource, String>>, autoplay: bool, replace_playlist: bool },
    SavedNotice(NoticeUi),
}

pub struct Inner {
    pub app: AppHandle,
    pub store: Store,
    pub clock: Arc<Mutex<ClockManager>>,
    pub engine: Mutex<Option<MpvEngine>>,
    pub surface: Arc<VideoSurface>,
    pub overlay: Arc<OverlayManager>,
    pub core: Mutex<CoreState>,
    pub central_tx: UnboundedSender<RuntimeEvent>,
    pub scale: Mutex<f64>,
    pub notice_seq: AtomicU64,
    pub net_gen: AtomicU64,
    pub started: Instant,
    /// Fullscreen hint mirrored from the window so OSD fallbacks work when the webview is covered.
    pub fullscreen_hint: std::sync::atomic::AtomicBool,
    /// Notices queued while fullscreen; the runtime shows the latest one via the native OSD.
    pub pending_osd: Mutex<Vec<String>>,
}

impl Inner {
    /// Anchored wall clock reading (follows the system clock only on detected jumps).
    pub fn now(&self) -> cinema_core::clock::ClockReading {
        self.clock.lock().unwrap().now()
    }

    /// Anchored UTC wall time used for manual-sync contracts and UI timestamps.
    pub fn wall_ms(&self) -> f64 {
        self.clock.lock().unwrap().now().wall_ms
    }

    /// Monotonic-derived host time that never jumps (networked sessions, scheduled commands).
    pub fn host_stable_ms(&self) -> f64 {
        self.clock.lock().unwrap().stable_wall_ms()
    }

    pub fn mono_ms(&self) -> f64 {
        self.clock.lock().unwrap().mono_ms()
    }

    pub fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        let _ = self.app.emit(event, payload);
    }

    pub fn notice(&self, kind: &str, code: &str, message: impl Into<String>) {
        let n = self.notice_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let message = message.into();
        if self.fullscreen_hint.load(Ordering::Relaxed) {
            // In fullscreen the native video surface covers the webview: mirror the notice as OSD.
            if let Ok(mut q) = self.pending_osd.lock() {
                q.push(message.clone());
                if q.len() > 8 {
                    q.remove(0);
                }
            }
        }
        self.emit(
            "app://notice",
            NoticeUi { id: n, kind: kind.to_string(), code: code.to_string(), message, at_ms: self.wall_ms() },
        );
    }

    pub fn with_engine<T>(&self, f: impl FnOnce(&MpvEngine) -> T) -> Option<T> {
        let guard = self.engine.lock().unwrap();
        guard.as_ref().map(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind {
    Tailscale,
    Lan,
    Loopback,
}

impl NetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            NetKind::Tailscale => "tailscale",
            NetKind::Lan => "lan",
            NetKind::Loopback => "loopback",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Host transfer (authority hand-off to an approved guest)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferOutPhase {
    /// PROPOSE sent; the target has not answered yet. The authority is frozen.
    Proposed,
    /// The target accepted and handed us the invite of its own server; COMMIT is being sent.
    Accepted,
}

/// Old-host side of an in-flight host transfer.
pub struct HostTransferOut {
    pub target_device_id: String,
    pub target_name: String,
    pub new_epoch: u64,
    pub phase: TransferOutPhase,
    pub started_ms: f64,
    pub invite_code: Option<String>,
    pub new_host_name: Option<String>,
    /// The verified invite pointing at the new host's embedded server.
    pub invite: Option<ParsedInvite>,
}

/// New-host side: after activation, participants migrate using the handoff invite token. Until
/// the window closes (or everyone arrived) only the expected device ids are admitted through
/// this token; afterwards the token becomes an ordinary approved token for reconnects.
pub struct MigrationState {
    pub token: String,
    pub expected: Vec<String>,
    pub joined: Vec<String>,
    pub expires_at_ms: f64,
    pub invite_code: String,
}

#[derive(Clone, Debug)]
pub struct ExpectedGuest {
    pub device_id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct BufferedJoin {
    pub conn_id: u64,
    pub session_id: String,
    pub token: String,
    pub device_id: String,
    pub device_name: String,
    pub reconnect: bool,
}

/// A guest that accepted a host transfer and already started its own embedded server, waiting
/// for the old host's COMMIT. It owns no authority until the commit arrives.
pub struct PendingHostActivation {
    pub server_generation: u64,
    pub session_id: String,
    pub epoch: u64,
    pub token: String,
    pub expected: Vec<ExpectedGuest>,
    pub media: Option<MediaDescriptor>,
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
    pub addresses: Vec<String>,
    pub bind_ip: String,
    pub net_kind: NetKind,
    pub ctl: ServerCtl,
    pub invite_code: String,
    pub created_ms: f64,
    pub buffered_joins: Vec<BufferedJoin>,
}

/// Guest-side view of a host transfer (incoming proposal → preparing → migrating).
pub struct GuestTransferState {
    pub new_epoch: u64,
    /// True when the old host chose *this* device as the new host.
    pub target_is_me: bool,
    /// Device id of the chosen new host (from the proposal / commit).
    pub target_device_id: String,
    pub from_host_id: String,
    pub from_host_name: String,
    pub received_mono_ms: f64,
    pub accepted_mono_ms: f64,
    pub accepted: bool,
    pub preparing: bool,
    pub migration: Option<MigrationTicket>,
}

/// Set when the old host's COMMIT names a new host: this guest must join the invite in it.
pub struct MigrationTicket {
    pub invite_code: String,
    pub new_host_device_id: String,
    pub new_host_name: String,
    pub new_epoch: u64,
    pub received_mono_ms: f64,
    pub join_spawned: bool,
}

pub struct InviteState {
    pub token: String,
    pub expires_at_ms: f64,
}

pub struct HostRuntime {
    pub generation: u64,
    pub shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    pub auto_approve: bool,
    pub session_id: String,
    pub epoch: u64,
    pub authority: SessionAuthority,
    pub ctl: ServerCtl,
    pub net_kind: NetKind,
    pub bind_ip: String,
    pub addresses: Vec<String>,
    pub invite: Option<InviteState>,
    pub pending_guests: Vec<PendingGuestUi>,
    /// token presented by each pending conn (kept only in memory, never logged)
    pub pending_tokens: HashMap<u64, String>,
    pub control_requests: Vec<ControlRequestUi>,
    pub started_at_ms: f64,
    pub host_ready_for: Option<String>,
    pub host_declined_for: Option<String>,
    pub last_quality_update_ms: f64,
    pub last_invite_reissue_ms: f64,
    pub degraded_notified: bool,
    /// Guest→host one-way delay statistics derived from telemetry (for adaptive lead time).
    pub owd_ewma_ms: f64,
    pub owd_jitter_ms: f64,
    pub last_owd_ms: Option<f64>,
    pub quality_sent: cinema_core::session::NetworkQuality,
    pub transfer: Option<HostTransferOut>,
    pub migration: Option<MigrationState>,
}

pub struct GuestRuntime {
    pub generation: u64,
    pub session_id: String,
    pub epoch: u64,
    pub ws_url: String,
    pub host_input: String,
    pub token: String,
    pub ctl: ClientCtl,
    pub connected: bool,
    pub auth_accepted: bool,
    pub pending_approval: bool,
    pub denied_reason: Option<String>,
    pub host_device_id: String,
    pub host_name: String,
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
    pub participants: Vec<Participant>,
    pub state: Option<PlaybackState>,
    pub last_state_revision: u64,
    pub host_media: Option<MediaDescriptor>,
    pub media_revision: u64,
    pub match_result: Option<MediaMatchResult>,
    pub media_reported_revision: Option<u64>,
    pub media_required: bool,
    pub pending_prep: Option<cinema_core::protocol::PrepareRequest>,
    pub prep_sent_for: Option<String>,
    pub clock_probes: HashMap<String, f64>,
    pub next_clock_probe_ms: f64,
    pub clock_burst_remaining: u32,
    pub last_telemetry_ms: f64,
    pub buffering_reported: bool,
    pub reconnect_attempt: Option<u32>,
    pub next_retry_ms: Option<u64>,
    pub reconnecting: bool,
    pub started_at_ms: f64,
    pub host_transfer_state: Option<GuestTransferState>,
    pub control_granted: bool,
    /// Host time of the newest accepted StateSnapshot (staleness → DEGRADED).
    pub last_snapshot_host_ms: f64,
    /// The "clock calibrated" notice was already emitted for this connection.
    pub clock_ready_notified: bool,
    /// State revision most recently adopted by the follower.
    pub adopted_revision: u64,
    /// The last time a join request was sent (for retry if the host never answers).
    pub last_join_sent_ms: f64,
}

pub struct ManualRuntime {
    pub contract: Option<TimeContract>,
    pub timeline: Option<OfflineTimeline>,
    pub state: ManualState,
    pub prep_ready: bool,
    pub prep_detail: String,
    pub suspended_reason: Option<String>,
    pub clock_jump_warning: Option<String>,
    pub started_at_ms: f64,
    pub last_drift_ms: Option<f64>,
    pub last_correction: f64,
    pub last_expected_ms: Option<f64>,
    pub late_by_ms: f64,
}

impl Default for ManualRuntime {
    fn default() -> Self {
        Self {
            contract: None,
            timeline: None,
            state: ManualState::Idle,
            prep_ready: false,
            prep_detail: String::new(),
            suspended_reason: None,
            clock_jump_warning: None,
            started_at_ms: 0.0,
            last_drift_ms: None,
            last_correction: 0.0,
            last_expected_ms: None,
            late_by_ms: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum HashState {
    None,
    Computing,
    Done,
    Failed,
}

pub struct LoadedMedia {
    /// Local absolute path or URL (never emitted to the UI raw for URLs; see display_source).
    pub source: String,
    pub resolved: ResolvedSource,
    pub display_source: String,
    pub from_remote_peer: bool,
    pub descriptor: MediaDescriptor,
    pub duration_ms: Option<f64>,
    pub network: bool,
    pub seekable: bool,
    pub is_live: bool,
    pub hls_variants: Vec<HlsVariant>,
    pub hls_bitrate: Option<String>,
    pub probe: Option<ProbeReport>,
    pub loaded_at_ms: f64,
    /// `Loaded` event (first frame / demuxer ready) has been received.
    pub started: bool,
    /// Media revision of the session this load corresponds to (host/guest sessions).
    pub session_revision: Option<u64>,
    pub full_hash_state: HashState,
    pub resume_applied_ms: Option<f64>,
}

impl LoadedMedia {
    pub fn title(&self) -> String {
        if !self.descriptor.title.is_empty() {
            self.descriptor.title.clone()
        } else {
            self.descriptor.file_name.clone().unwrap_or_else(|| "بدون عنوان".into())
        }
    }
    pub fn size_bytes(&self) -> Option<u64> {
        self.descriptor.size_bytes
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEntry {
    pub source: String,
    pub display_source: String,
    pub title: String,
    pub source_kind: String,
    pub duration_ms: Option<f64>,
}

pub struct CoreState {
    pub device_id: String,
    pub device_name: String,
    pub prefs: Preferences,
    pub mode: Mode,
    pub session_fsm: SessionFsm,
    pub player_fsm: PlayerFsm,
    pub loaded: Option<LoadedMedia>,
    pub playlist: Vec<PlaylistEntry>,
    pub playlist_index: usize,
    pub playlist_name: Option<String>,
    pub host: Option<HostRuntime>,
    pub guest: Option<GuestRuntime>,
    pub manual: ManualRuntime,
    pub follower: PlaybackFollower,
    pub shared_clock: SharedClock,
    pub diag: DiagnosticsCollector,
    pub buffer_manager: BufferManager,
    pub resume_candidate: Option<ResumeUi>,
    pub solo_rate: f64,
    pub last_history_save_ms: f64,
    pub last_state_emit_ms: f64,
    pub last_player_emit_ms: f64,
    pub last_telemetry_ms: f64,
    pub last_ambient_ms: f64,
    pub ambient_rgb: Option<[u8; 3]>,
    pub last_error: Option<String>,
    pub fullscreen: bool,
    pub mini_player: bool,
    pub engine_available: bool,
    pub engine_error: Option<String>,
    pub engine_library_path: Option<String>,
    pub last_follower_drift_ms: Option<f64>,
    pub last_follower_correction: f64,
    pub last_follower_target_ms: Option<f64>,
    pub last_follower_expected_rate: Option<f64>,
    pub last_follower_had_target: bool,
    pub last_partner_position_ms: Option<f64>,
    pub buffer_hint: String,
    pub predicted_stall: bool,
    pub last_engine_event_ms: f64,
    pub last_host_heartbeat_sent_ms: f64,
    pub session_started_at_ms: Option<f64>,
    pub session_summary_notes: Vec<String>,
    pub dirty: bool,
    pub pending_hash_for: Option<String>,
    pub cursor_visible: bool,
    pub tailscale_status: cinema_net::TailscaleStatus,
    pub interfaces: Vec<cinema_net::LocalInterface>,
    /// Last countdown number shown on the native OSD (host and guest).
    pub last_countdown_osd: Option<i64>,
    /// Guest accepted a transfer and its new server is starting, waiting for COMMIT.
    pub pending_activation: Option<PendingHostActivation>,
}

impl CoreState {
    pub fn new(device_id: String, device_name: String, prefs: Preferences) -> Self {
        let drift = prefs.drift_config();
        Self {
            device_id,
            device_name,
            prefs,
            mode: Mode::Solo,
            session_fsm: SessionFsm::new(),
            player_fsm: PlayerFsm::new(),
            loaded: None,
            playlist: Vec::new(),
            playlist_index: 0,
            playlist_name: None,
            host: None,
            guest: None,
            manual: ManualRuntime::default(),
            follower: PlaybackFollower::new(drift),
            shared_clock: SharedClock::new(),
            diag: DiagnosticsCollector::new(),
            buffer_manager: BufferManager::new(BufferConfig::default()),
            resume_candidate: None,
            solo_rate: 1.0,
            last_history_save_ms: 0.0,
            last_state_emit_ms: 0.0,
            last_player_emit_ms: 0.0,
            last_telemetry_ms: 0.0,
            last_ambient_ms: 0.0,
            ambient_rgb: None,
            last_error: None,
            fullscreen: false,
            mini_player: false,
            engine_available: false,
            engine_error: None,
            engine_library_path: None,
            last_follower_drift_ms: None,
            last_follower_correction: 0.0,
            last_follower_target_ms: None,
            last_follower_expected_rate: None,
            last_follower_had_target: false,
            last_partner_position_ms: None,
            buffer_hint: "healthy".into(),
            predicted_stall: false,
            last_engine_event_ms: 0.0,
            last_host_heartbeat_sent_ms: 0.0,
            session_started_at_ms: None,
            session_summary_notes: Vec::new(),
            dirty: true,
            pending_hash_for: None,
            cursor_visible: true,
            tailscale_status: cinema_net::TailscaleStatus::default(),
            interfaces: Vec::new(),
            last_countdown_osd: None,
            pending_activation: None,
        }
    }

    /// Host time as seen by this device (host = own anchored clock, guest = shared clock).
    pub fn local_host_now(&self, wall_ms: f64, mono_ms: f64) -> f64 {
        match &self.guest {
            Some(g) if g.auth_accepted => self.shared_clock.host_now(mono_ms),
            _ => wall_ms,
        }
    }

    pub fn is_in_session(&self) -> bool {
        self.host.is_some() || self.guest.is_some()
    }

    pub fn reset_for_solo(&mut self) {
        self.mode = Mode::Solo;
        self.host = None;
        self.guest = None;
        self.manual = ManualRuntime::default();
        self.follower.reset();
        self.session_fsm = SessionFsm::new();
        self.shared_clock.reset();
        self.diag.reset_session();
        self.last_follower_drift_ms = None;
        self.last_follower_correction = 0.0;
        self.last_follower_target_ms = None;
        self.last_follower_expected_rate = None;
        self.last_partner_position_ms = None;
        self.session_started_at_ms = None;
        self.dirty = true;
    }

    pub fn local_playback(&self, status: Option<&PlayerStatus>) -> LocalPlayback {
        match status {
            Some(st) => LocalPlayback {
                position_ms: st.position_ms,
                duration_ms: st.duration_ms.or(self.loaded.as_ref().and_then(|l| l.duration_ms)),
                phase: st.phase,
                rate: st.speed,
                seekable: st.seekable && !self.loaded.as_ref().map(|l| l.is_live).unwrap_or(false),
                buffered_ms: st.cache_duration_ms,
                media_revision: self.loaded.as_ref().and_then(|l| l.session_revision),
            },
            None => LocalPlayback {
                duration_ms: self.loaded.as_ref().and_then(|l| l.duration_ms),
                media_revision: self.loaded.as_ref().and_then(|l| l.session_revision),
                ..LocalPlayback::default()
            },
        }
    }
}

pub fn build_engine_error(e: &cinema_media::MediaError) -> String {
    match e {
        cinema_media::MediaError::LibraryUnavailable(detail) => format!(
            "کتابخانهٔ libmpv پیدا نشد. برای پخش ویدیو، بستهٔ libmpv را نصب کنید (مثلاً در اوبونتو/دبیان: sudo apt install libmpv2، در فدورا: sudo dnf install mpv-libs، در مک: brew install mpv، در ویندوز: mpv-2.dll را کنار برنامه قرار دهید). جزئیات: {detail}"
        ),
        other => format!("موتور پخش مقداردهی نشد: {other}"),
    }
}
