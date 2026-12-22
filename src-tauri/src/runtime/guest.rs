//! Guest-side runtime: connects to the host, waits for approval, calibrates the shared clock
//! (NTP-like 4-timestamp probes), reports local media and readiness, sends telemetry and
//! follows the authoritative timeline through the PlaybackFollower.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use cinema_core::media::MatchStatus;
use cinema_core::protocol::*;
use cinema_core::diagnostics::sanitize_diagnostic_line;
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_core::state::{CommandAction, PlaybackPhase, PlaybackState};
use cinema_core::sync::{ClockSample, SampleVerdict, TargetSource};
use cinema_media::PlayerStatus;
use cinema_net::{build_ws_url, spawn_client, validate_ws_url, ClientConfig, ClientEvent};
use cinema_store::SessionRecord;

use crate::runtime::host::{self, record_follower_output};
use cinema_core::session::{validate_host_transfer, HOST_TRANSFER_PROPOSE_TIMEOUT_MS};
use crate::runtime::{apply_player_commands, media, reason_text, set_session_phase};
use crate::state::*;
use crate::types::*;

fn reject_text(code: &str) -> String {
    match code {
        "invalid_token" | "unknown_token" => "کد دعوت نامعتبر است.".into(),
        "token_expired" | "expired" => "مدت اعتبار دعوت‌نامه تمام شده است؛ میزبان باید دعوت جدید بسازد.".into(),
        "token_revoked" | "revoked" => "این دعوت‌نامه باطل شده است.".into(),
        "session_not_found" => "نشستی با این شناسه پیدا نشد (شاید میزبان نشست را بسته است).".into(),
        "device_mismatch" => "این دعوت‌نامه متعلق به دستگاه دیگری است.".into(),
        "declined" => "میزبان درخواست ورود شما را رد کرد.".into(),
        "kicked" => "شما از نشست حذف شدید.".into(),
        "host_closed" => "میزبان نشست را بست.".into(),
        other => format!("ورود به نشست ممکن نشد ({other})."),
    }
}

/// Resolve invite input (self-contained code / text) or manual fields into validated fields.
pub fn resolve_join(opts: &JoinOptions) -> Result<ParsedInvite, String> {
    if let Some(inv) = opts.invite.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return parse_invite(inv);
    }
    let host = opts.host.as_deref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).ok_or("نشانی میزبان (IP تیل‌اسکیل، MagicDNS یا IP شبکهٔ محلی) را وارد کنید.")?;
    let host = host.strip_prefix("ws://").or_else(|| host.strip_prefix("wss://")).unwrap_or(&host).split('/').next().unwrap_or(&host).to_string();
    // Allow "host:port" in the host field.
    let (host, port_inline) = match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h.to_string(), p.parse::<u16>().ok()),
        _ => (host, None),
    };
    let port = opts.port.or(port_inline).unwrap_or(cinema_net::DEFAULT_PORT);
    let session_id = opts.session_id.as_deref().map(|s| s.trim().to_string()).unwrap_or_default();
    let token = opts.token.as_deref().map(|s| s.trim().to_string()).unwrap_or_default();
    validate_invite_fields(&session_id, &host, port, &token)?;
    Ok(ParsedInvite { session_id, host, port, token })
}

/// Connect to a host session. The session itself is established asynchronously.
pub async fn join_async(inner: Arc<Inner>, opts: JoinOptions) -> Result<(), String> {
    let parsed = resolve_join(&opts)?;
    let tls = opts.tls.unwrap_or(false);
    let (device_id, device_name, cfg_port) = {
        let core = inner.core.lock().unwrap();
        if core.host.is_some() || core.guest.is_some() {
            return Err("یک نشست فعال است؛ ابتدا آن را ببندید.".into());
        }
        (core.device_id.clone(), core.device_name.clone(), core.prefs.port)
    };
    let _ = cfg_port;
    let ws_url = build_ws_url(&parsed.host, parsed.port, tls);
    validate_ws_url(&ws_url).map_err(|e| format!("نشانی اتصال نامعتبر است: {e}"))?;
    let mut cfg = ClientConfig::new(ws_url.clone(), parsed.session_id.clone(), parsed.token.clone(), device_id, device_name);
    cfg.reconnect = true;
    cfg.epoch = 1;
    let mut handle = spawn_client(cfg).map_err(|e| format!("اتصال ممکن نشد: {e}"))?;
    let ctl = handle.ctl.clone();
    let generation = inner.net_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let tx = inner.central_tx.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(event) = handle.events.recv().await {
            let closed = matches!(event, ClientEvent::Closed);
            if tx.send(RuntimeEvent::Client { generation, event }).is_err() {
                break;
            }
            if closed {
                break;
            }
        }
    });

    let mut core = inner.core.lock().unwrap();
    if core.host.is_some() || core.guest.is_some() {
        ctl.close();
        return Err("یک نشست فعال است؛ ابتدا آن را ببندید.".into());
    }
    core.reset_for_solo();
    core.mode = Mode::Guest;
    let now_mono = inner.mono_ms();
    let wall = inner.wall_ms();
    let host_label = format!("{}:{}", parsed.host, parsed.port);
    core.guest = Some(GuestRuntime {
        generation,
        session_id: parsed.session_id.clone(),
        epoch: 1,
        ws_url: ws_url.clone(),
        host_input: host_label.clone(),
        token: parsed.token.clone(),
        ctl,
        connected: false,
        auth_accepted: false,
        pending_approval: false,
        denied_reason: None,
        host_device_id: String::new(),
        host_name: String::new(),
        control_mode: ControlMode::default(),
        buffering_policy: BufferingPolicy::default(),
        participants: Vec::new(),
        state: None,
        last_state_revision: 0,
        host_media: None,
        media_revision: 0,
        match_result: None,
        media_reported_revision: None,
        media_required: false,
        pending_prep: None,
        prep_sent_for: None,
        clock_probes: HashMap::new(),
        next_clock_probe_ms: now_mono,
        clock_burst_remaining: 0,
        last_telemetry_ms: 0.0,
        buffering_reported: false,
        reconnect_attempt: None,
        next_retry_ms: None,
        reconnecting: false,
        started_at_ms: wall,
        host_transfer_state: None,
        control_granted: false,
        last_snapshot_host_ms: 0.0,
        clock_ready_notified: false,
        adopted_revision: 0,
        last_join_sent_ms: now_mono,
    });
    set_session_phase(&mut core, SessionPhase::Connecting);
    core.session_started_at_ms = Some(wall);
    core.session_summary_notes.clear();
    let _ = inner.store.record_session(&SessionRecord {
        id: None,
        session_id: parsed.session_id.clone(),
        role: "guest".into(),
        peer_name: Some(host_label.clone()),
        media_title: None,
        started_at_ms: wall,
        ended_at_ms: None,
        mode: "guest".into(),
        summary: None,
    });
    inner.notice("info", "connecting", format!("در حال اتصال به {host_label} …"));
    core.dirty = true;
    Ok(())
}

fn end_guest(inner: &Arc<Inner>, core: &mut CoreState, kind: &str, code: &str, message: String) {
    // A prepared (but not yet committed) new-host server belongs to this guest session.
    if let Some(act) = core.pending_activation.take() {
        act.ctl.shutdown_quiet();
    }
    if let Some(g) = core.guest.as_ref() {
        g.ctl.close();
        let summary = if core.session_summary_notes.is_empty() { code.to_string() } else { core.session_summary_notes.join("; ") };
        inner.store.finish_session(&g.session_id, inner.wall_ms(), Some(&summary));
    } else {
        return;
    }
    core.guest = None;
    core.reset_for_solo();
    core.last_countdown_osd = None;
    inner.with_engine(|e| {
        let _ = e.pause();
    });
    if !message.is_empty() {
        inner.notice(kind, code, message);
    }
    core.dirty = true;
}

/// Leave the session voluntarily.
pub fn leave(inner: &Arc<Inner>, core: &mut CoreState, reason: Option<String>) {
    if let Some(g) = core.guest.as_ref() {
        g.ctl.send(Message::Leave(LeaveNotice { reason: reason.clone() }));
    }
    end_guest(inner, core, "info", "left_session", "از نشست خارج شدید.".into());
}

pub fn handle_client_event(inner: &Arc<Inner>, core: &mut CoreState, event: ClientEvent) {
    if core.guest.is_none() {
        return;
    }
    // Once COMMIT named the new host, this connection to the old host is being retired: its
    // close/reconnect noise must not disturb the migration (handled by tick_guest).
    if core.guest.as_ref().and_then(|g| g.host_transfer_state.as_ref()).map(|t| t.migration.is_some()).unwrap_or(false) {
        return;
    }
    tracing::debug!("guest client event: {}", match &event { ClientEvent::Connected { reconnect } => if *reconnect { "Connected(reconnect)" } else { "Connected" }, ClientEvent::Disconnected { .. } => "Disconnected", ClientEvent::Message(_) => "Message", ClientEvent::Reconnecting { attempt, delay_ms } => return tracing::debug!("guest reconnecting attempt={attempt} delay_ms={delay_ms}"), ClientEvent::ProtocolError(e) => return tracing::warn!("guest protocol error: {e}"), ClientEvent::Closed => "Closed" });
    match event {
        ClientEvent::Connected { reconnect } => {
            let mono = inner.mono_ms();
            if let Some(g) = core.guest.as_mut() {
                g.connected = true;
                g.reconnecting = false;
                g.reconnect_attempt = None;
                g.next_retry_ms = None;
                g.last_join_sent_ms = mono;
            }
            if reconnect {
                set_session_phase(core, SessionPhase::Authenticating);
            } else {
                set_session_phase(core, SessionPhase::Connecting);
            }
            core.dirty = true;
        }
        ClientEvent::Disconnected { reason, retrying } => {
            let mono = inner.mono_ms();
            let was_accepted = core.guest.as_ref().map(|g| g.auth_accepted).unwrap_or(false);
            core.follower.reset();
            if retrying {
                if let Some(g) = core.guest.as_mut() {
                    g.connected = false;
                    g.auth_accepted = false;
                    g.pending_approval = false;
                    g.reconnecting = true;
                    g.pending_prep = None;
                    g.prep_sent_for = None;
                    g.clock_probes.clear();
                    g.next_retry_ms = Some(mono as u64);
                }
                let _ = was_accepted;
                set_session_phase(core, SessionPhase::Reconnecting);
                core.dirty = true;
            } else {
                let msg = if reason.starts_with("rejected:") {
                    reject_text(reason.trim_start_matches("rejected:"))
                } else {
                    format!("اتصال به میزبان قطع شد ({}).", sanitize_diagnostic_line(&reason).chars().take(80).collect::<String>())
                };
                end_guest(inner, core, "error", "disconnected", msg);
            }
        }
        ClientEvent::Reconnecting { attempt, delay_ms } => {
            let mono = inner.mono_ms();
            let Some(g) = core.guest.as_mut() else { return };
            g.reconnecting = true;
            g.reconnect_attempt = Some(attempt);
            g.next_retry_ms = Some((mono + delay_ms as f64).max(0.0) as u64);
            if attempt == 1 {
                inner.notice("warning", "reconnecting", "ارتباط قطع شد؛ تلاش برای اتصال مجدد…");
            }
            set_session_phase(core, SessionPhase::Reconnecting);
            core.dirty = true;
        }
        ClientEvent::Message(env) => {
            let expected_sid: String = core.guest.as_ref().map(|g| g.session_id.clone()).unwrap_or_default();
            if env.session_id.as_deref().unwrap_or("") != expected_sid {
                return;
            }
            handle_message(inner, core, env.payload);
        }
        ClientEvent::ProtocolError(msg) => {
            let clean: String = sanitize_diagnostic_line(&msg).chars().take(160).collect();
            inner.notice("warning", "protocol_error", format!("پیام نامعتبر از میزبان نادیده گرفته شد: {clean}"));
        }
        ClientEvent::Closed => {
            if core.guest.is_some() {
                end_guest(inner, core, "info", "connection_closed", "اتصال به نشست پایان یافت.".into());
            }
        }
    }
}

fn handle_message(inner: &Arc<Inner>, core: &mut CoreState, msg: Message) {
    tracing::debug!("guest <- host: {}", msg.kind());
    if core.guest.as_ref().and_then(|g| g.host_transfer_state.as_ref()).map(|t| t.migration.is_some()).unwrap_or(false) {
        return;
    }
    match msg {
        Message::HostTransfer(t) => on_host_transfer(inner, core, t),
        Message::AuthResult(res) => on_auth_result(inner, core, res),
        Message::SessionInfo(info) => on_session_info(inner, core, info),
        Message::MediaInfo(m) => on_media_info(inner, core, m),
        Message::MediaMatch(m) => on_media_match(inner, core, m),
        Message::StateSnapshot(s) => {
            on_state(inner, core, s.state, Some(s.host_time_ms));
        }
        Message::Prepare(p) => on_prepare(inner, core, p.prep),
        Message::SchedulePlay(ScheduledCommandMsg { command })
        | Message::SchedulePause(ScheduledCommandMsg { command })
        | Message::Seek(ScheduledCommandMsg { command })
        | Message::RateChange(ScheduledCommandMsg { command }) => {
            let Some(g) = core.guest.as_ref() else { return };
            if !g.auth_accepted || !core.shared_clock.is_calibrated() {
                return;
            }
            let host_now = core.shared_clock.host_now(inner.mono_ms());
            let _ = core.follower.on_command(command, host_now);
            core.dirty = true;
        }
        Message::Cancel(c) => {
            match &c.target_command_id {
                Some(id) => {
                    core.follower.cancel_command(id);
                }
                None => {
                    core.follower.cancel_all();
                }
            }
            if let Some(g) = core.guest.as_mut() {
                g.pending_prep = None;
                g.prep_sent_for = None;
            }
            core.last_countdown_osd = None;
            inner.notice("info", "cancelled", format!("عملیات لغو شد: {}", reason_text(&c.reason)));
            core.dirty = true;
        }
        Message::ClockSyncResponse(r) => on_clock_response(inner, core, r),
        Message::SessionEnd(s) => {
            let (kind, text) = match s.reason.as_str() {
                "kicked" => ("warning", reject_text("kicked")),
                "host_closed" => ("info", reject_text("host_closed")),
                other => ("info", format!("نشست پایان یافت ({}).", sanitize_diagnostic_line(&other).chars().take(60).collect::<String>())),
            };
            end_guest(inner, core, kind, "session_ended", text);
        }
        Message::Reaction(r) => {
            let clean: String = r.kind.chars().filter(|c| c.is_alphanumeric()).take(16).collect();
            if clean.is_empty() {
                return;
            }
            inner.emit("app://reaction", ReactionUi { kind: clean, from_name: r.from_name, at_ms: inner.wall_ms() });
        }
        Message::Chat(c) => {
            if let Some(clean) = clean_chat_text(&c.text) {
                inner.emit(
                    "app://chat",
                    ChatUi { text: clean, from_name: c.from_name, from_device_id: c.from_device_id, at_ms: inner.wall_ms() },
                );
            }
        }
        Message::Error(e) => {
            let clean: String = sanitize_diagnostic_line(&e.message).chars().take(160).collect();
            let kind = if e.fatal { "error" } else { "warning" };
            inner.notice(kind, &e.code, format!("پیام میزبان: {clean}"));
        }
        Message::Heartbeat(_) | Message::Ack(_) => {}
        _ => {}
    }
}

fn on_auth_result(inner: &Arc<Inner>, core: &mut CoreState, res: AuthResult) {
    if core.guest.is_none() {
        return;
    }
    if res.accepted {
        let mono = inner.mono_ms();
        let local_ok = core.loaded.as_ref().map(|l| l.started && !l.is_live).unwrap_or(false);
        let (session_id, host_name, media_revision, media_title) = {
            let Some(g) = core.guest.as_mut() else { return };
            g.auth_accepted = true;
            g.pending_approval = false;
            g.denied_reason = None;
            g.connected = true;
            g.epoch = res.epoch;
            g.host_device_id = res.host_device_id.clone();
            g.host_name = res.host_name.clone();
            g.control_mode = res.control_mode;
            g.buffering_policy = res.buffering_policy;
            g.participants = res.participants.clone();
            g.reconnect_attempt = None;
            g.next_retry_ms = None;
            g.reconnecting = false;
            g.clock_ready_notified = false;
            g.adopted_revision = 0;
            g.prep_sent_for = None;
            g.pending_prep = None;
            g.clock_probes.clear();
            g.clock_burst_remaining = 12;
            g.next_clock_probe_ms = mono;
            g.last_snapshot_host_ms = 0.0;
            g.control_granted = res.participants.iter().any(|p| p.device_id == core.device_id && p.control_granted);
            g.host_media = res.media.clone();
            g.media_revision = res.state.as_ref().map(|s| s.media_revision).unwrap_or(0);
            g.state = res.state.clone();
            g.last_state_revision = 0;
            g.match_result = None;
            g.media_reported_revision = None;
            g.media_required = g.media_revision > 0 && !local_ok;
            (g.session_id.clone(), res.host_name.clone(), g.media_revision, res.media.as_ref().map(|m| m.title.clone()))
        };
        core.shared_clock.reset();
        core.follower.reset();
        set_session_phase(core, SessionPhase::ClockCalibration);
        if local_ok && media_revision > 0 {
            media::report_local_media(inner, core);
        }
        let _ = session_id;
        inner.notice("success", "auth_accepted", format!("به نشست میزبان «{host_name}» متصل شدید."));
        if let Some(title) = media_title {
            if !local_ok {
                inner.notice("info", "host_media_ready", format!("فیلم نشست: «{title}». همین فیلم را روی دستگاه خود باز کنید تا هم‌زمان تماشا کنید."));
            }
        }
        core.dirty = true;
    } else if res.pending {
        if let Some(g) = core.guest.as_mut() {
            g.pending_approval = true;
            g.auth_accepted = false;
        }
        set_session_phase(core, SessionPhase::Authenticating);
        inner.notice("info", "waiting_approval", "درخواست ورود ارسال شد؛ در انتظار تأیید میزبان…");
        core.dirty = true;
    } else {
        let code = res.reason.clone().unwrap_or_else(|| "rejected".into());
        let text = reject_text(&code);
        end_guest(inner, core, "error", "join_rejected", text);
    }
}

/// Adopt an authoritative state (from STATE_SNAPSHOT or SESSION_INFO).
fn on_state(inner: &Arc<Inner>, core: &mut CoreState, st: PlaybackState, host_time_hint: Option<f64>) {
    let mono = inner.mono_ms();
    let calibrated = core.shared_clock.is_calibrated();
    let host_now = if calibrated { core.shared_clock.host_now(mono) } else { 0.0 };
    let (reset_clock, dirty) = {
        let Some(g) = core.guest.as_mut() else { return };
        if !g.auth_accepted {
            return;
        }
        if st.epoch < g.epoch {
            return;
        }
        let mut reset_clock = false;
        if st.epoch > g.epoch {
            g.epoch = st.epoch;
            core.follower.reset();
            g.adopted_revision = 0;
            g.last_state_revision = 0;
            g.pending_prep = None;
            g.prep_sent_for = None;
            g.clock_ready_notified = false;
            g.clock_burst_remaining = 12;
            g.next_clock_probe_ms = mono;
            g.clock_probes.clear();
            reset_clock = true;
        }
        if st.state_revision < g.last_state_revision {
            return;
        }
        g.last_state_revision = g.last_state_revision.max(st.state_revision);
        if st.scheduled.is_some() {
            g.pending_prep = None;
            g.prep_sent_for = None;
        }
        g.state = Some(st.clone());
        let _ = host_time_hint;
        if calibrated && !reset_clock {
            g.last_snapshot_host_ms = host_now;
        } else {
            g.last_snapshot_host_ms = 0.0;
        }
        (reset_clock, true)
    };
    if reset_clock {
        core.shared_clock.reset();
    }
    if calibrated && !reset_clock && core.shared_clock.is_calibrated() {
        let adopted = core.follower.on_state(&st, host_now);
        if let Some(g) = core.guest.as_mut() {
            if adopted {
                g.adopted_revision = st.state_revision;
            }
        }
    }
    if dirty {
        core.dirty = true;
    }
}

fn on_session_info(inner: &Arc<Inner>, core: &mut CoreState, info: SessionInfo) {
    {
        let Some(g) = core.guest.as_mut() else { return };
        if !g.auth_accepted {
            return;
        }
        g.participants = info.participants.clone();
        g.control_mode = info.control_mode;
        g.buffering_policy = info.buffering_policy;
        g.control_granted = info.participants.iter().any(|p| p.device_id == core.device_id && p.control_granted);
        if let Some(m) = &info.media {
            if g.host_media.as_ref() != Some(m) {
                g.host_media = Some(m.clone());
            }
        }
    }
    on_state(inner, core, info.state, None);
    core.dirty = true;
}

fn on_clock_response(inner: &Arc<Inner>, core: &mut CoreState, r: ClockSyncResponse) {
    let key = r.t0.to_bits().to_string();
    let t3 = inner.mono_ms();
    let t0 = {
        let Some(g) = core.guest.as_mut() else { return };
        match g.clock_probes.remove(&key) {
            Some(t) => t,
            None => return, // response to an unknown/stale probe (duplicate or spoofed) is ignored
        }
    };
    if !r.t1.is_finite() || !r.t2.is_finite() {
        return;
    }
    let sample = ClockSample { t0, t1: r.t1, t2: r.t2, t3 };
    let verdict = core.shared_clock.add_sample(sample, t3);
    match verdict {
        SampleVerdict::Calibrating { .. } | SampleVerdict::Calibrated | SampleVerdict::Accepted | SampleVerdict::Reseeded { .. } => {
            let rtt = sample.rtt_ms();
            let jitter = core.shared_clock.jitter_ms();
            core.diag.record_rtt(t3, rtt, jitter);
        }
        SampleVerdict::Outlier(_) | SampleVerdict::Rejected(_) => {}
    }
    core.dirty = true;
}

fn on_media_info(inner: &Arc<Inner>, core: &mut CoreState, m: MediaInfoMsg) {
    if !m.from_host {
        return;
    }
    let local_ok = core.loaded.as_ref().map(|l| l.started && !l.is_live).unwrap_or(false);
    let title = m.media.title.clone();
    let revision_changed = {
        let Some(g) = core.guest.as_mut() else { return };
        if !g.auth_accepted {
            return;
        }
        let changed = g.media_revision != m.revision;
        g.host_media = Some(m.media.clone());
        g.media_revision = m.revision;
        g.match_result = None;
        g.media_reported_revision = None;
        g.media_required = !local_ok;
        if changed {
            core.last_countdown_osd = None;
        }
        changed
    };
    let _ = revision_changed;
    if local_ok {
        media::report_local_media(inner, core);
    } else {
        inner.notice("info", "host_media_ready", format!("فیلم نشست: «{title}». همین فیلم را روی دستگاه خود باز کنید تا هم‌زمان تماشا کنید."));
    }
    core.dirty = true;
}

fn on_media_match(inner: &Arc<Inner>, core: &mut CoreState, m: MediaMatchMsg) {
    let status = {
        let Some(g) = core.guest.as_mut() else { return };
        if !g.auth_accepted || m.revision != g.media_revision {
            return;
        }
        g.match_result = Some(m.result.clone());
        m.result.status
    };
    let offset = if m.result.timeline_compatible { m.result.suggested_offset_ms } else { 0.0 };
    core.follower.set_offset_ms(offset);
    match status {
        MatchStatus::Exact => inner.notice("success", "media_match_ok", "فایل شما دقیقاً همان فایل نشست است."),
        MatchStatus::Equivalent => inner.notice("success", "media_match_ok", "فایل شما با فیلم نشست هم‌خط‌زمانی دارد (کیفیت/انکود متفاوت است؛ هشدار کیفیت مهم نیست)."),
        MatchStatus::Probable => inner.notice("success", "media_match_ok", "فایل شما با فیلم نشست سازگار تشخیص داده شد."),
        MatchStatus::OffsetRequired => inner.notice("warning", "media_needs_confirm", "فایل شما اختلاف زمانی ثابت با فیلم نشست دارد؛ میزبان باید تطبیق را با آفست تأیید کند."),
        MatchStatus::Unverified => inner.notice("warning", "media_needs_confirm", "تطبیق فایل شما قطعی نیست؛ میزبان باید دستی تأیید کند."),
        MatchStatus::DifferentCut => inner.notice("error", "media_diff_cut", "نسخهٔ شما با نسخهٔ میزبان تفاوت دارد (مثلاً نسخهٔ کارگردان/کشیده‌تر). پخش هم‌زمان ممکن نیست."),
        MatchStatus::Mismatch => inner.notice("error", "media_mismatch", "فایل شما فیلم دیگری است یا با فیلم نشست سازگار نیست."),
    }
    core.dirty = true;
}

fn on_prepare(inner: &Arc<Inner>, core: &mut CoreState, prep: PrepareRequest) {
    let offset = core.follower.offset_ms();
    {
        let Some(g) = core.guest.as_mut() else { return };
        if !g.auth_accepted {
            return;
        }
        g.pending_prep = Some(prep.clone());
        g.prep_sent_for = None;
    }
    core.follower.on_prepare(prep.action, prep.target_position_ms, prep.base_rate, &prep.prep_id);
    let target = (prep.target_position_ms + offset).max(0.0);
    let ready_media = core.loaded.as_ref().map(|l| l.started && l.seekable && l.session_revision == Some(prep.media_revision)).unwrap_or(false);
    if ready_media && prep.action != PrepareAction::Hold {
        inner.with_engine(|e| {
            let _ = e.pause();
            let _ = e.seek_absolute(target, true);
        });
    }
    core.last_countdown_osd = None;
    set_session_phase(core, SessionPhase::Preparing);
    core.dirty = true;
}

// ---------------------------------------------------------------------------------------------
// Periodic guest tick
// ---------------------------------------------------------------------------------------------

pub fn tick_guest(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&PlayerStatus>, mono: f64, _stable: f64, wall: f64) {
    if core.guest.is_none() {
        return;
    }
    // 0. Host transfer bookkeeping (runs even when the old connection is already gone).
    tick_guest_transfer(inner, core, mono);
    let Some(g) = core.guest.as_ref() else { return };
    if !g.connected || !g.auth_accepted {
        return;
    }

    // 1. Clock calibration: bursts of 12 probes, then one probe every 20 s (spec §22).
    {
        let Some(g) = core.guest.as_mut() else { return };
        g.clock_probes.retain(|_, sent| mono - *sent < 15_000.0);
        if mono >= g.next_clock_probe_ms && g.clock_probes.len() < 24 {
            let t0 = mono;
            g.ctl.send(Message::ClockSyncRequest(ClockSyncRequest { t0 }));
            g.clock_probes.insert(t0.to_bits().to_string(), t0);
            if g.clock_burst_remaining > 0 {
                g.clock_burst_remaining -= 1;
                if g.clock_burst_remaining == 0 {
                    g.next_clock_probe_ms = mono + 120.0;
                } else {
                    g.next_clock_probe_ms = mono + 120.0;
                }
            } else {
                g.next_clock_probe_ms = mono + 20_000.0;
            }
        }
    }

    let calibrated = core.shared_clock.is_calibrated();
    let host_now = core.shared_clock.host_now(mono);
    if calibrated && !core.guest.as_ref().map(|g| g.clock_ready_notified).unwrap_or(true) {
        if let Some(g) = core.guest.as_mut() {
            g.clock_ready_notified = true;
            g.next_clock_probe_ms = mono + 20_000.0;
            g.clock_burst_remaining = 0;
        }
        inner.notice("info", "clock_ready", format!("ساعت مشترک کالیبره شد (عدم قطعیت ±{:.0} میلی‌ثانیه).", core.shared_clock.uncertainty_ms()));
    }
    if !calibrated && core.guest.as_ref().map(|g| g.clock_burst_remaining == 0).unwrap_or(false) {
        // Not calibrated yet after the first burst: start another burst soon.
        if let Some(g) = core.guest.as_mut() {
            g.clock_burst_remaining = 12;
            g.next_clock_probe_ms = mono + 200.0;
        }
    }

    // 2. Adopt the latest authoritative state once host time is trustworthy.
    let state_opt = core.guest.as_ref().and_then(|g| g.state.clone());
    if calibrated {
        if let Some(st) = &state_opt {
            let adopted = core.follower.on_state(st, host_now);
            if adopted {
                if let Some(g) = core.guest.as_mut() {
                    g.adopted_revision = st.state_revision;
                    g.last_snapshot_host_ms = host_now;
                }
            }
        }
    }

    // 3. Telemetry (1 Hz) — the host uses it for drift-free partner position estimates.
    if calibrated && wall - core.guest.as_ref().map(|g| g.last_telemetry_ms).unwrap_or(0.0) >= 1_000.0 {
        if let Some(st) = status {
            let offset = core.follower.offset_ms();
            let last_cmd = core.follower.last_command_id().map(|s| s.to_string());
            if let Some(g) = core.guest.as_mut() {
                g.last_telemetry_ms = wall;
                g.ctl.send(Message::Telemetry(TelemetryMsg {
                    position_ms: (st.position_ms - offset).max(0.0),
                    playback_rate: st.speed,
                    sent_at_host_ms: host_now,
                    buffered_ms: st.cache_duration_ms,
                    buffering: st.buffering || st.phase == PlayerPhase::Buffering,
                    dropped_frames: st.dropped_frames,
                    hwdec: st.hwdec_current.clone().unwrap_or_else(|| "no".into()),
                    player_state: st.phase,
                    media_revision: g.media_revision,
                    last_command_id: last_cmd,
                    last_seq: g.ctl.last_seq(),
                }));
            }
        }
    }

    // 4. Readiness for an open barrier (READY / NOT_READY).
    let pending_prep = core.guest.as_ref().and_then(|g| g.pending_prep.clone());
    if calibrated {
        if let Some(prep) = pending_prep {
            let already_sent = core.guest.as_ref().map(|g| g.prep_sent_for.as_deref() == Some(prep.prep_id.as_str())).unwrap_or(true);
            if !already_sent {
                if host_now > prep.deadline_host_ms + 1_500.0 {
                    if let Some(g) = core.guest.as_mut() {
                        g.pending_prep = None;
                        g.prep_sent_for = None;
                    }
                } else {
                    let offset = core.follower.offset_ms();
                    let local_target = (prep.target_position_ms + offset).max(0.0);
                    let local = core.loaded.as_ref().filter(|l| l.started).map(|l| (l.session_revision, l.seekable, l.is_live));
                    let verdict: Option<Result<(f64, Option<f64>), &'static str>> = match status {
                        None => None,
                        Some(st) => {
                            let rev_ok = prep.action == PrepareAction::Hold || matches!(local, Some((Some(r), _, _)) if r == prep.media_revision);
                            let settled = matches!(st.phase, PlayerPhase::Paused | PlayerPhase::Ready | PlayerPhase::Playing) && !st.loading && !st.buffering && !st.seeking;
                            let seekable = local.map(|l| l.1).unwrap_or(false);
                            let at_target = !seekable || (st.position_ms - local_target).abs() <= 400.0;
                            if !rev_ok {
                                let reason = if local.is_none() {
                                    "media_not_loaded"
                                } else if local.map(|l| l.2).unwrap_or(false) {
                                    "live_source_not_supported"
                                } else {
                                    "media_revision_mismatch"
                                };
                                Some(Err(reason))
                            } else if settled && at_target {
                                Some(Ok((st.position_ms, st.cache_duration_ms)))
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(v) = verdict {
                        if let Some(g) = core.guest.as_mut() {
                            g.prep_sent_for = Some(prep.prep_id.clone());
                            match v {
                                Ok((pos, buffered)) => {
                                    g.ctl.send(Message::Ready(ReadyMsg { prep_id: prep.prep_id.clone(), media_revision: prep.media_revision, position_ms: pos, buffered_ms: buffered, ready: true }));
                                }
                                Err(reason) => {
                                    g.ctl.send(Message::NotReady(NotReadyMsg { prep_id: prep.prep_id.clone(), media_revision: prep.media_revision, reason: reason.into() }));
                                }
                            }
                        }
                        core.dirty = true;
                    }
                }
            }
        }
    }

    // 5. Follow the authoritative timeline (scheduled commands + drift correction).
    if calibrated {
        if let Some(st) = &state_opt {
            let local = core.local_playback(status);
            let out = core.follower.poll(host_now, TargetSource::Authority(st), &local);
            apply_player_commands(inner, core, &out.commands);
            record_follower_output(inner, core, &out, host_now);
            // Partner (host) position estimate from the host's telemetry.
            let partner_pos = core.guest.as_ref().and_then(|g| {
                g.participants
                    .iter()
                    .find(|p| p.role == Role::Host)
                    .and_then(|p| p.telemetry.as_ref())
                    .map(|t| t.estimated_position(host_now))
            });
            if partner_pos.is_some() {
                core.last_partner_position_ms = partner_pos;
            }
        }
    }

    // 6. Countdown text on the native surface.
    let osd: Option<(i64, CommandAction)> = state_opt.as_ref().and_then(|st| match &st.scheduled {
        Some(cmd) if cmd.countdown_ms > 0 && cmd.execute_at_host_ms > host_now && calibrated => Some(((((cmd.execute_at_host_ms - host_now) / 1000.0).ceil() as i64).clamp(0, 99), cmd.action)),
        _ => None,
    });
    let key = osd.map(|(r, _)| r);
    if key != core.last_countdown_osd {
        core.last_countdown_osd = key;
        if status.is_some() {
            if let Some((rem, action)) = osd {
                let verb = match action {
                    CommandAction::Play | CommandAction::Resume => "شروع پخش",
                    CommandAction::Pause => "توقف پخش",
                    _ => "هم‌زمان‌سازی",
                };
                let text = if rem <= 0 { verb.to_string() } else { format!("{verb}  •  {rem}") };
                inner.with_engine(|e| e.show_text(&text, 1150));
            }
        }
    }

    // 7. Session phase for the UI (derived from real state only).
    let target = {
        let g = core.guest.as_ref().unwrap();
        if g.reconnecting || !g.connected {
            SessionPhase::Reconnecting
        } else if !calibrated {
            SessionPhase::ClockCalibration
        } else if let Some(st) = &state_opt {
            let snapshot_stale = g.last_snapshot_host_ms > 0.0 && host_now - g.last_snapshot_host_ms > 6_000.0;
            if snapshot_stale {
                SessionPhase::Degraded
            } else {
                match st.phase_at(host_now) {
                    PlaybackPhase::Idle => {
                        if g.media_revision == 0 || g.host_media.is_none() {
                            SessionPhase::MediaMatching
                        } else {
                            SessionPhase::WaitingForPartner
                        }
                    }
                    PlaybackPhase::Paused => {
                        if st.scheduled.is_some() && st.is_pending_at(host_now) {
                            SessionPhase::Countdown
                        } else if g.pending_prep.is_some() {
                            SessionPhase::Preparing
                        } else if g.media_revision > 0 && g.match_result.is_none() && core.loaded.as_ref().map(|l| l.session_revision != Some(g.media_revision)).unwrap_or(true) {
                            SessionPhase::MediaMatching
                        } else {
                            SessionPhase::Synchronized
                        }
                    }
                    PlaybackPhase::Playing => {
                        if g.pending_prep.is_some() {
                            SessionPhase::Preparing
                        } else {
                            SessionPhase::Synchronized
                        }
                    }
                    PlaybackPhase::Buffering => SessionPhase::WaitingForPartner,
                    PlaybackPhase::Preparing => SessionPhase::Preparing,
                    PlaybackPhase::Ended => SessionPhase::Ended,
                }
            }
        } else {
            SessionPhase::WaitingForPartner
        }
    };
    set_session_phase(core, target);
}



// ---------------------------------------------------------------------------------------------
// Host transfer (guest side)
// ---------------------------------------------------------------------------------------------

fn tick_guest_transfer(inner: &Arc<Inner>, core: &mut CoreState, mono: f64) {
    let Some(g) = core.guest.as_ref() else { return };
    let Some(t) = g.host_transfer_state.as_ref() else { return };
    let me = core.device_id.clone();

    // Migrating to another new host: after a short flush delay, leave the old connection and
    // join the invite carried by COMMIT.
    if let Some(m) = &t.migration {
        if !m.join_spawned && mono - m.received_mono_ms >= 450.0 {
            let invite = m.invite_code.clone();
            if let Some(g) = core.guest.as_mut() {
                if let Some(t) = g.host_transfer_state.as_mut() {
                    if let Some(m) = t.migration.as_mut() {
                        m.join_spawned = true;
                    }
                }
            }
            migrate_guest_to_new_host(inner, core, invite);
        }
        return;
    }

    // The target never answered the proposal in time: the old host stays host.
    if t.target_is_me && !t.accepted && mono - t.received_mono_ms > HOST_TRANSFER_PROPOSE_TIMEOUT_MS {
        let epoch = t.new_epoch;
        if let Some(g) = core.guest.as_mut() {
            g.host_transfer_state = None;
            g.ctl.send(Message::HostTransfer(HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch: epoch, new_host_device_id: me.clone(), state: None, handoff: None, reason: Some("timeout".into()) }));
        }
        inner.notice("warning", "transfer_timeout", "پیشنهاد انتقال میزبانی منقضی شد؛ نشست با میزبان فعلی ادامه می‌یابد.");
        core.dirty = true;
        return;
    }

    // Server preparation is taking too long: give up and tell the old host.
    if t.target_is_me && t.preparing && mono - t.accepted_mono_ms > 12_000.0 {
        let epoch = t.new_epoch;
        if let Some(act) = core.pending_activation.take() {
            act.ctl.shutdown_quiet();
        }
        if let Some(g) = core.guest.as_mut() {
            g.host_transfer_state = None;
            g.ctl.send(Message::HostTransfer(HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch: epoch, new_host_device_id: me.clone(), state: None, handoff: None, reason: Some("prepare_failed".into()) }));
        }
        inner.notice("error", "transfer_prepare_failed", "آماده‌سازی سرور میزبانی بیش از حد طول کشید؛ انتقال لغو شد.");
        core.dirty = true;
    }
}

fn migrate_guest_to_new_host(inner: &Arc<Inner>, core: &mut CoreState, invite: String) {
    if let Some(g) = core.guest.take() {
        g.ctl.close();
        let _ = inner.store.finish_session(&g.session_id, inner.wall_ms(), Some("host_transferred"));
    }
    core.reset_for_solo();
    core.last_countdown_osd = None;
    core.dirty = true;
    let inner2 = inner.clone();
    tauri::async_runtime::spawn(async move {
        let opts = JoinOptions { invite: Some(invite), host: None, port: None, session_id: None, token: None, tls: None };
        if let Err(e) = join_async(inner2.clone(), opts).await {
            inner2.notice("error", "transfer_join_failed", format!("اتصال به میزبان جدید ممکن نشد: {e}"));
        }
    });
}

/// Guest UI action on an incoming transfer proposal.
pub fn respond_to_transfer(inner: &Arc<Inner>, core: &mut CoreState, accept: bool) -> Result<(), String> {
    let mono = inner.mono_ms();
    let me = core.device_id.clone();
    let data = core
        .guest
        .as_ref()
        .and_then(|g| g.host_transfer_state.as_ref().map(|t| (t.target_is_me, t.accepted, t.preparing, t.new_epoch)))
        .ok_or("پیشنهاد انتقالی وجود ندارد.")?;
    let (target_is_me, accepted, preparing, new_epoch) = data;
    if !target_is_me {
        return Err("این دستگاه برای میزبانی انتخاب نشده است.".into());
    }
    if accepted || preparing {
        return Ok(());
    }
    if !accept {
        if let Some(g) = core.guest.as_mut() {
            g.host_transfer_state = None;
            g.ctl.send(Message::HostTransfer(HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch, new_host_device_id: me, state: None, handoff: None, reason: Some("declined".into()) }));
        }
        inner.notice("info", "transfer_declined", "پیشنهاد انتقال میزبانی رد شد؛ نشست با میزبان فعلی ادامه می‌یابد.");
        core.dirty = true;
        return Ok(());
    }
    let (session_id, expected, media, control_mode, buffering_policy) = {
        let g = core.guest.as_ref().ok_or("نشست مهمان فعال نیست.")?;
        if !g.connected || !g.auth_accepted {
            return Err("اتصال به میزبان برقرار نیست.".into());
        }
        let expected: Vec<ExpectedGuest> = g.participants.iter().filter(|p| p.device_id != me).map(|p| ExpectedGuest { device_id: p.device_id.clone(), name: p.name.clone() }).collect();
        (g.session_id.clone(), expected, g.host_media.clone(), g.control_mode, g.buffering_policy)
    };
    if let Some(g) = core.guest.as_mut() {
        if let Some(t) = g.host_transfer_state.as_mut() {
            t.accepted = true;
            t.preparing = true;
            t.accepted_mono_ms = mono;
        }
    }
    inner.notice("info", "transfer_preparing", "پذیرفتید؛ در حال آماده‌سازی سرور میزبانی روی این دستگاه…");
    core.dirty = true;
    let inner2 = inner.clone();
    tauri::async_runtime::spawn(async move {
        host::prepare_transfer_host_async(inner2, session_id, new_epoch, expected, media, control_mode, buffering_policy).await;
    });
    Ok(())
}

fn on_host_transfer(inner: &Arc<Inner>, core: &mut CoreState, msg: HostTransferMsg) {
    let mono = inner.mono_ms();
    let me = core.device_id.clone();
    match msg.phase {
        HostTransferPhase::Propose => {
            let Some(g) = core.guest.as_ref() else { return };
            let target_connected = g.connected && g.auth_accepted;
            if let Err(reason) = validate_host_transfer(&msg, g.epoch, &g.host_device_id, &me, target_connected) {
                tracing::debug!("host transfer proposal rejected: {reason}");
                g.ctl.send(Message::HostTransfer(HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch: msg.new_epoch, new_host_device_id: me.clone(), state: None, handoff: None, reason: Some(reason.into()) }));
                return;
            }
            if msg.state.is_none() {
                g.ctl.send(Message::HostTransfer(HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch: msg.new_epoch, new_host_device_id: me.clone(), state: None, handoff: None, reason: Some("missing_state".into()) }));
                return;
            }
            if g.host_transfer_state.as_ref().map(|t| t.accepted || t.migration.is_some()).unwrap_or(false) {
                return;
            }
            let (from_host_id, from_host_name) = (g.host_device_id.clone(), g.host_name.clone());
            if let Some(g) = core.guest.as_mut() {
                g.host_transfer_state = Some(GuestTransferState {
                    new_epoch: msg.new_epoch,
                    target_is_me: true,
                    target_device_id: me.clone(),
                    from_host_id,
                    from_host_name: from_host_name.clone(),
                    received_mono_ms: mono,
                    accepted_mono_ms: 0.0,
                    accepted: false,
                    preparing: false,
                    migration: None,
                });
            }
            inner.notice("info", "transfer_offer", format!("میزبان «{from_host_name}» می‌خواهد میزبانی نشست را به شما منتقل کند — در پنل هم‌تماشا بپذیرید یا رد کنید."));
            core.dirty = true;
        }
        HostTransferPhase::Commit => {
            if msg.new_host_device_id == me {
                // This device was chosen: become the host (only if its server is prepared).
                if core.pending_activation.is_some() {
                    host::activate_transferred_host(inner, core, &msg);
                } else {
                    tracing::warn!("host transfer commit for this device without a prepared activation");
                }
                return;
            }
            // Someone else becomes host: migrate to the invite carried in the COMMIT.
            let Some(handoff) = msg.handoff.clone() else { return };
            let Ok(inv) = parse_invite(&handoff.invite_code) else {
                inner.notice("error", "transfer_bad_invite", "دعوت‌نامهٔ میزبان جدید نامعتبر بود؛ نشست قطع می‌شود.");
                return;
            };
            let Some(g) = core.guest.as_mut() else { return };
            if inv.session_id != g.session_id || msg.new_epoch <= g.epoch {
                return;
            }
            let ticket = MigrationTicket {
                invite_code: handoff.invite_code.clone(),
                new_host_device_id: msg.new_host_device_id.clone(),
                new_host_name: handoff.host_name.clone(),
                new_epoch: msg.new_epoch,
                received_mono_ms: mono,
                join_spawned: false,
            };
            if let Some(t) = g.host_transfer_state.as_mut() {
                t.accepted = true;
                t.preparing = false;
                t.migration = Some(ticket);
            } else {
                let (from_host_id, from_host_name) = (g.host_device_id.clone(), g.host_name.clone());
                g.host_transfer_state = Some(GuestTransferState {
                    new_epoch: msg.new_epoch,
                    target_is_me: false,
                    target_device_id: msg.new_host_device_id.clone(),
                    from_host_id,
                    from_host_name,
                    received_mono_ms: mono,
                    accepted_mono_ms: mono,
                    accepted: true,
                    preparing: false,
                    migration: Some(ticket),
                });
            }
            inner.notice("info", "transfer_migrating", format!("میزبانی به «{}» منتقل شد؛ در حال اتصال به میزبان جدید…", handoff.host_name));
            core.dirty = true;
        }
        HostTransferPhase::Abort => {
            let relevant = core.guest.as_ref().and_then(|g| g.host_transfer_state.as_ref()).map(|t| t.new_epoch == msg.new_epoch && t.migration.is_none()).unwrap_or(false);
            if !relevant {
                return;
            }
            if let Some(g) = core.guest.as_mut() {
                g.host_transfer_state = None;
            }
            if let Some(act) = core.pending_activation.take() {
                act.ctl.shutdown_quiet();
            }
            inner.notice("info", "transfer_aborted", "انتقال میزبانی لغو شد؛ نشست با میزبان فعلی ادامه می‌یابد.");
            core.dirty = true;
        }
        HostTransferPhase::Accept => {}
    }
}
