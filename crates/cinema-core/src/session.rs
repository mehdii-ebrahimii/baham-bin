//! Host Authority: the single source of truth for a watch-together session.
//!
//! The authority is pure: every method takes the current host time and returns a list of
//! `Effect`s (messages to send, notices for the local runtime). It never touches a socket, a
//! player or a UI. All user requests - including the host's own - pass through `handle_intent`
//! and are validated against the control mode before becoming authoritative commands.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{generate_command_id, generate_prep_id};
use crate::media::{evaluate_match, MatchStatus, MediaDescriptor, MediaMatchResult};
use crate::protocol::*;
use crate::state::*;
use crate::sync::barrier::{command_from_barrier, ReadyBarrier, ReadyReport, ReadyVerdict};
use crate::sync::{compute_lead_ms, LeadConfig};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct AuthorityConfig {
    pub lead: LeadConfig,
    /// Countdown before a scheduled Play/Resume while the network session runs.
    pub network_countdown_ms: u32,
    /// Countdown used when resuming after a buffering wait.
    pub barrier_resume_countdown_ms: u32,
    /// Lead used for host-local commands when nobody else is in the session.
    pub local_lead_ms: u32,
    /// Time window devices get to report READY before the barrier times out.
    pub prep_timeout_ms: f64,
    /// Periodic state broadcast interval.
    pub state_broadcast_interval_ms: f64,
    /// A connected guest silent for longer than this marks the session DEGRADED.
    pub degraded_after_ms: f64,
    /// While waiting for a stalled device, notify the host after this long.
    pub buffer_wait_notice_ms: f64,
    /// Play is refused when a connected guest has clearly incompatible media.
    pub media_mismatch_blocks_play: bool,
}

impl Default for AuthorityConfig {
    fn default() -> Self {
        Self {
            lead: LeadConfig::default(),
            network_countdown_ms: 3_000,
            barrier_resume_countdown_ms: 3_000,
            local_lead_ms: 80,
            prep_timeout_ms: 8_000.0,
            state_broadcast_interval_ms: 1_000.0,
            degraded_after_ms: 6_000.0,
            buffer_wait_notice_ms: 30_000.0,
            media_mismatch_blocks_play: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetworkQuality {
    pub rtt_ms: f64,
    pub jitter_ms: f64,
    pub uncertainty_ms: f64,
}

impl Default for NetworkQuality {
    fn default() -> Self {
        Self { rtt_ms: 0.0, jitter_ms: 0.0, uncertainty_ms: 10.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DenyReason {
    NotPermitted,
    ViewOnly,
    ControlNotGranted,
    UnknownDevice,
    NoMedia,
    PartnerMediaNotReady,
    MediaIncompatible,
    SessionEnded,
    RateOutOfRange,
    PositionOutOfRange,
    Ended,
    NotConnected,
}

#[derive(Clone, Debug)]
pub enum AuthorityNotice {
    /// The host's own player must also execute this command.
    LocalCommand(ScheduledCommand),
    CommandCancelled { command_id: String, reason: String },
    /// The host's own player must prepare (load/seek/hold) for an upcoming command.
    LocalPrepare(PrepareRequest),
    BarrierStarted { prep_id: String, action: PrepareAction },
    BarrierCompleted { prep_id: String, command_id: String },
    BarrierFailed { prep_id: String, reason: String, missing: Vec<String> },
    IntentDenied { device_id: String, intent: UserIntent, reason: DenyReason },
    ControlRequested { device_id: String, name: String },
    ControlChanged { device_id: String, granted: bool },
    BufferingWaitStarted { device_id: String, position_ms: f64 },
    BufferingWaitEnded { resumed: bool },
    BufferingWaitStuck { device_id: String, waited_ms: f64 },
    ParticipantJoined { device_id: String, name: String },
    ParticipantLeft { device_id: String, name: String, reason: Option<String> },
    MediaMatchUpdated { device_id: String, result: MediaMatchResult },
    Reaction { device_id: String, name: String, kind: String },
    Chat { device_id: String, name: String, text: String },
    SessionDegraded { degraded: bool },
    StateChanged,
    Notice { code: String, message: String },
}

#[derive(Clone, Debug)]
pub enum Effect {
    /// Send a message to one guest, or broadcast to all connected guests when `to` is None.
    Send { to: Option<String>, message: Message },
    Local(AuthorityNotice),
}

fn send_all(message: Message) -> Effect {
    Effect::Send { to: None, message }
}

fn send_to(device_id: &str, message: Message) -> Effect {
    Effect::Send { to: Some(device_id.to_string()), message }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaMatchState {
    Unknown,
    Compatible,
    NeedsConfirmation,
    Incompatible,
    /// Manually confirmed by the host (optionally with a timeline offset).
    Confirmed,
}

impl MediaMatchState {
    pub fn allows_playback(&self) -> bool {
        matches!(self, MediaMatchState::Compatible | MediaMatchState::Confirmed)
    }
}

#[derive(Clone, Debug)]
pub struct GuestState {
    pub info: Participant,
    pub seq_guard: SeqGuard,
    pub match_state: MediaMatchState,
    pub match_result: Option<MediaMatchResult>,
    /// Extra timeline offset manually confirmed by the host for this guest.
    pub offset_ms: f64,
}

#[derive(Clone, Debug)]
struct BarrierContext {
    barrier: ReadyBarrier,
    was_playing: bool,
    after_buffering: bool,
    requested_by: Option<String>,
    requested_by_name: Option<String>,
}

pub struct SessionAuthority {
    session_id: String,
    epoch: u64,
    host_device_id: String,
    host_name: String,
    config: AuthorityConfig,
    control_mode: ControlMode,
    buffering_policy: BufferingPolicy,
    guests: BTreeMap<String, GuestState>,
    media: Option<MediaDescriptor>,
    media_revision: u64,
    state: PlaybackState,
    barrier: Option<BarrierContext>,
    command_sequence: u64,
    last_broadcast_host_ms: f64,
    last_command_id: Option<String>,
    quality: NetworkQuality,
    degraded: bool,
    buffer_stuck_notified: bool,
    ended: bool,
    /// Recent chat send times (host clock, ms) per device — simple anti-spam rate limit.
    chat_recent: BTreeMap<String, Vec<f64>>,
}

impl SessionAuthority {
    pub fn new(
        session_id: impl Into<String>,
        epoch: u64,
        host_device_id: impl Into<String>,
        host_name: impl Into<String>,
        control_mode: ControlMode,
        buffering_policy: BufferingPolicy,
        config: AuthorityConfig,
    ) -> Self {
        let session_id = session_id.into();
        let state = PlaybackState::initial(&session_id, epoch, control_mode, buffering_policy);
        Self {
            session_id,
            epoch,
            host_device_id: host_device_id.into(),
            host_name: host_name.into(),
            config,
            control_mode,
            buffering_policy,
            guests: BTreeMap::new(),
            media: None,
            media_revision: 0,
            state,
            barrier: None,
            command_sequence: 0,
            last_broadcast_host_ms: f64::NEG_INFINITY,
            last_command_id: None,
            quality: NetworkQuality::default(),
            degraded: false,
            buffer_stuck_notified: false,
            ended: false,
            chat_recent: BTreeMap::new(),
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn host_device_id(&self) -> &str {
        &self.host_device_id
    }
    pub fn host_name(&self) -> &str {
        &self.host_name
    }
    pub fn config(&self) -> &AuthorityConfig {
        &self.config
    }
    pub fn config_mut(&mut self) -> &mut AuthorityConfig {
        &mut self.config
    }
    pub fn state(&self) -> &PlaybackState {
        &self.state
    }
    pub fn media(&self) -> Option<&MediaDescriptor> {
        self.media.as_ref()
    }
    pub fn media_revision(&self) -> u64 {
        self.media_revision
    }
    pub fn control_mode(&self) -> ControlMode {
        self.control_mode
    }
    pub fn buffering_policy(&self) -> BufferingPolicy {
        self.buffering_policy
    }
    pub fn is_ended(&self) -> bool {
        self.ended
    }
    pub fn is_degraded(&self) -> bool {
        self.degraded
    }
    pub fn barrier_prep_id(&self) -> Option<&str> {
        self.barrier.as_ref().map(|b| b.barrier.prep_id.as_str())
    }
    pub fn barrier(&self) -> Option<&ReadyBarrier> {
        self.barrier.as_ref().map(|b| &b.barrier)
    }
    pub fn guests(&self) -> impl Iterator<Item = &GuestState> {
        self.guests.values()
    }
    pub fn guest(&self, device_id: &str) -> Option<&GuestState> {
        self.guests.get(device_id)
    }
    pub fn connected_guest_ids(&self) -> Vec<String> {
        self.guests.values().filter(|g| g.info.connected).map(|g| g.info.device_id.clone()).collect()
    }

    pub fn set_network_quality(&mut self, quality: NetworkQuality) {
        self.quality = quality;
    }

    pub fn host_participant(&self) -> Participant {
        Participant {
            device_id: self.host_device_id.clone(),
            name: self.host_name.clone(),
            role: Role::Host,
            connected: true,
            ready: false,
            control_granted: true,
            media_matched: true,
            joined_host_ms: 0.0,
            last_seen_host_ms: self.last_broadcast_host_ms,
            telemetry: None,
        }
    }

    /// Snapshot of all participants: host first, then guests in id order.
    pub fn participants(&self) -> Vec<Participant> {
        let mut out = vec![self.host_participant()];
        out.extend(self.guests.values().map(|g| g.info.clone()));
        out
    }

    fn bump(&mut self) {
        self.state.state_revision += 1;
        self.state.sequence += 1;
    }

    fn lead_ms(&self, with_guests: bool) -> u32 {
        if !with_guests {
            return self.config.local_lead_ms;
        }
        compute_lead_ms(self.quality.rtt_ms, self.quality.jitter_ms, self.quality.uncertainty_ms, &self.config.lead)
    }

    fn clamp_pos(&self, pos: f64) -> f64 {
        match self.media.as_ref().and_then(|m| m.duration_ms) {
            Some(d) if d.is_finite() && d > 0.0 => pos.clamp(0.0, d),
            _ => pos.max(0.0),
        }
    }

    /// Set the paused start position right after `set_media` (host was already at this
    /// position when the session started). Broadcasts the updated snapshot.
    pub fn set_initial_position(&mut self, position_ms: f64, now_host_ms: f64) -> Vec<Effect> {
        if self.ended || self.media.is_none() {
            return vec![];
        }
        let pos = self.clamp_pos(position_ms);
        self.state.current = TimelineSegment::new(now_host_ms, pos, self.state.base_rate, false);
        self.state.previous = None;
        self.state.scheduled = None;
        self.bump();
        vec![
            send_all(Message::StateSnapshot(self.snapshot(now_host_ms))),
            Effect::Local(AuthorityNotice::StateChanged),
        ]
    }

    /// Refresh the host media descriptor without bumping the revision (e.g. the full BLAKE3
    /// hash finished computing in the background). Re-sends MEDIA_INFO so guests can
    /// re-evaluate their match against the richer descriptor.
    pub fn update_media_metadata(&mut self, media: MediaDescriptor) -> Vec<Effect> {
        let Some(existing) = &self.media else { return vec![] };
        if existing.duration_ms != media.duration_ms {
            return vec![];
        }
        self.media = Some(media.clone());
        vec![
            send_all(Message::MediaInfo(MediaInfoMsg { media, revision: self.media_revision, from_host: true })),
            Effect::Local(AuthorityNotice::StateChanged),
        ]
    }

    /// The host's own player reached the end of the media.
    pub fn handle_ended(&mut self, device_id: &str, now_host_ms: f64) -> Vec<Effect> {
        if self.ended || device_id != self.host_device_id {
            return vec![];
        }
        if self.state.phase_at(now_host_ms) != PlaybackPhase::Playing {
            return vec![];
        }
        let mut effects = self.cancel_barrier_and_pending(now_host_ms, "ended");
        let pos = self.clamp_pos(self.state.position_at(now_host_ms));
        let rate = self.state.base_rate;
        self.state.previous = None;
        self.state.scheduled = None;
        self.state.interim_phase = None;
        self.state.current = TimelineSegment::new(now_host_ms, pos, rate, false);
        self.state.phase = PlaybackPhase::Ended;
        self.state.buffering = None;
        self.state.pause_reason = Some(PauseInfo { reason: PauseReason::User, by_device_id: Some(self.host_device_id.clone()), by_name: Some(self.host_name.clone()) });
        self.bump();
        let pause_cmd = ScheduledCommand {
            command_id: generate_command_id(),
            sequence: self.next_sequence(),
            session_epoch: self.epoch,
            media_revision: self.media_revision,
            state_revision: self.state.state_revision,
            action: CommandAction::Pause,
            target_position_ms: pos,
            playback_rate: rate,
            execute_at_host_ms: now_host_ms,
            countdown_ms: 0,
            issued_by: Some(self.host_device_id.clone()),
            issued_by_name: Some(self.host_name.clone()),
            reason: Some("ended".into()),
        };
        self.last_command_id = Some(pause_cmd.command_id.clone());
        effects.push(send_all(Message::SchedulePause(ScheduledCommandMsg { command: pause_cmd.clone() })));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::LocalCommand(pause_cmd)));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    // ---------------------------------------------------------------------------------------
    // Media
    // ---------------------------------------------------------------------------------------

    /// Host loads (or replaces) the session media. All guests must match it again.
    pub fn set_media(&mut self, media: MediaDescriptor, now_host_ms: f64) -> Vec<Effect> {
        if self.ended {
            return vec![];
        }
        self.cancel_barrier_and_pending(now_host_ms, "media_changed");
        self.media_revision += 1;
        let duration_ms = media.duration_ms;
        let title = media.title.clone();
        self.media = Some(media);
        for g in self.guests.values_mut() {
            g.match_state = MediaMatchState::Unknown;
            g.match_result = None;
            g.offset_ms = 0.0;
            g.info.media_matched = false;
            g.info.ready = false;
        }
        self.state.media_id = Some(format!("{}-r{}", self.session_id, self.media_revision));
        self.state.media_revision = self.media_revision;
        self.state.duration_ms = duration_ms;
        self.state.phase = PlaybackPhase::Paused;
        self.state.current = TimelineSegment::new(now_host_ms, 0.0, 1.0, false);
        self.state.previous = None;
        self.state.interim_phase = None;
        self.state.base_rate = 1.0;
        self.state.scheduled = None;
        self.state.buffering = None;
        self.state.pause_reason = Some(PauseInfo { reason: PauseReason::MediaLoading, by_device_id: Some(self.host_device_id.clone()), by_name: Some(self.host_name.clone()) });
        self.bump();

        let mut effects = vec![
            send_all(Message::MediaInfo(MediaInfoMsg { media: self.media.clone().expect("just set"), revision: self.media_revision, from_host: true })),
            send_all(Message::StateSnapshot(StateSnapshot { state: self.state.clone(), host_time_ms: now_host_ms, acked_command_id: None })),
            Effect::Local(AuthorityNotice::StateChanged),
            Effect::Local(AuthorityNotice::Notice { code: "media_loaded".into(), message: title }),
        ];
        effects.extend(self.broadcast_session_info());
        effects
    }

    /// A guest reports its local media descriptor for the current revision.
    pub fn handle_guest_media(&mut self, device_id: &str, msg: MediaInfoMsg, now_host_ms: f64) -> Vec<Effect> {
        let Some(host_media) = self.media.clone() else { return vec![] };
        if msg.revision != self.media_revision || msg.from_host {
            return vec![];
        }
        let result = evaluate_match(&host_media, &msg.media);
        let Some(guest) = self.guests.get_mut(device_id) else { return vec![] };
        guest.info.media_matched = result.status.is_timeline_compatible();
        guest.info.last_seen_host_ms = now_host_ms;
        guest.match_result = Some(result.clone());
        guest.match_state = match result.status {
            MatchStatus::Exact | MatchStatus::Equivalent | MatchStatus::Probable => MediaMatchState::Compatible,
            MatchStatus::OffsetRequired | MatchStatus::Unverified => MediaMatchState::NeedsConfirmation,
            MatchStatus::DifferentCut | MatchStatus::Mismatch => MediaMatchState::Incompatible,
        };
        if result.status.is_timeline_compatible() {
            guest.offset_ms = 0.0;
        }
        vec![
            send_to(device_id, Message::MediaMatch(MediaMatchMsg { revision: self.media_revision, result: result.clone() })),
            Effect::Local(AuthorityNotice::MediaMatchUpdated { device_id: device_id.to_string(), result }),
            Effect::Local(AuthorityNotice::StateChanged),
        ]
    }

    /// Host manually confirms a guest's media (optionally with a constant timeline offset).
    /// `offset_ms` is added to the session position to obtain the guest's local position.
    pub fn host_confirm_match(&mut self, device_id: &str, offset_ms: f64) -> Vec<Effect> {
        let Some(guest) = self.guests.get_mut(device_id) else { return vec![] };
        let revision = self.media_revision;
        guest.offset_ms = offset_ms;
        guest.info.media_matched = true;
        guest.match_state = MediaMatchState::Confirmed;
        let mut result = guest.match_result.clone().unwrap_or(MediaMatchResult {
            status: MatchStatus::Probable,
            score: 60,
            duration_delta_ms: None,
            suggested_offset_ms: offset_ms,
            timeline_compatible: true,
            warnings: vec![],
            reasons: vec![],
        });
        result.status = MatchStatus::Probable;
        result.timeline_compatible = true;
        result.suggested_offset_ms = offset_ms;
        result.reasons.push("confirmed manually by host".into());
        guest.match_result = Some(result.clone());
        vec![
            send_to(device_id, Message::MediaMatch(MediaMatchMsg { revision, result })),
            Effect::Local(AuthorityNotice::StateChanged),
        ]
    }

    // ---------------------------------------------------------------------------------------
    // Participants
    // ---------------------------------------------------------------------------------------

    pub fn auth_result(&self, accepted: bool, pending: bool, reason: Option<String>, role: Option<Role>, now_host_ms: f64) -> AuthResult {
        AuthResult {
            accepted,
            pending,
            reason,
            role,
            session_id: self.session_id.clone(),
            epoch: self.epoch,
            host_device_id: self.host_device_id.clone(),
            host_name: self.host_name.clone(),
            control_mode: self.control_mode,
            buffering_policy: self.buffering_policy,
            state: Some(self.state.clone()),
            media: self.media.clone(),
            participants: self.participants(),
            server_time_ms: now_host_ms,
        }
    }

    pub fn session_info(&self) -> SessionInfo {
        SessionInfo {
            session_id: self.session_id.clone(),
            epoch: self.epoch,
            host: self.host_participant(),
            participants: self.participants(),
            control_mode: self.control_mode,
            buffering_policy: self.buffering_policy,
            media: self.media.clone(),
            state: self.state.clone(),
        }
    }

    pub fn snapshot(&self, now_host_ms: f64) -> StateSnapshot {
        StateSnapshot { state: self.state.clone(), host_time_ms: now_host_ms, acked_command_id: self.last_command_id.clone() }
    }

    fn broadcast_session_info(&self) -> Vec<Effect> {
        vec![send_all(Message::SessionInfo(self.session_info()))]
    }

    /// A guest passed authentication and joined (new or reconnect).
    pub fn guest_joined(&mut self, device_id: &str, name: &str, reconnected: bool, now_host_ms: f64) -> Vec<Effect> {
        if self.ended {
            return vec![];
        }
        let name = crate::security::sanitize_display_name(name);
        let existed = self.guests.contains_key(device_id);
        if let Some(g) = self.guests.get_mut(device_id) {
            g.info.connected = true;
            g.info.name = name.clone();
            g.info.last_seen_host_ms = now_host_ms;
            g.info.ready = false;
        } else {
            self.guests.insert(
                device_id.to_string(),
                GuestState {
                    info: Participant {
                        device_id: device_id.to_string(),
                        name: name.clone(),
                        role: Role::Guest,
                        connected: true,
                        ready: false,
                        control_granted: false,
                        media_matched: false,
                        joined_host_ms: now_host_ms,
                        last_seen_host_ms: now_host_ms,
                        telemetry: None,
                    },
                    seq_guard: SeqGuard::new(),
                    match_state: MediaMatchState::Unknown,
                    match_result: None,
                    offset_ms: 0.0,
                },
            );
        }
        let mut effects = vec![Effect::Local(AuthorityNotice::ParticipantJoined { device_id: device_id.to_string(), name: name.clone() })];
        if !reconnected && !existed {
            effects.push(Effect::Local(AuthorityNotice::Notice { code: "guest_joined".into(), message: name }));
        }
        if let Some(media) = &self.media {
            effects.push(send_to(device_id, Message::MediaInfo(MediaInfoMsg { media: media.clone(), revision: self.media_revision, from_host: true })));
            effects.push(send_to(device_id, Message::StateSnapshot(self.snapshot(now_host_ms))));
        }
        if let Some(bctx) = &self.barrier {
            if bctx.barrier.is_open() {
                let prep = PrepareRequest {
                    prep_id: bctx.barrier.prep_id.clone(),
                    media_revision: bctx.barrier.media_revision,
                    action: bctx.barrier.action,
                    target_position_ms: bctx.barrier.target_position_ms,
                    base_rate: bctx.barrier.base_rate,
                    deadline_host_ms: bctx.barrier.deadline_host_ms,
                };
                if bctx.barrier.required.contains(device_id) {
                    effects.push(send_to(device_id, Message::Prepare(PrepareMsg { prep })));
                }
            }
        }
        effects.push(send_all(Message::SessionInfo(self.session_info())));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    /// A guest disconnected or left.
    pub fn guest_left(&mut self, device_id: &str, reason: Option<String>, now_host_ms: f64) -> Vec<Effect> {
        let Some(g) = self.guests.get_mut(device_id) else { return vec![] };
        if !g.info.connected {
            return vec![];
        }
        g.info.connected = false;
        g.info.ready = false;
        g.info.control_granted = false;
        let name = g.info.name.clone();
        let mut effects = vec![Effect::Local(AuthorityNotice::ParticipantLeft { device_id: device_id.to_string(), name, reason })];
        // Barrier: a departed device is no longer required.
        let mut barrier_completed = false;
        if let Some(bctx) = &mut self.barrier {
            if bctx.barrier.is_open() {
                bctx.barrier.remove_device(device_id);
                barrier_completed = bctx.barrier.is_complete();
            }
        }
        if barrier_completed {
            effects.extend(self.finish_barrier(now_host_ms));
        }
        // Buffering wait: if we were waiting (only) for this device, resume.
        if self.state.phase == PlaybackPhase::Buffering {
            if let Some(b) = self.state.buffering.clone() {
                if b.waiting_for.iter().all(|d| d == device_id) {
                    let pos = b.position_ms;
                    let effects2 = self.start_resume_after_buffering(pos, now_host_ms, None, None);
                    effects.extend(effects2);
                }
            }
        }
        effects.push(send_all(Message::SessionInfo(self.session_info())));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    /// Remove a guest entirely (kick / invite revoked). Runtime closes the connection.
    pub fn kick_guest(&mut self, device_id: &str, reason: &str, now_host_ms: f64) -> Vec<Effect> {
        let mut effects = vec![send_to(device_id, Message::SessionEnd(SessionEndMsg { reason: reason.to_string() }))];
        effects.extend(self.guest_left(device_id, Some(reason.to_string()), now_host_ms));
        self.guests.remove(device_id);
        effects
    }

    pub fn set_control_mode(&mut self, mode: ControlMode, now_host_ms: f64) -> Vec<Effect> {
        self.control_mode = mode;
        self.state.control_mode = mode;
        if mode != ControlMode::RequestControl {
            for g in self.guests.values_mut() {
                g.info.control_granted = false;
            }
        }
        let mut effects = self.broadcast_session_info();
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    pub fn grant_control(&mut self, device_id: &str, grant: bool, now_host_ms: f64) -> Vec<Effect> {
        let Some(g) = self.guests.get_mut(device_id) else { return vec![] };
        g.info.control_granted = grant;
        g.info.last_seen_host_ms = now_host_ms;
        let mut effects = vec![Effect::Local(AuthorityNotice::ControlChanged { device_id: device_id.to_string(), granted: grant })];
        effects.extend(self.broadcast_session_info());
        effects
    }

    pub fn set_buffering_policy(&mut self, policy: BufferingPolicy, now_host_ms: f64) -> Vec<Effect> {
        self.buffering_policy = policy;
        self.state.buffering_policy = policy;
        let mut effects = self.broadcast_session_info();
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    // ---------------------------------------------------------------------------------------
    // Permissions
    // ---------------------------------------------------------------------------------------

    fn can_guest_playback(&self, device_id: &str, intent: &UserIntent) -> Result<(), DenyReason> {
        let Some(g) = self.guests.get(device_id) else { return Err(DenyReason::UnknownDevice) };
        if !g.info.connected {
            return Err(DenyReason::NotConnected);
        }
        match self.control_mode {
            ControlMode::HostOnly => Err(DenyReason::NotPermitted),
            ControlMode::GuestViewOnly => {
                if intent.affects_playback() {
                    Err(DenyReason::ViewOnly)
                } else {
                    Ok(())
                }
            }
            ControlMode::RequestControl => {
                if intent.affects_playback() && !g.info.control_granted {
                    Err(DenyReason::ControlNotGranted)
                } else {
                    Ok(())
                }
            }
            ControlMode::Shared => Ok(()),
        }
    }

    fn check_partner_media(&self) -> Result<(), DenyReason> {
        if !self.config.media_mismatch_blocks_play || self.media.is_none() {
            return Ok(());
        }
        for g in self.guests.values().filter(|g| g.info.connected) {
            if !g.match_state.allows_playback() {
                return match g.match_state {
                    MediaMatchState::Incompatible => Err(DenyReason::MediaIncompatible),
                    _ => Err(DenyReason::PartnerMediaNotReady),
                };
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------------------------------
    // Intents
    // ---------------------------------------------------------------------------------------

    pub fn handle_intent(&mut self, from_device: &str, intent: UserIntent, now_host_ms: f64) -> Vec<Effect> {
        if self.ended {
            return vec![];
        }
        let is_host = from_device == self.host_device_id;
        let (from_name, device_label) = if is_host {
            (self.host_name.clone(), self.host_name.clone())
        } else {
            match self.guests.get(from_device) {
                Some(g) if g.info.connected => (g.info.name.clone(), g.info.device_id.clone()),
                Some(_) => return self.deny(from_device, intent, DenyReason::NotConnected),
                None => return self.deny(from_device, intent, DenyReason::UnknownDevice),
            }
        };
        let label_opt = if is_host { None } else { Some(device_label) };

        // Non-playback intents.
        match &intent {
            UserIntent::Reaction { kind } => {
                let clean: String = kind.chars().filter(|c| c.is_alphanumeric()).take(16).collect();
                if clean.is_empty() {
                    return vec![];
                }
                let pos = self.state.position_at(now_host_ms);
                let effects = vec![
                    Effect::Local(AuthorityNotice::Reaction { device_id: from_device.to_string(), name: from_name.clone(), kind: clean.clone() }),
                    send_all(Message::Reaction(ReactionMsg { kind: clean, position_ms: pos, from_name: Some(from_name) })),
                ];
                return effects;
            }
            UserIntent::Chat { text } => {
                let Some(clean) = clean_chat_text(text) else {
                    return vec![];
                };
                // Anti-spam: at most 5 messages per rolling 5 s window and at least 400 ms
                // between two consecutive messages from the same device. Excess messages are
                // dropped silently (no notice — flooding would otherwise spam the byline).
                const CHAT_WINDOW_MS: f64 = 5_000.0;
                const CHAT_MIN_INTERVAL_MS: f64 = 400.0;
                const CHAT_MAX_PER_WINDOW: usize = 5;
                let recent = self.chat_recent.entry(from_device.to_string()).or_default();
                recent.retain(|t| now_host_ms - *t < CHAT_WINDOW_MS);
                let too_fast = recent.last().map(|t| now_host_ms - *t < CHAT_MIN_INTERVAL_MS).unwrap_or(false);
                if too_fast || recent.len() >= CHAT_MAX_PER_WINDOW {
                    return vec![];
                }
                recent.push(now_host_ms);
                let from_device_id = from_device.to_string();
                return vec![
                    Effect::Local(AuthorityNotice::Chat { device_id: from_device_id.clone(), name: from_name.clone(), text: clean.clone() }),
                    send_all(Message::Chat(ChatMsg {
                        text: clean,
                        from_name: Some(from_name),
                        from_device_id: Some(from_device_id),
                    })),
                ];
            }
            UserIntent::RequestControl => {
                if is_host {
                    return vec![];
                }
                return vec![Effect::Local(AuthorityNotice::ControlRequested { device_id: from_device.to_string(), name: from_name })];
            }
            UserIntent::ReleaseControl => {
                if !is_host {
                    if let Some(g) = self.guests.get_mut(from_device) {
                        g.info.control_granted = false;
                    }
                    let mut effects = vec![Effect::Local(AuthorityNotice::ControlChanged { device_id: from_device.to_string(), granted: false })];
                    effects.extend(self.broadcast_session_info());
                    return effects;
                }
                return vec![];
            }
            UserIntent::ReadyToResume => {
                return vec![Effect::Local(AuthorityNotice::Notice { code: "ready_to_resume".into(), message: from_name })];
            }
            _ => {}
        }

        if !is_host {
            if let Err(reason) = self.can_guest_playback(from_device, &intent) {
                return self.deny(from_device, intent, reason);
            }
        }

        // Player-affecting intents require media.
        if self.media.is_none() {
            return self.deny(from_device, intent, DenyReason::NoMedia);
        }

        match intent {
            UserIntent::Play => self.intent_play(label_opt, from_name, now_host_ms),
            UserIntent::Pause => self.intent_pause(label_opt, from_name, PauseReason::User, now_host_ms),
            UserIntent::TogglePlay => {
                if self.state.phase_at(now_host_ms) == PlaybackPhase::Playing {
                    self.intent_pause(label_opt, from_name, PauseReason::User, now_host_ms)
                } else {
                    self.intent_play(label_opt, from_name, now_host_ms)
                }
            }
            UserIntent::Seek { position_ms } => self.intent_seek(position_ms, label_opt, from_name, now_host_ms),
            UserIntent::SeekBy { delta_ms } => {
                let target = self.state.position_at(now_host_ms) + delta_ms;
                self.intent_seek(target, label_opt, from_name, now_host_ms)
            }
            UserIntent::SetRate { rate } => self.intent_set_rate(rate, label_opt, from_name, now_host_ms),
            UserIntent::Intermission => self.intent_pause(label_opt, from_name, PauseReason::Intermission, now_host_ms),
            _ => vec![],
        }
    }

    fn deny(&self, device_id: &str, intent: UserIntent, reason: DenyReason) -> Vec<Effect> {
        vec![Effect::Local(AuthorityNotice::IntentDenied { device_id: device_id.to_string(), intent, reason })]
    }

    fn has_guests(&self) -> bool {
        self.guests.values().any(|g| g.info.connected)
    }

    fn required_devices(&self) -> Vec<String> {
        let mut req = vec![self.host_device_id.clone()];
        req.extend(self.guests.values().filter(|g| g.info.connected).map(|g| g.info.device_id.clone()));
        req
    }

    fn cancel_barrier_and_pending(&mut self, now_host_ms: f64, reason: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut cancel_cmd: Option<String> = None;
        if let Some(bctx) = self.barrier.take() {
            let prep_id = bctx.barrier.prep_id.clone();
            effects.push(send_all(Message::Cancel(CancelMsg { target_command_id: None, prep_id: Some(prep_id.clone()), reason: reason.to_string() })));
            effects.push(Effect::Local(AuthorityNotice::BarrierFailed { prep_id, reason: reason.to_string(), missing: vec![] }));
        }
        if let Some(cmd) = &self.state.scheduled {
            cancel_cmd = Some(cmd.command_id.clone());
            effects.push(send_all(Message::Cancel(CancelMsg { target_command_id: Some(cmd.command_id.clone()), prep_id: None, reason: reason.to_string() })));
            effects.push(Effect::Local(AuthorityNotice::CommandCancelled { command_id: cmd.command_id.clone(), reason: reason.to_string() }));
        }
        if cancel_cmd.is_some() {
            // If the cancelled command had not executed yet, make sure the timeline reflects the
            // pre-command state, not the future one.
            self.state.settle_to_pre_command(now_host_ms);
        }
        effects
    }

    fn intent_play(&mut self, by_device: Option<String>, by_name: String, now_host_ms: f64) -> Vec<Effect> {
        // Already counting down to play? (A pending seek/rate change is superseded below.)
        if self.state.is_pending_at(now_host_ms) {
            if let Some(cmd) = &self.state.scheduled {
                if matches!(cmd.action, CommandAction::Play | CommandAction::Resume) {
                    return vec![];
                }
            }
        }
        // A pending (not yet executed) seek/rate change is folded into the new Play target so a
        // quick Pause → Seek → Play sequence never loses the seek.
        let mut target = self.state.position_at(now_host_ms);
        let mut rate = self.state.base_rate;
        if let Some(cmd) = &self.state.scheduled {
            if now_host_ms < cmd.execute_at_host_ms {
                match cmd.action {
                    CommandAction::Seek => {
                        target = cmd.target_position_ms;
                        rate = cmd.playback_rate;
                    }
                    CommandAction::SetRate => {
                        target = self.state.position_at(cmd.execute_at_host_ms);
                        rate = cmd.playback_rate;
                    }
                    _ => {}
                }
            }
        }
        match self.state.phase {
            PlaybackPhase::Playing => {
                // Already playing: nothing to do; refresh the requester with a snapshot.
                return vec![send_all(Message::StateSnapshot(self.snapshot(now_host_ms)))];
            }
            PlaybackPhase::Ended => return vec![Effect::Local(AuthorityNotice::Notice { code: "ended".into(), message: "playback ended".into() })],
            PlaybackPhase::Idle => return vec![],
            _ => {}
        }
        let target = self.clamp_pos(target);
        if self.has_guests() {
            if let Err(reason) = self.check_partner_media() {
                return vec![Effect::Local(AuthorityNotice::IntentDenied { device_id: by_device.unwrap_or_else(|| self.host_device_id.clone()), intent: UserIntent::Play, reason })];
            }
            let action = if matches!(self.state.phase, PlaybackPhase::Buffering) { PrepareAction::Resume } else { PrepareAction::StartPlayback };
            self.start_barrier(action, target, rate, now_host_ms, false, by_device, Some(by_name))
        } else {
            let was_buffering = self.state.pause_reason.as_ref().map(|p| p.reason == PauseReason::Buffering).unwrap_or(false) || self.state.phase == PlaybackPhase::Buffering;
            let action = if was_buffering { CommandAction::Resume } else { CommandAction::Play };
            self.commit_immediate_command(action, target, rate, now_host_ms, 0, by_device, Some(by_name), None)
        }
    }

    fn intent_pause(&mut self, by_device: Option<String>, by_name: String, reason: PauseReason, now_host_ms: f64) -> Vec<Effect> {
        let mut effects = self.cancel_barrier_and_pending(now_host_ms, "paused");
        let pos = self.clamp_pos(self.state.position_at(now_host_ms));
        let pause = PauseInfo { reason, by_device_id: by_device.clone(), by_name: Some(by_name.clone()) };
        self.state.freeze_paused(now_host_ms, Some(pause), PlaybackPhase::Paused);
        self.state.base_rate = self.state.base_rate.clamp(MIN_RATE, MAX_RATE);
        self.bump();
        let cmd = ScheduledCommand {
            command_id: generate_command_id(),
            sequence: self.next_sequence(),
            session_epoch: self.epoch,
            media_revision: self.media_revision,
            state_revision: self.state.state_revision,
            action: CommandAction::Pause,
            target_position_ms: pos,
            playback_rate: self.state.base_rate,
            execute_at_host_ms: now_host_ms,
            countdown_ms: 0,
            issued_by: by_device,
            issued_by_name: Some(by_name),
            reason: Some(match reason {
                PauseReason::Intermission => "intermission".into(),
                _ => "pause".into(),
            }),
        };
        self.last_command_id = Some(cmd.command_id.clone());
        effects.push(send_all(Message::SchedulePause(ScheduledCommandMsg { command: cmd.clone() })));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::LocalCommand(cmd)));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    fn intent_seek(&mut self, position_ms: f64, by_device: Option<String>, by_name: String, now_host_ms: f64) -> Vec<Effect> {
        if !position_ms.is_finite() || position_ms < 0.0 || position_ms > 3_600_000_000.0 {
            return vec![Effect::Local(AuthorityNotice::IntentDenied { device_id: by_device.unwrap_or_else(|| self.host_device_id.clone()), intent: UserIntent::Seek { position_ms }, reason: DenyReason::PositionOutOfRange })];
        }
        let target = self.clamp_pos(position_ms);
        let was_playing = self.state.playing_at(now_host_ms) || (self.state.phase == PlaybackPhase::Preparing);
        // A seek while a countdown/barrier is pending always supersedes it.
        let mut effects = if self.barrier.is_some() || self.state.scheduled.is_some() {
            self.cancel_barrier_and_pending(now_host_ms, "superseded_by_seek")
        } else {
            vec![]
        };
        if self.has_guests() && was_playing {
            effects.extend(self.start_barrier(PrepareAction::Seek, target, self.state.base_rate, now_host_ms, false, by_device, Some(by_name)));
        } else {
            effects.extend(self.commit_immediate_command(CommandAction::Seek, target, self.state.base_rate, now_host_ms, 0, by_device, Some(by_name), None));
        }
        effects
    }

    fn intent_set_rate(&mut self, rate: f64, by_device: Option<String>, by_name: String, now_host_ms: f64) -> Vec<Effect> {
        if !rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
            return vec![Effect::Local(AuthorityNotice::IntentDenied { device_id: by_device.unwrap_or_else(|| self.host_device_id.clone()), intent: UserIntent::SetRate { rate }, reason: DenyReason::RateOutOfRange })];
        }
        let was_playing = self.state.phase_at(now_host_ms) == PlaybackPhase::Playing;
        if self.has_guests() && was_playing && self.barrier.is_none() {
            let target = self.state.position_at(now_host_ms);
            self.start_barrier(PrepareAction::RateChange, target, rate, now_host_ms, false, by_device, Some(by_name))
        } else {
            self.commit_immediate_command(CommandAction::SetRate, self.state.position_at(now_host_ms), rate, now_host_ms, 0, by_device, Some(by_name), None)
        }
    }

    fn next_sequence(&mut self) -> u64 {
        self.command_sequence += 1;
        self.command_sequence
    }

    fn start_barrier(
        &mut self,
        action: PrepareAction,
        target_position_ms: f64,
        base_rate: f64,
        now_host_ms: f64,
        after_buffering: bool,
        by_device: Option<String>,
        by_name: Option<String>,
    ) -> Vec<Effect> {
        let mut effects = self.cancel_barrier_and_pending(now_host_ms, "superseded");
        let prep_id = generate_prep_id();
        let deadline = now_host_ms + self.config.prep_timeout_ms;
        let prep = PrepareRequest {
            prep_id: prep_id.clone(),
            media_revision: self.media_revision,
            action,
            target_position_ms: self.clamp_pos(target_position_ms),
            base_rate: base_rate.clamp(MIN_RATE, MAX_RATE),
            deadline_host_ms: deadline,
        };
        let was_playing = self.state.playing_at(now_host_ms);
        let required = self.required_devices();
        let barrier = ReadyBarrier::new(&prep_id, self.media_revision, action, prep.target_position_ms, prep.base_rate, required, now_host_ms, deadline);
        self.barrier = Some(BarrierContext { barrier, was_playing, after_buffering, requested_by: by_device.clone(), requested_by_name: by_name.clone() });
        for g in self.guests.values_mut() {
            g.info.ready = false;
        }
        // Freeze the session timeline at the target while devices prepare.
        self.state.previous = None;
        self.state.interim_phase = None;
        self.state.scheduled = None;
        self.state.current = TimelineSegment::new(now_host_ms, prep.target_position_ms, prep.base_rate, false);
        self.state.phase = PlaybackPhase::Preparing;
        self.state.base_rate = prep.base_rate;
        self.state.buffering = None;
        self.state.pause_reason = None;
        self.bump();
        effects.push(send_all(Message::Prepare(PrepareMsg { prep: prep.clone() })));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::LocalPrepare(prep)));
        effects.push(Effect::Local(AuthorityNotice::BarrierStarted { prep_id, action }));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    /// Guest (or the host's own runtime) reports readiness for a barrier.
    pub fn handle_ready(&mut self, device_id: &str, msg: ReadyMsg, now_host_ms: f64) -> Vec<Effect> {
        if self.ended {
            return vec![];
        }
        if !msg.ready {
            return self.handle_not_ready(device_id, NotReadyMsg { prep_id: msg.prep_id, media_revision: msg.media_revision, reason: "declined".into() }, now_host_ms);
        }
        let Some(bctx) = self.barrier.as_mut() else { return vec![] };
        let report = ReadyReport {
            device_id: device_id.to_string(),
            prep_id: msg.prep_id.clone(),
            media_revision: msg.media_revision,
            position_ms: msg.position_ms,
            buffered_ms: msg.buffered_ms,
            host_time_ms: now_host_ms,
        };
        let verdict = bctx.barrier.mark_ready(report, now_host_ms);
        match verdict {
            ReadyVerdict::Recorded => {
                let mut effects = Vec::new();
                if let Some(g) = self.guests.get_mut(device_id) {
                    g.info.ready = true;
                    g.info.last_seen_host_ms = now_host_ms;
                }
                effects.push(send_all(Message::SessionInfo(self.session_info())));
                effects.push(Effect::Local(AuthorityNotice::StateChanged));
                effects
            }
            ReadyVerdict::Complete => {
                if let Some(g) = self.guests.get_mut(device_id) {
                    g.info.ready = true;
                }
                self.finish_barrier(now_host_ms)
            }
            ReadyVerdict::Declined => self.fail_barrier(now_host_ms, "declined", vec![device_id.to_string()]),
            ReadyVerdict::Duplicate | ReadyVerdict::Stale(_) | ReadyVerdict::Closed | ReadyVerdict::UnknownDevice => vec![],
        }
    }

    pub fn handle_not_ready(&mut self, device_id: &str, msg: NotReadyMsg, now_host_ms: f64) -> Vec<Effect> {
        let Some(bctx) = self.barrier.as_mut() else { return vec![] };
        match bctx.barrier.mark_declined(device_id, &msg.prep_id, msg.media_revision) {
            ReadyVerdict::Declined => self.fail_barrier(now_host_ms, &format!("not_ready: {}", msg.reason), vec![device_id.to_string()]),
            _ => vec![],
        }
    }

    fn fail_barrier(&mut self, now_host_ms: f64, reason: &str, missing: Vec<String>) -> Vec<Effect> {
        let Some(bctx) = self.barrier.take() else { return vec![] };
        let prep_id = bctx.barrier.prep_id.clone();
        let pos = bctx.barrier.target_position_ms;
        let mut effects = vec![send_all(Message::Cancel(CancelMsg { target_command_id: None, prep_id: Some(prep_id.clone()), reason: reason.to_string() }))];
        if let Some(g) = self.guests.values_mut().find(|g| missing.contains(&g.info.device_id)) {
            g.info.ready = false;
        }
        // Revert the session to a paused state at the prepared position.
        self.state.phase = PlaybackPhase::Paused;
        self.state.current = TimelineSegment::new(now_host_ms, pos, bctx.barrier.base_rate, false);
        self.state.previous = None;
        self.state.interim_phase = None;
        self.state.scheduled = None;
        self.state.pause_reason = Some(PauseInfo { reason: PauseReason::BarrierFailed, by_device_id: None, by_name: None });
        self.bump();
        effects.push(Effect::Local(AuthorityNotice::BarrierFailed { prep_id, reason: reason.to_string(), missing }));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    fn finish_barrier(&mut self, now_host_ms: f64) -> Vec<Effect> {
        let Some(bctx) = self.barrier.take() else { return vec![] };
        let barrier = bctx.barrier;
        let lead = self.lead_ms(true);
        let (countdown_ms, command_action, exec_offset) = match barrier.action {
            PrepareAction::StartPlayback | PrepareAction::Resume => {
                let cd = if bctx.after_buffering { self.config.barrier_resume_countdown_ms } else { self.config.network_countdown_ms };
                (cd, CommandAction::Play, lead as f64 + cd as f64)
            }
            PrepareAction::Seek => (0u32, CommandAction::Seek, lead as f64),
            PrepareAction::RateChange | PrepareAction::Hold => (0u32, CommandAction::SetRate, lead as f64),
        };
        let exec = now_host_ms + exec_offset;
        let seq = self.next_sequence();
        let state_rev = self.state.state_revision + 1;
        let mut cmd = command_from_barrier(
            &barrier,
            generate_command_id(),
            seq,
            self.epoch,
            state_rev,
            exec,
            countdown_ms,
            bctx.was_playing,
            bctx.requested_by.clone(),
            bctx.requested_by_name.clone(),
            if bctx.after_buffering { Some("resume_after_buffering".into()) } else { None },
        );
        cmd.action = command_action;
        let resulting = self.resulting_segment(&cmd, barrier.target_position_ms, barrier.base_rate, bctx.was_playing, now_host_ms);
        let result_phase = if resulting.playing { PlaybackPhase::Playing } else { PlaybackPhase::Paused };
        self.state.commit_scheduled(now_host_ms, cmd.clone(), resulting, result_phase);
        self.state.buffering = None;
        self.state.pause_reason = None;
        self.last_command_id = Some(cmd.command_id.clone());
        let mut effects = vec![Effect::Local(AuthorityNotice::BarrierCompleted { prep_id: barrier.prep_id.clone(), command_id: cmd.command_id.clone() })];
        effects.push(send_all(command_message(&cmd)));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::LocalCommand(cmd)));
        if bctx.after_buffering {
            effects.push(Effect::Local(AuthorityNotice::BufferingWaitEnded { resumed: true }));
        }
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    /// Compute the timeline segment produced by executing `cmd` at `cmd.execute_at_host_ms`.
    fn resulting_segment(&self, cmd: &ScheduledCommand, target_position_ms: f64, rate: f64, was_playing: bool, now_host_ms: f64) -> TimelineSegment {
        let exec = cmd.execute_at_host_ms;
        let pos = self.clamp_pos(target_position_ms);
        match cmd.action {
            CommandAction::Play | CommandAction::Resume => TimelineSegment::new(exec, pos, rate, true),
            CommandAction::Seek => TimelineSegment::new(exec, pos, rate, was_playing),
            CommandAction::SetRate => {
                // Keep the timeline continuous: where will the old timeline be at `exec`?
                let at_exec = self.clamp_pos(self.state.position_at(exec.max(now_host_ms)));
                TimelineSegment::new(exec, at_exec, rate, was_playing)
            }
            CommandAction::Pause => TimelineSegment::new(exec, pos, rate, false),
            CommandAction::LoadMedia => TimelineSegment::new(exec, pos, rate, false),
        }
    }

    /// Commit a command that executes `lead_ms` in the future (or immediately for pause).
    #[allow(clippy::too_many_arguments)]
    fn commit_immediate_command(
        &mut self,
        action: CommandAction,
        target_position_ms: f64,
        rate: f64,
        now_host_ms: f64,
        countdown_ms: u32,
        by_device: Option<String>,
        by_name: Option<String>,
        reason: Option<String>,
    ) -> Vec<Effect> {
        let mut effects = if action != CommandAction::Pause { self.cancel_barrier_and_pending(now_host_ms, "superseded") } else { vec![] };
        let with_guests = self.has_guests();
        let lead = self.lead_ms(with_guests) as f64;
        let exec = now_host_ms + lead + countdown_ms as f64;
        let was_playing = self.state.playing_at(now_host_ms);
        let seq = self.next_sequence();
        let state_rev = self.state.state_revision + 1;
        let cmd = ScheduledCommand {
            command_id: generate_command_id(),
            sequence: seq,
            session_epoch: self.epoch,
            media_revision: self.media_revision,
            state_revision: state_rev,
            action,
            target_position_ms: self.clamp_pos(target_position_ms),
            playback_rate: rate.clamp(MIN_RATE, MAX_RATE),
            execute_at_host_ms: exec,
            countdown_ms,
            issued_by: by_device,
            issued_by_name: by_name,
            reason,
        };
        let resulting = self.resulting_segment(&cmd, target_position_ms, rate, was_playing, now_host_ms);
        let result_phase = match action {
            CommandAction::Pause => PlaybackPhase::Paused,
            _ => if resulting.playing { PlaybackPhase::Playing } else { PlaybackPhase::Paused },
        };
        self.state.commit_scheduled(now_host_ms, cmd.clone(), resulting, result_phase);
        if action == CommandAction::Pause {
            self.state.pause_reason = Some(PauseInfo { reason: PauseReason::User, by_device_id: cmd.issued_by.clone(), by_name: cmd.issued_by_name.clone() });
        }
        self.last_command_id = Some(cmd.command_id.clone());
        effects.push(send_all(command_message(&cmd)));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::LocalCommand(cmd)));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    // ---------------------------------------------------------------------------------------
    // Buffering
    // ---------------------------------------------------------------------------------------

    pub fn handle_buffering_started(&mut self, device_id: &str, notice: BufferingNotice, now_host_ms: f64) -> Vec<Effect> {
        if self.ended || notice.media_revision != self.media_revision {
            return vec![];
        }
        let device_name = self.guests.get(device_id).map(|g| g.info.name.clone());
        if let Some(g) = self.guests.get_mut(device_id) {
            g.info.last_seen_host_ms = now_host_ms;
            if let Some(t) = g.info.telemetry.as_mut() {
                t.buffering = true;
            }
        }
        if self.buffering_policy == BufferingPolicy::Independent {
            return vec![Effect::Local(AuthorityNotice::Notice { code: "partner_buffering".into(), message: device_name.unwrap_or_else(|| device_id.to_string()) })];
        }
        // Strict: freeze the whole session at the shared safe position.
        if self.state.phase == PlaybackPhase::Buffering {
            // Already waiting: add this device to the waiting list.
            if let Some(b) = self.state.buffering.as_mut() {
                if !b.waiting_for.contains(&device_id.to_string()) {
                    b.waiting_for.push(device_id.to_string());
                }
            }
            return vec![Effect::Local(AuthorityNotice::StateChanged)];
        }
        let mut effects = Vec::new();
        if self.barrier.is_some() || self.state.scheduled.is_some() {
            effects.extend(self.cancel_barrier_and_pending(now_host_ms, "buffering"));
        }
        let pos = self.clamp_pos(self.state.position_at(now_host_ms));
        let rate = self.state.base_rate;
        self.state.freeze_paused(now_host_ms, Some(PauseInfo { reason: PauseReason::Buffering, by_device_id: Some(device_id.to_string()), by_name: device_name.clone() }), PlaybackPhase::Buffering);
        self.state.current = TimelineSegment::new(now_host_ms, pos, rate, false);
        self.state.buffering = Some(BufferingInfo {
            started_host_ms: now_host_ms,
            device_id: device_id.to_string(),
            device_name: device_name.clone(),
            position_ms: pos,
            buffered_ms: notice.buffered_ms,
            waiting_for: vec![device_id.to_string()],
        });
        self.state.scheduled = None;
        self.state.previous = None;
        self.state.interim_phase = None;
        self.bump();
        self.buffer_stuck_notified = false;
        let pause_cmd = ScheduledCommand {
            command_id: generate_command_id(),
            sequence: self.next_sequence(),
            session_epoch: self.epoch,
            media_revision: self.media_revision,
            state_revision: self.state.state_revision,
            action: CommandAction::Pause,
            target_position_ms: pos,
            playback_rate: rate,
            execute_at_host_ms: now_host_ms,
            countdown_ms: 0,
            issued_by: Some(device_id.to_string()),
            issued_by_name: device_name.clone(),
            reason: Some("buffering".into()),
        };
        self.last_command_id = Some(pause_cmd.command_id.clone());
        effects.push(send_all(Message::SchedulePause(ScheduledCommandMsg { command: pause_cmd.clone() })));
        effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        effects.push(Effect::Local(AuthorityNotice::LocalCommand(pause_cmd)));
        effects.push(Effect::Local(AuthorityNotice::BufferingWaitStarted { device_id: device_id.to_string(), position_ms: pos }));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    pub fn handle_buffering_ended(&mut self, device_id: &str, notice: BufferingNotice, now_host_ms: f64) -> Vec<Effect> {
        if self.ended || notice.media_revision != self.media_revision {
            return vec![];
        }
        if let Some(g) = self.guests.get_mut(device_id) {
            g.info.last_seen_host_ms = now_host_ms;
            if let Some(t) = g.info.telemetry.as_mut() {
                t.buffering = !notice.ready;
            }
        }
        if self.buffering_policy == BufferingPolicy::Independent {
            return vec![];
        }
        if self.state.phase != PlaybackPhase::Buffering {
            return vec![];
        }
        if !notice.ready {
            // Device still not ready: stay paused and update buffered amount.
            if let Some(b) = self.state.buffering.as_mut() {
                b.buffered_ms = notice.buffered_ms;
            }
            return vec![Effect::Local(AuthorityNotice::StateChanged)];
        }
        let pos = self.state.buffering.as_ref().map(|b| b.position_ms).unwrap_or_else(|| self.state.position_at(now_host_ms));
        let by = self.guests.get(device_id).map(|g| g.info.name.clone());
        self.start_resume_after_buffering(pos, now_host_ms, Some(device_id.to_string()), by)
    }

    fn start_resume_after_buffering(&mut self, pos: f64, now_host_ms: f64, by_device: Option<String>, by_name: Option<String>) -> Vec<Effect> {
        let buffering = self.state.buffering.take();
        self.state.phase = PlaybackPhase::Buffering; // keep phase while preparing; interim shows Buffering
        let phase_before = PlaybackPhase::Buffering;
        let mut effects = self.start_barrier(PrepareAction::Resume, pos, self.state.base_rate, now_host_ms, true, by_device, by_name);
        // While devices prepare for resume, the session still shows "Buffering".
        if self.barrier.is_some() {
            self.state.interim_phase = Some(phase_before);
            self.state.buffering = buffering;
        } else {
            // Host-local session: command committed immediately.
            let _ = self.state.buffering.take();
        }
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }

    // ---------------------------------------------------------------------------------------
    // Resync / telemetry / tick
    // ---------------------------------------------------------------------------------------

    pub fn handle_resync_request(&mut self, device_id: &str, req: ResyncRequest, now_host_ms: f64) -> Vec<Effect> {
        if self.ended || req.media_revision != self.media_revision {
            return vec![];
        }
        if let Some(g) = self.guests.get_mut(device_id) {
            g.info.last_seen_host_ms = now_host_ms;
        }
        if self.state.phase_at(now_host_ms) != PlaybackPhase::Playing || self.barrier.is_some() || self.state.scheduled.is_some() {
            // Just refresh the device with the current state.
            return vec![send_to(device_id, Message::StateSnapshot(self.snapshot(now_host_ms)))];
        }
        if !self.has_guests() {
            return vec![];
        }
        let target = self.state.position_at(now_host_ms);
        let name = self.guests.get(device_id).map(|g| g.info.name.clone());
        self.start_barrier(PrepareAction::Seek, target, self.state.base_rate, now_host_ms, false, Some(device_id.to_string()), name)
    }

    pub fn handle_telemetry(&mut self, device_id: &str, msg: TelemetryMsg, now_host_ms: f64) -> Vec<Effect> {
        let Some(g) = self.guests.get_mut(device_id) else { return vec![] };
        if !g.info.connected {
            return vec![];
        }
        g.info.last_seen_host_ms = now_host_ms;
        g.info.telemetry = Some(PartnerTelemetry {
            position_ms: msg.position_ms,
            playback_rate: msg.playback_rate,
            sent_at_host_ms: msg.sent_at_host_ms,
            buffered_ms: msg.buffered_ms,
            buffering: msg.buffering,
            dropped_frames: msg.dropped_frames,
            hwdec: msg.hwdec,
            player_state: msg.player_state,
            media_revision: msg.media_revision,
            last_command_id: msg.last_command_id,
            last_seq: msg.last_seq,
            received_host_ms: now_host_ms,
        });
        Vec::new()
    }

    pub fn handle_heartbeat(&mut self, device_id: &str, now_host_ms: f64) {
        if let Some(g) = self.guests.get_mut(device_id) {
            g.info.last_seen_host_ms = now_host_ms;
        }
    }

    pub fn handle_leave(&mut self, device_id: &str, reason: Option<String>, now_host_ms: f64) -> Vec<Effect> {
        self.guest_left(device_id, reason, now_host_ms)
    }

    /// Periodic housekeeping: barrier timeouts, settling scheduled commands, state broadcasts,
    /// degraded detection. Call this at least every ~250 ms.
    pub fn tick(&mut self, now_host_ms: f64) -> Vec<Effect> {
        if self.ended {
            return vec![];
        }
        let mut effects = Vec::new();

        // Barrier timeout.
        let barrier_expired = self.barrier.as_ref().map(|b| b.barrier.is_open() && b.barrier.is_expired(now_host_ms)).unwrap_or(false);
        if barrier_expired {
            let missing = self.barrier.as_ref().map(|b| b.barrier.missing()).unwrap_or_default();
            effects.extend(self.fail_barrier(now_host_ms, "timeout", missing));
        }

        // Settle a scheduled command once its execution instant has passed.
        if let Some(cmd) = &self.state.scheduled {
            if now_host_ms >= cmd.execute_at_host_ms {
                self.state.settle(now_host_ms);
            }
        }

        // Degraded detection for silent guests.
        let any_silent = self
            .guests
            .values()
            .filter(|g| g.info.connected)
            .any(|g| now_host_ms - g.info.last_seen_host_ms > self.config.degraded_after_ms);
        if any_silent != self.degraded {
            self.degraded = any_silent;
            effects.push(Effect::Local(AuthorityNotice::SessionDegraded { degraded: any_silent }));
        }

        // Stuck buffering notice.
        if self.state.phase == PlaybackPhase::Buffering && !self.buffer_stuck_notified {
            if let Some(b) = &self.state.buffering {
                if now_host_ms - b.started_host_ms > self.config.buffer_wait_notice_ms {
                    self.buffer_stuck_notified = true;
                    effects.push(Effect::Local(AuthorityNotice::BufferingWaitStuck { device_id: b.device_id.clone(), waited_ms: now_host_ms - b.started_host_ms }));
                }
            }
        }

        // Periodic state broadcast.
        if now_host_ms - self.last_broadcast_host_ms >= self.config.state_broadcast_interval_ms {
            self.last_broadcast_host_ms = now_host_ms;
            self.state.sequence += 1;
            effects.push(send_all(Message::StateSnapshot(self.snapshot(now_host_ms))));
        }
        effects
    }

    /// Host ends the session.
    pub fn end_session(&mut self, reason: &str, now_host_ms: f64) -> Vec<Effect> {
        if self.ended {
            return vec![];
        }
        let mut effects = self.cancel_barrier_and_pending(now_host_ms, reason);
        self.ended = true;
        self.state.phase = PlaybackPhase::Idle;
        self.state.current = TimelineSegment::new(now_host_ms, 0.0, 1.0, false);
        self.state.previous = None;
        self.state.scheduled = None;
        self.state.buffering = None;
        self.bump();
        effects.push(send_all(Message::SessionEnd(SessionEndMsg { reason: reason.to_string() })));
        effects.push(Effect::Local(AuthorityNotice::Notice { code: "session_ended".into(), message: reason.to_string() }));
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        effects
    }
}

fn command_message(cmd: &ScheduledCommand) -> Message {
    match cmd.action {
        CommandAction::Pause => Message::SchedulePause(ScheduledCommandMsg { command: cmd.clone() }),
        CommandAction::Play | CommandAction::Resume | CommandAction::LoadMedia => Message::SchedulePlay(ScheduledCommandMsg { command: cmd.clone() }),
        CommandAction::Seek => Message::Seek(ScheduledCommandMsg { command: cmd.clone() }),
        CommandAction::SetRate => Message::RateChange(ScheduledCommandMsg { command: cmd.clone() }),
    }
}

// ---------------------------------------------------------------------------------------------
// Host transfer (authority hand-off to an approved guest). See docs/PROTOCOL.md §"Host transfer".
// ---------------------------------------------------------------------------------------------

/// How long the proposed new host may take to answer `HostTransferPhase::Propose`.
pub const HOST_TRANSFER_PROPOSE_TIMEOUT_MS: f64 = 12_000.0;
/// Once the target accepted, the old host commits immediately; this bounds the wait for that.
pub const HOST_TRANSFER_COMMIT_TIMEOUT_MS: f64 = 8_000.0;
/// After activation, the new host accepts migrating participants presenting the migration
/// token for this long before the token is converted into a regular (approved) token.
pub const HOST_TRANSFER_MIGRATION_WINDOW_MS: f64 = 60_000.0;

impl SessionAuthority {
    /// Old-host side of the commit: freeze the timeline exactly at `now_host_ms`, detach every
    /// pending command/barrier, and produce the state that seeds the *next* authority (epoch + 1).
    /// After this call the old authority must never issue another command: the returned state is
    /// the single source of truth handed to the new host.
    pub fn commit_transfer_state(&mut self, now_host_ms: f64) -> (PlaybackState, Vec<Effect>) {
        let mut effects = self.cancel_barrier_and_pending(now_host_ms, "host_transfer");
        let pause = PauseInfo { reason: PauseReason::HostTransfer, by_device_id: None, by_name: None };
        self.state.freeze_paused(now_host_ms, Some(pause), PlaybackPhase::Paused);
        self.state.base_rate = self.state.base_rate.clamp(MIN_RATE, MAX_RATE);
        self.bump();
        let mut handed = self.state.clone();
        handed.epoch = self.epoch + 1;
        // The new authority continues strictly monotonic revision/sequence numbers.
        handed.state_revision += 1;
        handed.sequence += 1;
        handed.scheduled = None;
        handed.interim_phase = None;
        handed.previous = None;
        handed.buffering = None;
        effects.push(Effect::Local(AuthorityNotice::StateChanged));
        (handed, effects)
    }

    /// New-host side of the commit: adopt the transferred timeline into a freshly created
    /// authority (new epoch, new host) without changing the media identity/revision that the
    /// participants already have loaded. Guests are registered as they reconnect.
    pub fn restore_after_transfer(&mut self, media: Option<MediaDescriptor>, handed: PlaybackState, now_host_ms: f64) -> Vec<Effect> {
        self.cancel_barrier_and_pending(now_host_ms, "host_transfer");
        self.ended = false;
        self.degraded = false;
        self.buffer_stuck_notified = false;
        self.barrier = None;
        self.media = media;
        let mut st = handed;
        st.session_id = self.session_id.clone();
        st.epoch = self.epoch;
        st.control_mode = self.control_mode;
        st.buffering_policy = self.buffering_policy;
        // Keep the participants' media identity: they already have this revision loaded.
        self.media_revision = st.media_revision;
        st.media_id = match &self.media {
            Some(_) => Some(format!("{}-r{}", self.session_id, self.media_revision)),
            None => None,
        };
        st.state_revision = self.state.state_revision.max(st.state_revision).max(1);
        st.sequence = self.state.sequence.max(st.sequence);
        let pos = st.position_at(now_host_ms).max(0.0);
        st.phase = PlaybackPhase::Paused;
        st.current = TimelineSegment::new(now_host_ms, pos, st.base_rate, false);
        st.previous = None;
        st.scheduled = None;
        st.interim_phase = None;
        st.buffering = None;
        if st.pause_reason.is_none() {
            st.pause_reason = Some(PauseInfo { reason: PauseReason::HostTransfer, by_device_id: None, by_name: None });
        }
        if st.duration_ms.is_none() {
            st.duration_ms = self.media.as_ref().and_then(|m| m.duration_ms);
        }
        self.state = st;
        self.last_command_id = None;
        self.bump();
        vec![Effect::Local(AuthorityNotice::StateChanged)]
    }
}

/// Validation for host transfer messages (two-party feature): the target's `Accept` answer.
/// It must come from the chosen guest, bump the epoch and carry a usable handoff invite.
pub fn validate_host_transfer_accept(msg: &HostTransferMsg, current_epoch: u64, target_device: &str) -> Result<(), &'static str> {
    if msg.phase != HostTransferPhase::Accept {
        return Err("unexpected_phase");
    }
    if msg.new_host_device_id != target_device {
        return Err("wrong_target");
    }
    if msg.new_epoch != current_epoch + 1 {
        return Err("epoch_must_increment");
    }
    match &msg.handoff {
        Some(h) if !h.invite_code.is_empty() && h.invite_code.len() <= 2048 => Ok(()),
        _ => Err("missing_handoff"),
    }
}

/// Validation for host transfer `Propose` / `Abort` messages.
pub fn validate_host_transfer(msg: &HostTransferMsg, current_epoch: u64, current_host: &str, target_device: &str, target_connected: bool) -> Result<(), &'static str> {
    if !target_connected {
        return Err("target_not_connected");
    }
    if msg.new_host_device_id != target_device {
        return Err("wrong_target");
    }
    if msg.new_epoch != current_epoch + 1 {
        return Err("epoch_must_increment");
    }
    if current_host == target_device {
        return Err("already_host");
    }
    if let Some(state) = &msg.state {
        if state.epoch != current_epoch {
            return Err("state_epoch_mismatch");
        }
    }
    Ok(())
}
