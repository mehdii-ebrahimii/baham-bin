//! Central runtime: a single async loop owns all state transitions. Commands and background
//! tasks send `RuntimeEvent`s into it; it locks `CoreState`, processes the event, runs the
//! periodic tick and emits UI snapshots.

pub mod diag;
pub mod guest;
pub mod host;
pub mod intents;
pub mod manual;
pub mod media;
pub mod snapshot;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;

use cinema_core::protocol::*;
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_core::state::PlaybackPhase;
use cinema_core::sync::PlayerCommand;
use cinema_media::buffer::BufferSample;
use cinema_media::EngineEvent;

use crate::state::*;
use crate::types::*;

pub fn spawn_runtime(inner: Arc<Inner>, rx: UnboundedReceiver<RuntimeEvent>) {
    tauri::async_runtime::spawn(async move {
        run_loop(inner, rx).await;
    });
}

async fn run_loop(inner: Arc<Inner>, mut rx: UnboundedReceiver<RuntimeEvent>) {
    loop {
        let wait_ms = {
            let core = inner.core.lock().unwrap();
            next_wait_ms(&inner, &core)
        };
        let sleep = tokio::time::sleep(Duration::from_millis(wait_ms));
        tokio::pin!(sleep);
        let ev = tokio::select! {
            biased;
            ev = rx.recv() => ev,
            _ = &mut sleep => None,
        };
        let mut core = inner.core.lock().unwrap();
        match ev {
            None => {
                // Either the 40 ms tick elapsed or the channel is closed. Distinguish by
                // checking the sender: if closed, the app is shutting down.
                if inner.central_tx.is_closed() {
                    break;
                }
            }
            Some(event) => handle_runtime_event(&inner, &mut core, event),
        }
        tick(&inner, &mut core);
        drop(core);
    }
}

/// Host time used by the follower/scheduler on this device.
pub fn follower_host_now(inner: &Inner, core: &CoreState) -> f64 {
    match &core.guest {
        Some(g) if g.auth_accepted => core.shared_clock.host_now(inner.mono_ms()),
        _ => inner.host_stable_ms(),
    }
}

fn next_wait_ms(inner: &Inner, core: &CoreState) -> u64 {
    let mut wait = 40.0f64;
    if core.mode != Mode::Solo {
        if let Some(dl) = core.follower.next_deadline() {
            let rem = dl - follower_host_now(inner, core);
            if rem <= 1.0 {
                return 1;
            }
            wait = wait.min(rem);
        }
    }
    wait.ceil().clamp(1.0, 40.0) as u64
}

fn handle_runtime_event(inner: &Arc<Inner>, core: &mut CoreState, event: RuntimeEvent) {
    match event {
        RuntimeEvent::Engine(ev) => handle_engine_event(inner, core, ev),
        RuntimeEvent::Server { generation, event } => {
            let matches = core.host.as_ref().map(|h| h.generation == generation).unwrap_or(false);
            if matches {
                host::handle_server_event(inner, core, event);
            } else {
                // A guest that accepted a host transfer starts its server before COMMIT arrives:
                // joins landing in that window are buffered until its authority is activated.
                host::buffer_activation_event(core, generation, event);
            }
        }
        RuntimeEvent::TransferPrepared { ok } => {
            host::on_transfer_prepared(inner, core, ok);
        }
        RuntimeEvent::Client { generation, event } => {
            let matches = core.guest.as_ref().map(|g| g.generation == generation).unwrap_or(false);
            if matches {
                guest::handle_client_event(inner, core, event);
            }
        }
        RuntimeEvent::OpenSources { sources, autoplay } => {
            tracing::debug!("open sources requested: {} item(s), autoplay={autoplay}", sources.len());
            media::open_sources_async(inner.clone(), sources, autoplay);
        }
        RuntimeEvent::Probed { items, autoplay, replace_playlist } => {
            media::handle_probed(inner, core, items, autoplay, replace_playlist);
        }
        RuntimeEvent::HashDone { source, result } => media::handle_hash_done(inner, core, source, result),
        RuntimeEvent::SavedNotice(_) => {}
    }
}

/// Periodic tick, executed after every event and at least every 40 ms.
pub fn tick(inner: &Arc<Inner>, core: &mut CoreState) {
    let wall = inner.wall_ms();
    let mono = inner.mono_ms();
    let stable = inner.host_stable_ms();

    // A prepared host-transfer server that never received COMMIT is torn down after 20 s.
    if let Some(act) = core.pending_activation.as_ref() {
        if mono - act.created_ms > 20_000.0 {
            if let Some(act) = core.pending_activation.take() {
                act.ctl.shutdown_quiet();
                if let Some(g) = core.guest.as_mut() {
                    if let Some(t) = g.host_transfer_state.as_mut() {
                        t.preparing = false;
                        t.accepted = false;
                    }
                }
                inner.notice("warning", "transfer_timeout", "انتقال میزبانی کامل نشد؛ سرور آماده‌سازی‌شده بسته شد.");
            }
        }
    }

    // Detect system clock jumps (UTC wall). Networked sessions use monotonic host time and are
    // unaffected; manual contracts are expressed in UTC and are re-evaluated.
    let jump = { inner.clock.lock().unwrap().poll_wall() };
    if let Some(j) = jump {
        manual::handle_clock_jump(inner, core, j);
    }

    let status = inner.with_engine(|e| e.status());

    // Fallback: finalize a load if the Loaded event was processed before the state was stored.
    let needs_finalize = core.loaded.as_ref().map(|l| !l.started).unwrap_or(false) && status.as_ref().map(|s| s.loaded).unwrap_or(false);
    if needs_finalize {
        media::finalize_loaded(inner, core, status.as_ref());
    }

    // Adaptive buffer management from real engine samples.
    if let Some(st) = status.as_ref() {
        let sample = BufferSample {
            now_ms: wall,
            buffered_ms: st.cache_duration_ms,
            buffering_percent: st.buffering_percent,
            network: st.network,
            playing: st.phase == PlayerPhase::Playing,
            stalled: st.buffering || st.phase == PlayerPhase::Buffering,
        };
        let decision = core.buffer_manager.update(sample);
        core.buffer_hint = match decision.hint {
            cinema_media::buffer::BufferHint::Healthy => "healthy",
            cinema_media::buffer::BufferHint::Low => "low",
            cinema_media::buffer::BufferHint::Critical => "critical",
        }
        .into();
        core.predicted_stall = decision.predicted_stall;
        if let Some(cs) = decision.recommended_cache_secs {
            if let Some(engine) = inner.engine.lock().unwrap().as_ref() {
                let _ = engine.set_property_string("cache-secs", &format!("{cs:.0}"));
            }
        }
    }

    match core.mode {
        Mode::Solo => tick_solo(inner, core, status.as_ref(), wall),
        Mode::Host => host::tick_host(inner, core, status.as_ref(), stable, wall),
        Mode::Guest => guest::tick_guest(inner, core, status.as_ref(), mono, stable, wall),
        Mode::ManualSync => manual::tick_manual(inner, core, status.as_ref(), wall, mono),
    }

    // Periodic watch-history / resume-position persistence.
    if let Some(st) = status.as_ref() {
        if core.loaded.as_ref().map(|l| l.started).unwrap_or(false) && wall - core.last_history_save_ms > 4_000.0 {
            media::save_history_now(inner, core, Some(st), st.phase == PlayerPhase::Ended);
        }
    }

    // Ambient lighting: sample the average frame colour occasionally (never every frame).
    if core.prefs.ambient_mode && wall - core.last_ambient_ms > 3_500.0 {
        let playing = status.as_ref().map(|s| s.phase == PlayerPhase::Playing).unwrap_or(false);
        if playing {
            core.last_ambient_ms = wall;
            if let Some(rgb) = inner.with_engine(|e| e.capture_average_color()).flatten() {
                if core.ambient_rgb.map(|old| (old[0] as i32 - rgb[0] as i32).abs() + (old[1] as i32 - rgb[1] as i32).abs() + (old[2] as i32 - rgb[2] as i32).abs() > 12).unwrap_or(true) {
                    core.ambient_rgb = Some(rgb);
                    core.dirty = true;
                }
            }
        }
    }

    // Fullscreen notices mirrored to the native OSD (the video surface covers the webview).
    if core.fullscreen {
        let latest = { let mut q = inner.pending_osd.lock().unwrap(); q.pop() };
        if let Some(msg) = latest {
            let text: String = msg.chars().take(140).collect();
            inner.with_engine(|e| e.show_osd_message(&text, 3200));
        }
    } else if !inner.pending_osd.lock().unwrap().is_empty() {
        inner.pending_osd.lock().unwrap().clear();
    }

    // UI emission (≤ ~10 Hz).
    if wall - core.last_player_emit_ms >= 95.0 {
        core.last_player_emit_ms = wall;
        snapshot::emit_player(inner, core, status.as_ref());
    }
    // In session / manual-sync modes the timeline-predicted position shown on the deck is derived
    // from the snapshot's clock reading, so the snapshot must refresh even when nothing "changed"
    // (state broadcasts to guests every second do not dirty the host's own UI).
    let timeline_mode = matches!(core.mode, Mode::Host | Mode::Guest | Mode::ManualSync);
    if (core.dirty && wall - core.last_state_emit_ms >= 95.0)
        || (timeline_mode && wall - core.last_state_emit_ms >= 240.0)
    {
        snapshot::emit_state(inner, core, status.as_ref());
    }
}

fn tick_solo(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&cinema_media::PlayerStatus>, _wall: f64) {
    if let Some(st) = status {
        sync_player_fsm(core, st.phase);
        if st.phase == PlayerPhase::Ended && core.loaded.as_ref().map(|l| l.started).unwrap_or(false) {
            if !core.session_summary_notes.iter().any(|n| n.starts_with("solo_ended:")) {
                core.session_summary_notes.push("solo_ended:".into());
                media::save_history_now(inner, core, Some(st), true);
                if core.prefs.auto_next && core.playlist_index + 1 < core.playlist.len() {
                    let next = core.playlist_index + 1;
                    core.session_summary_notes.retain(|n| !n.starts_with("solo_ended:"));
                    media::play_playlist_index(inner.clone(), core, next);
                }
            }
        } else if st.phase == PlayerPhase::Playing {
            core.session_summary_notes.retain(|n| !n.starts_with("solo_ended:"));
        }
    } else {
        sync_player_fsm(core, PlayerPhase::Empty);
    }
    core.last_follower_drift_ms = None;
    core.last_follower_correction = 0.0;
    core.last_follower_target_ms = None;
    core.last_follower_had_target = false;
}

pub fn sync_player_fsm(core: &mut CoreState, phase: PlayerPhase) {
    if core.player_fsm.phase() == phase {
        return;
    }
    if core.player_fsm.try_transition(phase).is_err() {
        // Recover through Empty/Loading when the engine jumps between non-adjacent phases.
        match phase {
            PlayerPhase::Playing | PlayerPhase::Paused | PlayerPhase::Buffering | PlayerPhase::Seeking | PlayerPhase::Ready => {
                if core.player_fsm.try_transition(PlayerPhase::Loading).is_err() {
                    core.player_fsm.reset(PlayerPhase::Loading);
                }
                let _ = core.player_fsm.try_transition(phase);
            }
            PlayerPhase::Loading => {
                core.player_fsm.reset(PlayerPhase::Empty);
                let _ = core.player_fsm.try_transition(PlayerPhase::Loading);
            }
            PlayerPhase::Empty => core.player_fsm.reset(PlayerPhase::Empty),
            PlayerPhase::Ended | PlayerPhase::Error => {
                if core.player_fsm.try_transition(phase).is_err() {
                    core.player_fsm.reset(phase);
                }
            }
        }
    }
    core.dirty = true;
}

/// Force the session FSM to an explicit phase derived from real state (marks the UI dirty on change).
pub fn set_session_phase(core: &mut CoreState, phase: SessionPhase) {
    if core.session_fsm.phase() != phase {
        core.session_fsm.set(phase);
        core.dirty = true;
    }
}

/// Execute player commands produced by the follower on the real engine.
pub fn apply_player_commands(inner: &Arc<Inner>, core: &mut CoreState, commands: &[PlayerCommand]) {
    if commands.is_empty() {
        return;
    }
    let guard = inner.engine.lock().unwrap();
    let Some(engine) = guard.as_ref() else { return };
    for cmd in commands {
        match cmd {
            PlayerCommand::Play { seek_to } => {
                if let Some(t) = seek_to {
                    let _ = engine.seek_absolute(*t, true);
                }
                let _ = engine.play();
            }
            PlayerCommand::Pause => {
                let _ = engine.pause();
            }
            PlayerCommand::Seek { position_ms } => {
                let _ = engine.seek_absolute(*position_ms, true);
            }
            PlayerCommand::SetRate { rate } => {
                let _ = engine.set_speed(*rate);
            }
        }
    }
    core.dirty = true;
}

fn handle_engine_event(inner: &Arc<Inner>, core: &mut CoreState, ev: EngineEvent) {
    let wall = inner.wall_ms();
    core.last_engine_event_ms = wall;
    if !matches!(ev, EngineEvent::ClientAction(_)) {
        tracing::debug!("engine event: {ev:?}");
    }
    match ev {
        EngineEvent::Loaded { .. } => {
            media::finalize_loaded(inner, core, None);
        }
        EngineEvent::PhaseChanged(phase) => {
            sync_player_fsm(core, phase);
            if phase == PlayerPhase::Ended {
                handle_eof(inner, core);
            }
        }
        EngineEvent::StartedFile => {
            core.dirty = true;
        }
        EngineEvent::SeekFinished | EngineEvent::TracksChanged => {
            core.dirty = true;
        }
        EngineEvent::Eof => {
            handle_eof(inner, core);
        }
        EngineEvent::FileError { message } => {
            let msg = cinema_core::diagnostics::sanitize_diagnostic_line(&message);
            core.last_error = Some(msg.clone());
            core.dirty = true;
            inner.notice("error", "playback_error", format!("خطای پخش: {msg}"));
            sync_player_fsm(core, PlayerPhase::Error);
            // A failed load must not leave a pending preparation hanging.
            let decline: Option<(String, String)> = core.guest.as_ref().and_then(|g| {
                let prep = g.pending_prep.as_ref()?;
                if g.prep_sent_for.as_deref() != Some(prep.prep_id.as_str()) {
                    Some((prep.prep_id.clone(), g.ctl.clone()))
                } else {
                    None
                }
            }).map(|(prep_id, ctl)| {
                ctl.send(Message::NotReady(NotReadyMsg { prep_id: prep_id.clone(), media_revision: core.loaded.as_ref().and_then(|l| l.session_revision).unwrap_or(0), reason: "load_failed".into() }));
                (prep_id, String::new())
            });
            if let Some((prep_id, _)) = decline {
                if let Some(g) = core.guest.as_mut() {
                    g.prep_sent_for = Some(prep_id);
                }
            }
        }
        EngineEvent::HwdecFallback { from } => {
            inner.notice("warning", "hwdec_fallback", format!("پخش سخت‌افزاری ({from}) ممکن نشد؛ به پخش نرم‌افزاری برگشتیم."));
            core.dirty = true;
        }
        EngineEvent::BufferingStarted { position_ms } => {
            let status = inner.with_engine(|e| e.status());
            let buffered = status.as_ref().and_then(|s| s.cache_duration_ms);
            handle_buffering_started(inner, core, position_ms, buffered);
        }
        EngineEvent::BufferingEnded { ready, buffered_ms, position_ms } => {
            handle_buffering_ended(inner, core, position_ms, buffered_ms, ready);
        }
        EngineEvent::ClientAction(action) => {
            on_client_action(inner, core, &action);
        }
    }
}

fn handle_buffering_started(inner: &Arc<Inner>, core: &mut CoreState, position_ms: f64, buffered_ms: Option<f64>) {
    let stable = inner.host_stable_ms();
    match core.mode {
        Mode::Guest => {
            let (send_it, revision, offset) = match core.guest.as_ref() {
                Some(g) if g.auth_accepted => {
                    let revision = core.loaded.as_ref().and_then(|l| l.session_revision).unwrap_or(g.media_revision);
                    (true, revision, core.follower.offset_ms())
                }
                _ => (false, 0, 0.0),
            };
            if send_it {
                if let Some(g) = core.guest.as_mut() {
                    if !g.buffering_reported {
                        g.buffering_reported = true;
                        g.ctl.send(Message::BufferingStarted(BufferingNotice { media_revision: revision, position_ms: (position_ms - offset).max(0.0), buffered_ms, seq: 0, ready: false }));
                    }
                }
            }
        }
        Mode::Host => {
            let has_guests = core.host.as_ref().map(|h| !h.authority.connected_guest_ids().is_empty()).unwrap_or(false);
            let playing = core.host.as_ref().map(|h| h.authority.state().phase_at(stable) == PlaybackPhase::Playing || h.authority.barrier_prep_id().is_some()).unwrap_or(false);
            if has_guests && playing {
                let host_id = core.device_id.clone();
                let loaded_rev = core.loaded.as_ref().and_then(|l| l.session_revision).unwrap_or(0);
                let effects = core.host.as_mut().map(|h| {
                    h.authority.handle_buffering_started(
                        &host_id,
                        BufferingNotice { media_revision: loaded_rev, position_ms, buffered_ms, seq: 0, ready: false },
                        stable,
                    )
                });
                if let Some(effects) = effects {
                    host::process_host_effects(inner, core, effects, stable);
                }
            }
        }
        Mode::Solo | Mode::ManualSync => {}
    }
    core.dirty = true;
}

fn handle_buffering_ended(inner: &Arc<Inner>, core: &mut CoreState, position_ms: f64, buffered_ms: Option<f64>, ready: bool) {
    let stable = inner.host_stable_ms();
    match core.mode {
        Mode::Guest => {
            let send_it = core.guest.as_ref().map(|g| g.auth_accepted && g.buffering_reported).unwrap_or(false);
            if send_it {
                let (revision, offset) = {
                    let g = core.guest.as_ref().unwrap();
                    (core.loaded.as_ref().and_then(|l| l.session_revision).unwrap_or(g.media_revision), core.follower.offset_ms())
                };
                if let Some(g) = core.guest.as_mut() {
                    g.buffering_reported = false;
                    g.ctl.send(Message::BufferingEnded(BufferingNotice { media_revision: revision, position_ms: (position_ms - offset).max(0.0), buffered_ms, seq: 0, ready }));
                }
            }
        }
        Mode::Host => {
            let waiting_for_host = core.host.as_ref().map(|h| h.authority.state().phase == PlaybackPhase::Buffering).unwrap_or(false);
            if waiting_for_host {
                let host_id = core.device_id.clone();
                let loaded_rev = core.loaded.as_ref().and_then(|l| l.session_revision).unwrap_or(0);
                let effects = core.host.as_mut().map(|h| {
                    h.authority.handle_buffering_ended(&host_id, BufferingNotice { media_revision: loaded_rev, position_ms, buffered_ms, seq: 0, ready }, stable)
                });
                if let Some(effects) = effects {
                    host::process_host_effects(inner, core, effects, stable);
                }
            }
        }
        Mode::Solo | Mode::ManualSync => {}
    }
    core.dirty = true;
}

fn handle_eof(inner: &Arc<Inner>, core: &mut CoreState) {
    let stable = inner.host_stable_ms();
    let wall = inner.wall_ms();
    let status = inner.with_engine(|e| e.status());
    if core.loaded.as_ref().map(|l| l.started).unwrap_or(false) {
        media::save_history_now(inner, core, status.as_ref(), true);
    }
    match core.mode {
        Mode::Host => {
            let host_id = core.device_id.clone();
            let effects = core.host.as_mut().map(|h| h.authority.handle_ended(&host_id, stable));
            if let Some(effects) = effects {
                host::process_host_effects(inner, core, effects, stable);
            }
        }
        Mode::ManualSync => {
            if core.manual.state == ManualState::Running {
                core.manual.state = ManualState::Finished;
                core.follower.reset();
                core.manual.last_drift_ms = None;
                inner.notice("info", "manual_finished", "فیلم به پایان رسید.");
                let _ = core.session_fsm.try_transition(SessionPhase::Ended);
            }
        }
        Mode::Guest => {
            // The host decides the session timeline; the guest just stops where it is.
        }
        Mode::Solo => {}
    }
    let _ = wall;
    core.dirty = true;
}

/// Key / mouse bindings on the native video surface arrive as client actions. They are turned
/// into user intents so they go through the session authority exactly like UI controls.
fn on_client_action(inner: &Arc<Inner>, core: &mut CoreState, action: &str) {
    match action {
        "toggle-play" => intents::submit_intent(inner, core, UserIntent::TogglePlay),
        "seek-forward" => intents::submit_intent(inner, core, UserIntent::SeekBy { delta_ms: 5_000.0 }),
        "seek-backward" => intents::submit_intent(inner, core, UserIntent::SeekBy { delta_ms: -5_000.0 }),
        "seek-forward-long" => intents::submit_intent(inner, core, UserIntent::SeekBy { delta_ms: 30_000.0 }),
        "seek-backward-long" => intents::submit_intent(inner, core, UserIntent::SeekBy { delta_ms: -30_000.0 }),
        "volume-up" => intents::player_control(inner, core, intents::PlayerControl::SetVolume { volume: core.prefs.volume + 5.0 }),
        "volume-down" => intents::player_control(inner, core, intents::PlayerControl::SetVolume { volume: core.prefs.volume - 5.0 }),
        "mute" => intents::player_control(inner, core, intents::PlayerControl::SetMute { muted: !core.prefs.muted }),
        "toggle-fullscreen" | "exit-fullscreen" | "reveal" => {
            inner.emit("app://ui", UiCommand { command: action.to_string() });
        }
        _ => {}
    }
}

/// Human-oriented (Persian) text for authority notices used across runtime modules.
pub fn reason_text(code: &str) -> String {
    match code {
        "ended" => "پخش به پایان رسیده است.".into(),
        "media_loaded" => "رسانه بارگذاری شد.".into(),
        "guest_joined" => "مهمان جدید وارد نشست شد.".into(),
        "guest_left" => "مهمان نشست را ترک کرد.".into(),
        "ready_to_resume" => "مهمان آمادهٔ ادامهٔ پخش است.".into(),
        "partner_buffering" => "مهمان در حال بافرینگ است (سیاست مستقل).".into(),
        "buffering" => "یکی از دستگاه‌ها در حال بافرینگ است؛ پخش متوقف شد.".into(),
        "session_ended" => "نشست پایان یافت.".into(),
        "timeout" => "زمان انتظار برای آماده‌شدن دستگاه‌ها تمام شد.".into(),
        "declined" => "یکی از دستگاه‌ها اعلام کرد آماده نیست.".into(),
        "host_closed" => "میزبان نشست را بست.".into(),
        "kicked" => "شما از نشست حذف شدید.".into(),
        "paused" => "پخش متوقف شد.".into(),
        "superseded" | "superseded_by_seek" | "media_changed" => "عملیات قبلی با درخواست جدید جایگزین شد.".into(),
        other => other.to_string(),
    }
}
