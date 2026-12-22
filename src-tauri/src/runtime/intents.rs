//! User intents and local (per-user) player controls.
//!
//! Playback intents always go through the session authority when a session is active (in Solo
//! and Manual Sync they are applied locally). Local-only controls (volume, tracks, subtitle
//! style, aspect…) never touch the session and are never shared with other devices.

use std::sync::Arc;

use cinema_core::protocol::*;
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_core::state::{PlaybackPhase, PlaybackState};
use cinema_media::source::is_supported_subtitle_path;

use crate::runtime::{host, set_session_phase};
use crate::state::*;
use crate::types::*;

pub enum PlayerControl {
    SetVolume { volume: f64 },
    AdjustVolume { delta: f64 },
    SetMute { muted: bool },
    ToggleMute,
    CycleAudioTrack,
    SetAudioTrack { id: Option<i64> },
    CycleSubtitleTrack,
    SetSubtitleTrack { id: Option<i64> },
    ToggleSubtitles,
    AddSubtitle { path: String },
    SetSubDelay { ms: f64 },
    AdjustSubDelay { delta: f64 },
    SetAudioDelay { ms: f64 },
    AdjustAudioDelay { delta: f64 },
    StepFrame { direction: i32 },
    SetAspect { aspect: Option<String> },
    CycleAspect,
    SetZoom { mode: String },
    CycleZoom,
    SetHlsBitrate { value: Option<String> },
    SeekTo { position_ms: f64 },
}

pub fn save_prefs(inner: &Arc<Inner>, core: &CoreState) {
    if let Ok(v) = serde_json::to_value(&core.prefs) {
        if let Err(e) = inner.store.set_setting("prefs", &v) {
            tracing::warn!("prefs save failed: {e}");
        }
    }
}

fn suspend_manual_if_needed(inner: &Arc<Inner>, core: &mut CoreState) {
    if core.mode == Mode::ManualSync && matches!(core.manual.state, ManualState::Armed | ManualState::Running) {
        core.manual.state = ManualState::Suspended;
        core.manual.suspended_reason = Some("کنترل پخش را دستی تغییر دادید؛ هم‌ترازی با قرارداد زمانی متوقف شد.".into());
        core.follower.reset();
        core.last_countdown_osd = None;
        core.last_follower_drift_ms = None;
        core.last_follower_correction = 0.0;
        set_session_phase(core, SessionPhase::ManualFallback);
        inner.notice("warning", "manual_suspended", "کنترل پخش را دستی تغییر دادید؛ هم‌ترازی با قرارداد متوقف شد. برای بازگشت «ادامهٔ هم‌ترازی» را بزنید.");
    }
}

fn live_blocked(inner: &Arc<Inner>, core: &CoreState) -> bool {
    let live = core.loaded.as_ref().map(|l| l.is_live).unwrap_or(false);
    if live {
        inner.notice("info", "live_no_seek", "پخش زنده قابل پیمایش یا هم‌ترازی زمانی نیست.");
    }
    live
}

fn seek_local(inner: &Arc<Inner>, core: &mut CoreState, position_ms: f64) {
    if live_blocked(inner, core) {
        return;
    }
    let status = inner.with_engine(|e| e.status());
    let Some(st) = status else { return };
    if !st.loaded || !st.seekable {
        return;
    }
    let dur = st.duration_ms.or(core.loaded.as_ref().and_then(|l| l.duration_ms));
    let mut pos = position_ms.max(0.0);
    if let Some(d) = dur {
        if d.is_finite() && d > 0.0 {
            pos = pos.min((d - 10.0).max(0.0));
        }
    }
    inner.with_engine(|e| {
        let _ = e.seek_absolute(pos, true);
    });
    core.dirty = true;
}

fn apply_solo_intent(inner: &Arc<Inner>, core: &mut CoreState, intent: UserIntent) {
    let status = inner.with_engine(|e| e.status());
    match intent {
        UserIntent::Play => {
            inner.with_engine(|e| {
                let _ = e.play();
            });
        }
        UserIntent::Pause => {
            inner.with_engine(|e| {
                let _ = e.pause();
            });
        }
        UserIntent::TogglePlay => {
            let playing = status.as_ref().map(|s| s.phase == PlayerPhase::Playing).unwrap_or(false);
            inner.with_engine(|e| {
                if playing {
                    let _ = e.pause();
                } else {
                    let _ = e.play();
                }
            });
        }
        UserIntent::Seek { position_ms } => {
            seek_local(inner, core, position_ms);
        }
        UserIntent::SeekBy { delta_ms } => {
            let cur = status.as_ref().map(|s| s.position_ms).unwrap_or(0.0);
            seek_local(inner, core, cur + delta_ms);
        }
        UserIntent::SetRate { rate } => {
            let r = if rate.is_finite() { rate.clamp(0.25, 4.0) } else { 1.0 };
            core.solo_rate = r;
            core.prefs.rate = r;
            inner.with_engine(|e| {
                let _ = e.set_speed(r);
            });
            save_prefs(inner, core);
        }
        // Reactions and chat are a networked-session feature: in Solo and Manual Sync they are
        // intentionally inert (the UI hides them, and nothing is emitted locally).
        UserIntent::Reaction { .. }
        | UserIntent::Chat { .. }
        | UserIntent::RequestControl
        | UserIntent::ReleaseControl
        | UserIntent::ReadyToResume
        | UserIntent::Intermission => {}
    }
    core.dirty = true;
}

/// A playback intent from the local user. Solo → local engine; Host → authority (same as any
/// guest, including control-mode checks); Guest → sent to the host as USER_INTENT; Manual →
/// local engine and the offline contract is suspended until the user resumes it.
pub fn submit_intent(inner: &Arc<Inner>, core: &mut CoreState, intent: UserIntent) {
    match core.mode {
        Mode::Solo => apply_solo_intent(inner, core, intent),
        Mode::ManualSync => {
            if intent.affects_playback() {
                suspend_manual_if_needed(inner, core);
            }
            apply_solo_intent(inner, core, intent);
        }
        Mode::Host => {
            let device_id = core.device_id.clone();
            let stable = inner.host_stable_ms();
            let effects = core.host.as_mut().map(|h| h.authority.handle_intent(&device_id, intent, stable));
            if let Some(effects) = effects {
                host::process_host_effects(inner, core, effects, stable);
            }
        }
        Mode::Guest => {
            let Some(g) = core.guest.as_ref() else { return };
            if !g.auth_accepted {
                inner.notice("warning", "not_connected", "هنوز به نشست متصل نشده‌اید.");
                return;
            }
            let affects = intent.affects_playback();
            let allowed = match g.control_mode {
                ControlMode::Shared => true,
                ControlMode::HostOnly | ControlMode::GuestViewOnly => !affects,
                ControlMode::RequestControl => !affects || g.control_granted,
            };
            if !allowed {
                let text = match g.control_mode {
                    ControlMode::HostOnly => "در این نشست فقط میزبان کنترل پخش را دارد.",
                    ControlMode::GuestViewOnly => "در حالت «فقط تماشا» کنترل پخش در اختیار شما نیست.",
                    _ => "کنترل پخش به شما داده نشده است؛ از میزبان درخواست کنید.",
                };
                inner.notice("warning", "intent_denied", text);
                return;
            }
            let is_request = matches!(intent, UserIntent::RequestControl);
            g.ctl.send(Message::UserIntent(UserIntentMsg { intent }));
            if is_request {
                inner.notice("info", "control_requested", "درخواست کنترل برای میزبان ارسال شد.");
            }
        }
    }
    core.dirty = true;
}

fn current_track_cycle(tracks: &[cinema_media::TrackInfo], kind: &str, include_off: bool) -> Vec<Option<i64>> {
    let mut ids: Vec<Option<i64>> = tracks.iter().filter(|t| t.kind == kind).map(|t| Some(t.id)).collect();
    if include_off {
        ids.push(None);
    }
    ids
}

fn cycle_track(list: &[Option<i64>], current: Option<i64>) -> Option<i64> {
    if list.is_empty() {
        return None;
    }
    match list.iter().position(|id| *id == current) {
        Some(i) => list[(i + 1) % list.len()],
        None => list[0],
    }
}

pub const ASPECTS: &[Option<&str>] = &[None, Some("16:9"), Some("4:3"), Some("21:9"), Some("2.35:1"), Some("1:1")];

pub fn player_control(inner: &Arc<Inner>, core: &mut CoreState, ctl: PlayerControl) {
    let status = inner.with_engine(|e| e.status());
    let mut changed_prefs = false;
    match ctl {
        PlayerControl::SetVolume { volume } => {
            core.prefs.volume = volume.clamp(0.0, 100.0);
            inner.with_engine(|e| {
                let _ = e.set_volume(core.prefs.volume);
            });
            changed_prefs = true;
        }
        PlayerControl::AdjustVolume { delta } => {
            core.prefs.volume = (core.prefs.volume + delta).clamp(0.0, 100.0);
            inner.with_engine(|e| {
                let _ = e.set_volume(core.prefs.volume);
            });
            changed_prefs = true;
        }
        PlayerControl::SetMute { muted } => {
            core.prefs.muted = muted;
            inner.with_engine(|e| {
                let _ = e.set_mute(muted);
            });
            changed_prefs = true;
        }
        PlayerControl::ToggleMute => {
            core.prefs.muted = !core.prefs.muted;
            inner.with_engine(|e| {
                let _ = e.set_mute(core.prefs.muted);
            });
            changed_prefs = true;
        }
        PlayerControl::CycleAudioTrack => {
            if let Some(st) = &status {
                let list = current_track_cycle(&st.tracks, "audio", false);
                let cur = st.tracks.iter().find(|t| t.kind == "audio" && t.selected).map(|t| t.id);
                if let Some(next) = cycle_track(&list, cur) {
                    inner.with_engine(|e| {
                        let _ = e.set_audio_track(Some(next));
                    });
                }
            }
        }
        PlayerControl::SetAudioTrack { id } => {
            core.prefs.audio_track = id;
            inner.with_engine(|e| {
                let _ = e.set_audio_track(id);
            });
            changed_prefs = true;
        }
        PlayerControl::CycleSubtitleTrack => {
            if let Some(st) = &status {
                let list = current_track_cycle(&st.tracks, "sub", true);
                let cur = st.tracks.iter().find(|t| t.kind == "sub" && t.selected).map(|t| t.id);
                let next = cycle_track(&list, cur);
                core.prefs.subtitle_track = next;
                inner.with_engine(|e| {
                    let _ = e.set_subtitle_track(next);
                });
                changed_prefs = true;
            }
        }
        PlayerControl::SetSubtitleTrack { id } => {
            core.prefs.subtitle_track = id;
            inner.with_engine(|e| {
                let _ = e.set_subtitle_track(id);
            });
            changed_prefs = true;
        }
        PlayerControl::ToggleSubtitles => {
            core.prefs.subtitles_enabled = !core.prefs.subtitles_enabled;
            inner.with_engine(|e| {
                let _ = e.set_subtitles_visible(core.prefs.subtitles_enabled);
            });
            changed_prefs = true;
        }
        PlayerControl::AddSubtitle { path } => {
            let p = std::path::Path::new(&path);
            if !p.is_absolute() || !is_supported_subtitle_path(p) || !p.is_file() {
                inner.notice("error", "subtitle_invalid", "فایل زیرنویس باید یک فایل SRT/ASS/SSA/VTT موجود باشد.");
            } else {
                let res = inner.with_engine(|e| e.add_subtitle(&path, true));
                match res {
                    Some(Ok(())) => inner.notice("success", "subtitle_added", format!("زیرنویس «{}» اضافه شد.", p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())),
                    Some(Err(err)) => inner.notice("error", "subtitle_failed", format!("افزودن زیرنویس ناموفق بود: {err}")),
                    None => {}
                }
            }
        }
        PlayerControl::SetSubDelay { ms } => {
            core.prefs.sub_delay_ms = ms.clamp(-60_000.0, 60_000.0);
            inner.with_engine(|e| {
                let _ = e.set_sub_delay(core.prefs.sub_delay_ms);
            });
            changed_prefs = true;
        }
        PlayerControl::AdjustSubDelay { delta } => {
            core.prefs.sub_delay_ms = (core.prefs.sub_delay_ms + delta).clamp(-60_000.0, 60_000.0);
            inner.with_engine(|e| {
                let _ = e.set_sub_delay(core.prefs.sub_delay_ms);
            });
            changed_prefs = true;
            inner.notice("info", "sub_delay", format!("تأخیر زیرنویس: {} میلی‌ثانیه", core.prefs.sub_delay_ms.round() as i64));
        }
        PlayerControl::SetAudioDelay { ms } => {
            core.prefs.audio_delay_ms = ms.clamp(-60_000.0, 60_000.0);
            inner.with_engine(|e| {
                let _ = e.set_audio_delay(core.prefs.audio_delay_ms);
            });
            changed_prefs = true;
        }
        PlayerControl::AdjustAudioDelay { delta } => {
            core.prefs.audio_delay_ms = (core.prefs.audio_delay_ms + delta).clamp(-60_000.0, 60_000.0);
            inner.with_engine(|e| {
                let _ = e.set_audio_delay(core.prefs.audio_delay_ms);
            });
            changed_prefs = true;
            inner.notice("info", "audio_delay", format!("تأخیر صدا: {} میلی‌ثانیه", core.prefs.audio_delay_ms.round() as i64));
        }
        PlayerControl::StepFrame { direction } => {
            if core.mode == Mode::ManualSync {
                suspend_manual_if_needed(inner, core);
            }
            let dir = if direction >= 0 { 1 } else { -1 };
            let loaded = core.loaded.as_ref().map(|l| l.started && !l.is_live).unwrap_or(false);
            if loaded {
                inner.with_engine(|e| {
                    let _ = e.pause();
                    let _ = e.step_frame(dir);
                });
            }
        }
        PlayerControl::SetAspect { aspect } => {
            let valid = match aspect.as_deref() {
                None | Some("auto") => None,
                Some(a) if ASPECTS.iter().any(|x| *x == Some(a)) => Some(a.to_string()),
                Some(_) => None,
            };
            core.prefs.aspect = valid.clone();
            let apply = valid.clone();
            inner.with_engine(move |e| {
                let _ = e.set_aspect(apply.as_deref());
            });
            changed_prefs = true;
        }
        PlayerControl::CycleAspect => {
            let cur = core.prefs.aspect.as_deref();
            let idx = ASPECTS.iter().position(|a| *a == cur).unwrap_or(0);
            let next = ASPECTS[(idx + 1) % ASPECTS.len()].map(|s| s.to_string());
            core.prefs.aspect = next.clone();
            inner.with_engine(move |e| {
                let _ = e.set_aspect(next.as_deref());
            });
            changed_prefs = true;
            inner.notice("info", "aspect", format!("نسبت تصویر: {}", core.prefs.aspect.clone().unwrap_or_else(|| "خودکار".into())));
        }
        PlayerControl::SetZoom { mode } => {
            let m = match mode.as_str() {
                "fill" => "fill",
                "zoom" => "zoom",
                _ => "fit",
            };
            core.prefs.zoom = m.to_string();
            inner.with_engine(|e| {
                let _ = e.set_zoom(m);
            });
            changed_prefs = true;
        }
        PlayerControl::CycleZoom => {
            let next = match core.prefs.zoom.as_str() {
                "fit" => "fill",
                "fill" => "zoom",
                _ => "fit",
            };
            core.prefs.zoom = next.to_string();
            inner.with_engine(|e| {
                let _ = e.set_zoom(next);
            });
            changed_prefs = true;
            inner.notice("info", "zoom", format!("حالت نمایش: {}", match next { "fit" => "تناسب کامل", "fill" => "پر کردن کادر", _ => "بزرگ‌نمایی" }));
        }
        PlayerControl::SetHlsBitrate { value } => {
            let (allowed, is_hls, live) = {
                match core.loaded.as_ref() {
                    Some(l) => (!l.hls_variants.is_empty(), l.resolved.kind() == cinema_core::media::SourceKind::Hls, l.is_live),
                    None => (false, false, false),
                }
            };
            let _ = live;
            if !allowed || !is_hls {
                inner.notice("info", "hls_not_available", "انتخاب کیفیت فقط برای پخش HLS چندکیفیتی (M3U8) در دسترس است.");
            } else {
                let v = value.filter(|v| !v.is_empty() && v != "auto");
                let applied = v.clone().unwrap_or_else(|| "auto".into());
                let res = inner.with_engine(|e| e.set_hls_bitrate(&applied));
                if let Some(l) = core.loaded.as_mut() {
                    l.hls_bitrate = Some(applied.clone());
                }
                match res {
                    Some(Ok(())) => inner.notice("info", "hls_quality", if applied == "auto" { "کیفیت HLS: خودکار (ABR)".into() } else { format!("کیفیت HLS: {applied}") }),
                    Some(Err(e)) => inner.notice("warning", "hls_quality_failed", format!("تغییر کیفیت ممکن نشد: {e}")),
                    None => {}
                }
            }
        }
        PlayerControl::SeekTo { position_ms } => {
            if core.mode == Mode::ManualSync {
                suspend_manual_if_needed(inner, core);
            }
            seek_local(inner, core, position_ms);
        }
    }
    if changed_prefs {
        save_prefs(inner, core);
    }
    core.dirty = true;
}

/// Returns the playback phase the engine reports; used by the UI-driven "smart" buttons.
pub fn is_playing(inner: &Arc<Inner>) -> bool {
    inner.with_engine(|e| e.status().phase == PlayerPhase::Playing).unwrap_or(false)
}

/// Whether a predicted state allows autoplay: used only by callers that already validated.
pub fn authoritative_playing(state: &PlaybackState, now_host_ms: f64) -> bool {
    state.phase_at(now_host_ms) == PlaybackPhase::Playing
}
