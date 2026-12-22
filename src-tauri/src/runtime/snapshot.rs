//! UI snapshots built exclusively from real application state (no fabricated status).

use std::sync::Arc;

use cinema_core::manual::format_hms;
use cinema_core::protocol::{Participant, PrepareAction, Role};
use cinema_core::session::{GuestState, MediaMatchState, HOST_TRANSFER_COMMIT_TIMEOUT_MS, HOST_TRANSFER_PROPOSE_TIMEOUT_MS};
use cinema_core::state::{CommandAction, PlaybackPhase};
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_media::mpv::{PlayerStatus, VideoInfo};
use cinema_media::source::HlsVariant;

use crate::runtime::host::{host_phase, invite_ui};
use crate::runtime::media::kind_str;
use crate::state::*;
use crate::types::*;

pub fn action_name(action: CommandAction) -> &'static str {
    match action {
        CommandAction::Play => "play",
        CommandAction::Resume => "resume",
        CommandAction::Pause => "pause",
        CommandAction::Seek => "seek",
        CommandAction::SetRate => "set_rate",
        CommandAction::LoadMedia => "load_media",
    }
}

pub fn prep_action_name(action: PrepareAction) -> &'static str {
    match action {
        PrepareAction::StartPlayback => "start_playback",
        PrepareAction::Resume => "resume",
        PrepareAction::Seek => "seek",
        PrepareAction::RateChange => "rate_change",
        PrepareAction::Hold => "hold",
    }
}

fn match_state_name(s: MediaMatchState) -> &'static str {
    match s {
        MediaMatchState::Unknown => "unknown",
        MediaMatchState::Compatible => "compatible",
        MediaMatchState::NeedsConfirmation => "needs_confirmation",
        MediaMatchState::Incompatible => "incompatible",
        MediaMatchState::Confirmed => "confirmed",
    }
}

fn phase_text(p: SessionPhase) -> &'static str {
    match p {
        SessionPhase::Idle => "بدون نشست",
        SessionPhase::Connecting => "در حال اتصال…",
        SessionPhase::Authenticating => "در حال احراز هویت / انتظار تأیید میزبان…",
        SessionPhase::ClockCalibration => "کالیبراسیون ساعت مشترک…",
        SessionPhase::MediaMatching => "تطبیق فیلم…",
        SessionPhase::Preparing => "آماده‌سازی دستگاه‌ها برای اجرای هم‌زمان…",
        SessionPhase::WaitingForPartner => "در انتظار دستگاه مقابل…",
        SessionPhase::Ready => "آماده",
        SessionPhase::Countdown => "شمارش معکوس تا اجرای هم‌زمان",
        SessionPhase::Synchronized => "هم‌زمان‌شده",
        SessionPhase::Resyncing => "اصلاح اختلاف زمانی",
        SessionPhase::Reconnecting => "اتصال مجدد…",
        SessionPhase::Degraded => "ارتباط ناپایدار (DEGRADED)",
        SessionPhase::ManualFallback => "هم‌ترازی دستی",
        SessionPhase::Disconnected => "قطع شده",
        SessionPhase::Ended => "پایان‌یافته",
        SessionPhase::Error => "خطا / نیازمند اقدام",
    }
}

pub fn build_media_ui(core: &CoreState, status: Option<&PlayerStatus>) -> Option<MediaUi> {
    let l = core.loaded.as_ref()?;
    let video = status.map(|s| s.video.clone()).unwrap_or_else(VideoInfo::default);
    let tracks = status.map(|s| s.tracks.clone()).unwrap_or_default();
    Some(MediaUi {
        display_source: l.display_source.clone(),
        source_kind: kind_str(l.resolved.kind()).into(),
        title: l.title(),
        duration_ms: status.and_then(|s| s.duration_ms).or(l.duration_ms),
        loaded: l.started,
        network: l.network,
        seekable: l.seekable,
        is_live: l.is_live,
        video,
        tracks,
        hls_variants: l.hls_variants.clone().into_iter().map(|v| HlsVariant { ..v }).collect(),
        hls_bitrate: l.hls_bitrate.clone(),
        size_bytes: l.size_bytes(),
        fingerprint: l.descriptor.fingerprint.clone(),
        content_hash: l.descriptor.content_hash.clone(),
        full_hash_state: match l.full_hash_state {
            HashState::None => "none",
            HashState::Computing => "computing",
            HashState::Done => "done",
            HashState::Failed => "failed",
        }
        .into(),
        descriptor: Some(l.descriptor.clone()),
        probe: l.probe.clone(),
        from_remote_peer: l.from_remote_peer,
    })
}

fn to_partner_ui(p: &Participant, self_id: &str, now_host: f64, ref_position: Option<f64>, guest: Option<&GuestState>) -> PartnerUi {
    let is_self = p.device_id == self_id;
    let is_host = p.role == Role::Host;
    let (match_state, offset_ms) = match guest {
        Some(g) => (match_state_name(g.match_state).to_string(), g.offset_ms),
        None => {
            if is_host {
                ("host".to_string(), 0.0)
            } else {
                ("unknown".to_string(), 0.0)
            }
        }
    };
    let est = p.telemetry.as_ref().map(|t| t.estimated_position(now_host));
    let drift = match (est, ref_position) {
        (Some(e), Some(r)) if is_host => Some(e - r),
        (Some(e), Some(r)) if is_self => Some(e - r),
        _ => None,
    };
    PartnerUi {
        device_id: p.device_id.clone(),
        name: p.name.clone(),
        role: p.role,
        connected: p.connected,
        ready: p.ready,
        media_matched: p.media_matched,
        control_granted: p.control_granted,
        match_state,
        match_result: guest.and_then(|g| g.match_result.clone()),
        offset_ms,
        telemetry_position_ms: p.telemetry.as_ref().map(|t| t.position_ms),
        telemetry_buffering: p.telemetry.as_ref().map(|t| t.buffering).unwrap_or(false),
        telemetry_hwdec: p.telemetry.as_ref().map(|t| t.hwdec.clone()),
        telemetry_dropped_frames: p.telemetry.as_ref().map(|t| t.dropped_frames),
        telemetry_state: p.telemetry.as_ref().map(|t| t.player_state),
        estimated_position_ms: est,
        drift_ms: drift,
        last_seen_ms: if is_host && is_self { Some(0.0) } else { Some((now_host - p.last_seen_host_ms).max(0.0)) },
    }
}

fn host_session_ui(inner: &Arc<Inner>, core: &CoreState, h: &HostRuntime, wall: f64, stable: f64) -> SessionUi {
    let st = h.authority.state();
    let predicted = st.position_at(stable);
    let self_id = &core.device_id;
    let mut participants: Vec<PartnerUi> = Vec::new();
    // Host itself first.
    let host_p = h.authority.host_participant();
    participants.push(to_partner_ui(&host_p, self_id, stable, Some(predicted), None));
    for p in h.authority.participants() {
        if p.role == Role::Host {
            continue;
        }
        let g = h.authority.guest(&p.device_id);
        participants.push(to_partner_ui(&p, self_id, stable, Some(predicted), g));
    }
    // For host's own entry, telemetry comes from guests; show drift of the farthest guest as `drift_ms` of that partner.
    let partner = participants.iter().find(|p| p.role == Role::Guest && p.connected).or_else(|| participants.iter().find(|p| p.role == Role::Guest)).cloned();
    let barrier = h.authority.barrier().filter(|b| b.is_open()).map(|b| {
        let mut required: Vec<String> = b.required.iter().cloned().collect();
        required.sort();
        let mut ready: Vec<String> = b.ready.keys().cloned().collect();
        ready.sort();
        let host_ready = b.required.contains(self_id) && b.ready.contains_key(self_id);
        BarrierUi {
            prep_id: b.prep_id.clone(),
            action: prep_action_name(b.action).into(),
            target_position_ms: b.target_position_ms,
            required,
            ready,
            missing: b.missing(),
            deadline_host_ms: b.deadline_host_ms,
            is_host_ready: host_ready || !b.required.contains(self_id),
        }
    });
    let countdown = st.scheduled.as_ref().filter(|c| stable < c.execute_at_host_ms && st.is_pending_at(stable)).map(|cmd| CountdownUi {
        command_id: cmd.command_id.clone(),
        action: action_name(cmd.action).into(),
        execute_at_host_ms: cmd.execute_at_host_ms,
        countdown_ms: cmd.countdown_ms,
        remaining_ms: (cmd.execute_at_host_ms - stable).max(0.0),
        target_position_ms: cmd.target_position_ms,
        by_name: cmd.issued_by_name.clone(),
        reason: cmd.reason.clone(),
        preparing: h.authority.barrier_prep_id().is_some(),
    });
    let invite = invite_ui(core, h, wall);
    let port = h.ctl.local_addr.port();
    let net = NetUi { kind: h.net_kind.as_str().into(), bind_ip: h.bind_ip.clone(), port, addresses: h.addresses.clone(), relay_hint: None };
    let q = h.quality_sent;
    let clock_calibrated = true;
    let _ = inner;
    let effective_rate = core.last_follower_expected_rate.unwrap_or(st.base_rate * (1.0 + core.last_follower_correction));
    SessionUi {
        role: Role::Host,
        session_id: h.session_id.clone(),
        epoch: h.epoch,
        phase: host_phase(&h.authority, stable),
        participants,
        partner,
        control_mode: h.authority.control_mode(),
        buffering_policy: h.authority.buffering_policy(),
        state: Some(st.clone()),
        predicted_position_ms: predicted,
        base_rate: st.base_rate,
        clock_offset_ms: 0.0,
        rtt_ms: q.rtt_ms,
        jitter_ms: q.jitter_ms,
        uncertainty_ms: q.uncertainty_ms,
        clock_calibrated,
        drift_ms: core.last_follower_drift_ms,
        rate_correction: core.last_follower_correction,
        effective_rate,
        buffering: st.buffering.clone(),
        barrier,
        countdown,
        pending_guests: h.pending_guests.clone(),
        control_requests: h.control_requests.clone(),
        invite,
        net: Some(net),
        connected: true,
        auth_accepted: true,
        pending_approval: false,
        reconnect_attempt: None,
        next_retry_ms: None,
        host_media: h.authority.media().cloned(),
        media_required: false,
        match_result: None,
        local_media_matched: Some(h.authority.media().is_some()),
        media_revision: h.authority.media_revision(),
        degraded: h.authority.is_degraded(),
        manual_fallback_available: true,
        last_error: core.last_error.clone(),
        status_line: Some(phase_text(host_phase(&h.authority, stable)).to_string()),
        transfer: host_transfer_ui(h, stable),
    }
}

fn host_transfer_ui(h: &HostRuntime, stable: f64) -> Option<TransferUi> {
    let t = h.transfer.as_ref()?;
    let phase = match t.phase {
        TransferOutPhase::Proposed => "proposed",
        TransferOutPhase::Accepted => "committing",
    };
    Some(TransferUi {
        phase: phase.into(),
        new_host_device_id: t.target_device_id.clone(),
        new_host_name: t.target_name.clone(),
        new_epoch: t.new_epoch,
        remaining_ms: if t.phase == TransferOutPhase::Proposed {
            Some((HOST_TRANSFER_PROPOSE_TIMEOUT_MS - (stable - t.started_ms)).max(0.0))
        } else {
            Some((HOST_TRANSFER_COMMIT_TIMEOUT_MS - (stable - t.started_ms)).max(0.0))
        },
        can_cancel: t.phase == TransferOutPhase::Proposed,
    })
}

fn guest_transfer_ui(g: &GuestRuntime, mono: f64) -> Option<TransferUi> {
    let t = g.host_transfer_state.as_ref()?;
    if let Some(m) = &t.migration {
        return Some(TransferUi {
            phase: "migrating".into(),
            new_host_device_id: m.new_host_device_id.clone(),
            new_host_name: m.new_host_name.clone(),
            new_epoch: m.new_epoch,
            remaining_ms: None,
            can_cancel: false,
        });
    }
    if !t.target_is_me {
        return None;
    }
    if t.accepted {
        Some(TransferUi { phase: "preparing".into(), new_host_device_id: t.target_device_id.clone(), new_host_name: "شما".into(), new_epoch: t.new_epoch, remaining_ms: None, can_cancel: false })
    } else {
        Some(TransferUi {
            phase: "incoming".into(),
            new_host_device_id: t.target_device_id.clone(),
            new_host_name: t.from_host_name.clone(),
            new_epoch: t.new_epoch,
            remaining_ms: Some((HOST_TRANSFER_PROPOSE_TIMEOUT_MS - (mono - t.received_mono_ms)).max(0.0)),
            can_cancel: true,
        })
    }
}

fn guest_session_ui(inner: &Arc<Inner>, core: &CoreState, g: &GuestRuntime, mono: f64) -> SessionUi {
    let host_now = core.shared_clock.host_now(mono);
    let calibrated = core.shared_clock.is_calibrated();
    let st = g.state.as_ref();
    let predicted = st.map(|s| s.position_at(host_now)).unwrap_or(0.0);
    let base_rate = st.map(|s| s.base_rate).unwrap_or(1.0);
    let participants: Vec<PartnerUi> = g.participants.iter().map(|p| to_partner_ui(p, &core.device_id, host_now, st.map(|_| predicted), None)).collect();
    let partner = participants.iter().find(|p| p.role == Role::Host).cloned();
    let pending_prep = g.pending_prep.as_ref();
    let barrier = pending_prep.map(|prep| BarrierUi {
        prep_id: prep.prep_id.clone(),
        action: prep_action_name(prep.action).into(),
        target_position_ms: prep.target_position_ms,
        required: vec![core.device_id.clone()],
        ready: Vec::new(),
        missing: if g.prep_sent_for.as_deref() == Some(prep.prep_id.as_str()) { Vec::new() } else { vec![core.device_id.clone()] },
        deadline_host_ms: prep.deadline_host_ms,
        is_host_ready: true,
    });
    let countdown = st.and_then(|s| s.scheduled.as_ref()).filter(|c| calibrated && host_now < c.execute_at_host_ms && st.map(|s| s.is_pending_at(host_now)).unwrap_or(false)).map(|cmd| CountdownUi {
        command_id: cmd.command_id.clone(),
        action: action_name(cmd.action).into(),
        execute_at_host_ms: cmd.execute_at_host_ms,
        countdown_ms: cmd.countdown_ms,
        remaining_ms: (cmd.execute_at_host_ms - host_now).max(0.0),
        target_position_ms: cmd.target_position_ms,
        by_name: cmd.issued_by_name.clone(),
        reason: cmd.reason.clone(),
        preparing: pending_prep.is_some() && g.prep_sent_for.as_deref() != pending_prep.map(|p| p.prep_id.as_str()),
    });
    let endpoint = g.host_input.clone();
    let local_loaded_rev = core.loaded.as_ref().and_then(|l| if l.started { l.session_revision } else { None });
    let local_media_matched = g.match_result.as_ref().map(|r| r.timeline_compatible && local_loaded_rev == Some(g.media_revision));
    let effective_rate = core.last_follower_expected_rate.unwrap_or(base_rate * (1.0 + core.last_follower_correction));
    let _ = inner;
    let connections = if g.pending_approval { "pending_approval" } else if g.connected { "connected" } else { "disconnected" };
    SessionUi {
        role: Role::Guest,
        session_id: g.session_id.clone(),
        epoch: g.epoch,
        phase: core.session_fsm.phase(),
        participants,
        partner,
        control_mode: g.control_mode,
        buffering_policy: g.buffering_policy,
        state: st.cloned(),
        predicted_position_ms: if calibrated { predicted } else { 0.0 },
        base_rate,
        clock_offset_ms: core.shared_clock.offset_ms(),
        rtt_ms: core.shared_clock.rtt_ms(),
        jitter_ms: core.shared_clock.jitter_ms(),
        uncertainty_ms: core.shared_clock.uncertainty_ms(),
        clock_calibrated: calibrated,
        drift_ms: core.last_follower_drift_ms,
        rate_correction: core.last_follower_correction,
        effective_rate,
        buffering: st.and_then(|s| s.buffering.clone()),
        barrier,
        countdown,
        pending_guests: Vec::new(),
        control_requests: Vec::new(),
        invite: None,
        net: Some(NetUi { kind: "guest".into(), bind_ip: String::new(), port: 0, addresses: vec![endpoint], relay_hint: None }),
        connected: connections == "connected",
        auth_accepted: g.auth_accepted,
        pending_approval: g.pending_approval,
        reconnect_attempt: g.reconnect_attempt,
        next_retry_ms: g.next_retry_ms,
        host_media: g.host_media.clone(),
        media_required: g.media_required,
        match_result: g.match_result.clone(),
        local_media_matched,
        media_revision: g.media_revision,
        degraded: core.session_fsm.phase() == SessionPhase::Degraded,
        manual_fallback_available: false,
        last_error: core.last_error.clone(),
        status_line: Some(phase_text(core.session_fsm.phase()).to_string()),
        transfer: guest_transfer_ui(g, mono),
    }
}

pub fn build_manual_ui(core: &CoreState, wall: f64) -> ManualUi {
    let contract = core.manual.contract.clone();
    let tl = core.manual.timeline.as_ref();
    ManualUi {
        state: core.manual.state,
        start_at_utc_ms: contract.as_ref().map(|c| c.start_at_utc_ms),
        position_ms: contract.as_ref().map(|c| c.position_ms),
        rate: contract.as_ref().map(|c| c.rate).unwrap_or(core.prefs.rate),
        remaining_ms: tl.map(|t| t.remaining_ms(wall)).unwrap_or(0.0),
        prep_ready: core.manual.prep_ready,
        prep_detail: core.manual.prep_detail.clone(),
        expected_position_ms: if core.manual.state == ManualState::Armed { None } else { core.manual.last_expected_ms.or(tl.map(|t| t.expected_position(wall))) },
        drift_ms: core.manual.last_drift_ms,
        rate_correction: core.manual.last_correction,
        suspended_reason: core.manual.suspended_reason.clone(),
        clock_jump_warning: core.manual.clock_jump_warning.clone(),
        late_by_ms: core.manual.late_by_ms,
        contract,
    }
}

pub fn build_app_snapshot(inner: &Arc<Inner>, core: &CoreState, status: Option<&PlayerStatus>) -> AppSnapshot {
    let wall = inner.wall_ms();
    let mono = inner.mono_ms();
    let stable = inner.host_stable_ms();
    let session = match core.mode {
        Mode::Host => core.host.as_ref().map(|h| host_session_ui(inner, core, h, wall, stable)),
        Mode::Guest => core.guest.as_ref().map(|g| guest_session_ui(inner, core, g, mono)),
        _ => None,
    };
    let (playback_state, predicted, base_rate) = match core.mode {
        Mode::Host => match &core.host {
            Some(h) => {
                let st = h.authority.state().clone();
                let pos = st.position_at(stable);
                (Some(st), pos, core.host.as_ref().map(|h| h.authority.state().base_rate).unwrap_or(1.0))
            }
            None => (None, 0.0, 1.0),
        },
        Mode::Guest => match &core.guest {
            Some(g) => {
                let now = core.shared_clock.host_now(mono);
                match &g.state {
                    Some(st) => (Some(st.clone()), if core.shared_clock.is_calibrated() { st.position_at(now) } else { 0.0 }, st.base_rate),
                    None => (None, 0.0, 1.0),
                }
            }
            None => (None, 0.0, 1.0),
        },
        Mode::ManualSync => {
            let pos = core.manual.last_expected_ms.or_else(|| core.manual.timeline.as_ref().map(|t| t.expected_position(wall))).unwrap_or(0.0);
            (None, pos, core.manual.contract.as_ref().map(|c| c.rate).unwrap_or(core.solo_rate))
        }
        Mode::Solo => (None, status.map(|s| s.position_ms).unwrap_or(0.0), core.solo_rate),
    };
    let is_favorite = core.loaded.as_ref().map(|l| inner.store.is_favorite(&l.source)).unwrap_or(false);
    AppSnapshot {
        now_ms: wall,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        device_id: core.device_id.clone(),
        device_name: core.device_name.clone(),
        mode: core.mode,
        session_phase: match core.host.as_ref() {
            Some(h) => host_phase(&h.authority, inner.host_stable_ms()),
            None => core.session_fsm.phase(),
        },
        player_phase: core.player_fsm.phase(),
        engine: EngineUi { available: core.engine_available, error: core.engine_error.clone(), library_path: core.engine_library_path.clone() },
        media: build_media_ui(core, status),
        playlist: core
            .playlist
            .iter()
            .map(|e| PlaylistUi { title: e.title.clone(), display_source: e.display_source.clone(), source_kind: e.source_kind.clone(), duration_ms: e.duration_ms })
            .collect(),
        playlist_index: core.playlist_index,
        playlist_name: core.playlist_name.clone(),
        session,
        manual: build_manual_ui(core, wall),
        prefs: core.prefs.clone(),
        resume: core.resume_candidate.clone(),
        is_favorite,
        fullscreen: core.fullscreen,
        mini_player: core.mini_player,
        ambient_mode: core.prefs.ambient_mode,
        history_count: inner.store.history_count(),
        bookmarks_count: inner.store.bookmark_count(),
        playback_state,
        predicted_position_ms: predicted,
        base_rate,
        tailscale: core.tailscale_status.clone(),
        interfaces: core.interfaces.clone(),
        last_error: core.last_error.clone(),
    }
}

pub fn build_player_ui(core: &CoreState, status: Option<&PlayerStatus>) -> PlayerUi {
    PlayerUi {
        status: status.cloned(),
        engine_available: core.engine_available,
        engine_error: core.engine_error.clone(),
        mode: core.mode,
        target_position_ms: if core.last_follower_had_target { core.last_follower_target_ms } else { None },
        drift_ms: core.last_follower_drift_ms,
        rate_correction: core.last_follower_correction,
        expected_rate: core.last_follower_expected_rate,
        ambient_rgb: core.ambient_rgb,
        buffer_hint: core.buffer_hint.clone(),
        predicted_stall: core.predicted_stall,
        partner_position_ms: core.last_partner_position_ms,
        fullscreen: core.fullscreen,
    }
}

pub fn build_library(inner: &Arc<Inner>) -> LibraryUi {
    LibraryUi {
        history: inner.store.history(200),
        playlists: inner.store.playlists(),
        bookmarks: inner.store.bookmarks(None),
        favorites: inner.store.favorites(),
        sessions: inner.store.sessions(60),
    }
}

pub fn build_bootstrap(inner: &Arc<Inner>, core: &CoreState) -> Bootstrap {
    let status = inner.with_engine(|e| e.status());
    Bootstrap { snapshot: build_app_snapshot(inner, core, status.as_ref()), player: build_player_ui(core, status.as_ref()), library: build_library(inner) }
}

pub fn emit_state(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&PlayerStatus>) {
    let snap = build_app_snapshot(inner, core, status);
    inner.emit("app://state", snap);
    core.dirty = false;
    core.last_state_emit_ms = inner.wall_ms();
}

pub fn emit_player(inner: &Arc<Inner>, core: &CoreState, status: Option<&PlayerStatus>) {
    inner.emit("app://player", build_player_ui(core, status));
}

/// Human summary used in notices.
pub fn describe_position(ms: f64) -> String {
    format_hms(ms)
}

/// True when a phase indicates the session should show a "connected" indicator.
pub fn phase_is_live(p: PlaybackPhase) -> bool {
    matches!(p, PlaybackPhase::Playing | PlaybackPhase::Paused | PlaybackPhase::Buffering)
}

/// Convenience for UI: player phase string.
pub fn player_phase_str(p: PlayerPhase) -> &'static str {
    p.as_str()
}
