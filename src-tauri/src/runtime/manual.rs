//! Manual Time Sync (offline contractual mode): time contract (position, absolute start UTC,
//! rate), Sync Card / Sync Code, preloading + readiness, countdown, and offline timeline
//! correction (soft rate correction + hard resync) driven by the same PlaybackFollower.

use std::sync::Arc;

use cinema_core::clock::WallJump;
use cinema_core::manual::{format_hms, OfflineTimeline, TimeContract, DEFAULT_START_LEAD_MS, MAX_TITLE_CHARS};
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_core::sync::TargetSource;
use cinema_media::PlayerStatus;

use crate::runtime::host::record_follower_output;
use crate::runtime::media::title_from;
use crate::runtime::{apply_player_commands, set_session_phase};
use crate::state::*;
use crate::types::*;

fn timeline_mode(core: &CoreState) -> bool {
    core.mode == Mode::ManualSync && core.manual.contract.is_some()
}

fn park_engine(inner: &Arc<Inner>, core: &CoreState, position_ms: f64, force_seek: bool) {
    let seekable = core.loaded.as_ref().map(|l| l.started && l.seekable).unwrap_or(false);
    let rate = core.manual.contract.as_ref().map(|c| c.rate).unwrap_or(1.0);
    let target = position_ms.max(0.0);
    inner.with_engine(|e| {
        let _ = e.pause();
        let _ = e.set_speed(rate);
        if seekable && force_seek {
            let _ = e.seek_absolute(target, true);
        }
    });
}

/// Create a Sync Card from the currently loaded media (local file or URL already open).
pub fn make_card(inner: &Arc<Inner>, core: &mut CoreState, position_ms: Option<f64>, start_in_ms: Option<f64>, title: Option<String>) -> Result<SyncCardResult, String> {
    if core.host.is_some() || core.guest.is_some() {
        return Err("در نشست شبکه‌ای نمی‌توان کارت سینک دستی ساخت؛ ابتدا نشست را ببندید.".into());
    }
    let (default_title, duration_ms, current_pos, seekable, live) = {
        let Some(l) = core.loaded.as_ref().filter(|l| l.started) else {
            return Err("برای ساخت کارت سینک، ابتدا یک فیلم را باز کنید.".into());
        };
        let pos = inner.with_engine(|e| e.status().position_ms).unwrap_or(0.0);
        (l.title(), l.duration_ms, pos, l.seekable, l.is_live)
    };
    if live {
        return Err("پخش زنده از همگام‌سازی زمانی پشتیبانی نمی‌شود؛ فقط ویدیوی قابل‌پیمایش (VOD) مجاز است.".into());
    }
    let now = inner.wall_ms();
    let lead = start_in_ms.unwrap_or(core.prefs.manual_lead_ms.max(5_000.0)).clamp(2_000.0, 3_600_000.0);
    let start = now + lead;
    let mut pos = position_ms.unwrap_or(current_pos).max(0.0);
    if let Some(d) = duration_ms {
        if d > 0.0 {
            pos = pos.min((d - 1_000.0).max(0.0));
        }
    }
    let _ = seekable;
    let title = title.unwrap_or(default_title).chars().take(MAX_TITLE_CHARS).collect::<String>();
    let mut contract = TimeContract::new(title, pos, start, core.solo_rate.clamp(0.25, 4.0));
    contract.duration_ms = duration_ms;
    contract.validate().map_err(|e| format!("قرارداد زمانی نامعتبر است: {e}"))?;
    let code = contract.to_sync_code().map_err(|e| format!("ساخت کد سینک ناموفق بود: {e}"))?;
    let text = contract.to_sync_text().map_err(|e| format!("ساخت کارت سینک ناموفق بود: {e}"))?;
    let result = SyncCardResult { code, text, contract: contract.clone() };
    arm_contract(inner, core, contract, false);
    Ok(result)
}

/// Current contract rendered as a Sync Card / Sync Code (after reschedule or edits).
pub fn current_card(inner: &Arc<Inner>, core: &CoreState) -> Result<SyncCardResult, String> {
    let _ = inner;
    let Some(c) = core.manual.contract.as_ref() else {
        return Err("قرارداد زمانی فعالی وجود ندارد.".into());
    };
    let code = c.to_sync_code().map_err(|e| format!("ساخت کد سینک ناموفق بود: {e}"))?;
    let text = c.to_sync_text().map_err(|e| format!("ساخت کارت سینک ناموفق بود: {e}"))?;
    Ok(SyncCardResult { code, text, contract: c.clone() })
}

/// Parse a pasted Sync Card text or Sync Code and arm the offline contract.
pub fn apply_card(inner: &Arc<Inner>, core: &mut CoreState, input: &str) -> Result<TimeContract, String> {
    if core.host.is_some() || core.guest.is_some() {
        return Err("در نشست شبکه‌ای نمی‌توان کارت سینک دستی را اعمال کرد؛ ابتدا نشست را ببندید.".into());
    }
    let contract = TimeContract::parse(input).map_err(|e| match e {
        cinema_core::manual::SyncCodeError::ChecksumMismatch => "کد سینک دست‌کاری شده یا ناقص است (چک‌سام مطابقت ندارد).".to_string(),
        other => format!("کد یا کارت سینک نامعتبر است: {other}"),
    })?;
    let Some(l) = core.loaded.as_ref().filter(|l| l.started) else {
        return Err("ابتدا همان فیلم کارت سینک را روی این دستگاه باز کنید، سپس کد سینک را اعمال کنید.".into());
    };
    if l.is_live {
        return Err("پخش زنده از همگام‌سازی دستی پشتیبانی نمی‌شود.".into());
    }
    if let (Some(local_d), Some(remote_d)) = (l.duration_ms, contract.duration_ms) {
        if (local_d - remote_d).abs() > 3_000.0 {
            inner.notice(
                "warning",
                "manual_duration_diff",
                format!(
                    "مدت فیلم شما ({}) با قرارداد ({}) حدود {} ثانیه تفاوت دارد؛ ممکن است نسخهٔ متفاوتی باشد.",
                    format_hms(local_d),
                    format_hms(remote_d),
                    ((local_d - remote_d).abs() / 1000.0).round() as i64
                ),
            );
        }
    }
    let mut contract = contract;
    if contract.duration_ms.is_none() {
        contract.duration_ms = l.duration_ms;
    }
    let now = inner.wall_ms();
    let late = now - contract.start_at_utc_ms;
    // Within a short grace window a late apply starts immediately; otherwise it is surfaced as
    // "Missed" and the user decides whether to join late (with timeline correction).
    let auto_late = late >= 0.0 && late <= 2_000.0;
    arm_contract(inner, core, contract.clone(), auto_late);
    Ok(contract)
}

fn arm_contract(inner: &Arc<Inner>, core: &mut CoreState, contract: TimeContract, start_late: bool) {
    let now = inner.wall_ms();
    let timeline = OfflineTimeline::from_contract(&contract);
    let before_start = now < contract.start_at_utc_ms;
    let state = if before_start {
        ManualState::Armed
    } else if start_late {
        ManualState::Running
    } else {
        ManualState::Missed
    };
    let late_by = timeline.late_by_ms(now);
    let expected = timeline.expected_position(now);
    let start_pos = contract.position_ms;
    core.mode = Mode::ManualSync;
    core.manual = ManualRuntime {
        contract: Some(contract),
        timeline: Some(timeline),
        state,
        prep_ready: false,
        prep_detail: String::new(),
        suspended_reason: None,
        clock_jump_warning: None,
        started_at_ms: now,
        last_drift_ms: None,
        last_correction: 0.0,
        last_expected_ms: None,
        late_by_ms: late_by,
    };
    core.follower.reset();
    core.follower.set_offset_ms(core.prefs.manual_offset_ms);
    core.diag.reset_session();
    core.last_countdown_osd = None;
    let _ = inner;
    match state {
        ManualState::Armed => {
            park_engine(inner, core, start_pos, true);
            set_session_phase(core, SessionPhase::Ready);
        }
        ManualState::Running => {
            park_engine(inner, core, expected, true);
            set_session_phase(core, SessionPhase::Synchronized);
        }
        ManualState::Missed => {
            park_engine(inner, core, expected, true);
            set_session_phase(core, SessionPhase::Error);
        }
        _ => {}
    }
    core.dirty = true;
}

fn reset_manual_runtime(core: &mut CoreState) {
    core.manual = ManualRuntime::default();
    core.follower.reset();
    core.follower.set_offset_ms(0.0);
    core.last_countdown_osd = None;
    core.last_follower_drift_ms = None;
    core.last_follower_correction = 0.0;
    core.last_follower_target_ms = None;
    core.last_follower_expected_rate = None;
    core.last_follower_had_target = false;
}

/// Cancel manual sync without touching the mode (used when media is replaced).
pub fn cancel_silent(core: &mut CoreState) {
    let was = core.mode == Mode::ManualSync;
    reset_manual_runtime(core);
    if was {
        core.mode = Mode::Solo;
        core.session_fsm.set(SessionPhase::Idle);
    }
    core.dirty = true;
}

/// User cancelled manual sync; playback continues independently from the current position.
pub fn cancel(inner: &Arc<Inner>, core: &mut CoreState) {
    if core.mode != Mode::ManualSync {
        return;
    }
    reset_manual_runtime(core);
    core.mode = Mode::Solo;
    core.session_fsm.set(SessionPhase::Idle);
    inner.with_engine(|e| {
        let _ = e.pause();
        let _ = e.set_speed(core.solo_rate);
    });
    inner.notice("info", "manual_cancelled", "هم‌ترازی دستی لغو شد.");
    core.dirty = true;
}

/// Join a contract whose start instant has passed (or is about to): start now and let the
/// offline timeline correction jump to the expected position.
pub fn join_late(inner: &Arc<Inner>, core: &mut CoreState) {
    if !timeline_mode(core) {
        return;
    }
    let now = inner.wall_ms();
    let Some(tl) = core.manual.timeline.clone() else { return };
    if core.manual.state == ManualState::Running || core.manual.state == ManualState::Finished {
        return;
    }
    let expected = tl.expected_position(now);
    let late = tl.late_by_ms(now);
    core.manual.state = ManualState::Running;
    core.manual.late_by_ms = late;
    core.manual.suspended_reason = None;
    core.follower.reset();
    core.follower.set_offset_ms(core.prefs.manual_offset_ms);
    park_engine(inner, core, expected, true);
    set_session_phase(core, SessionPhase::Synchronized);
    if late > 1_500.0 {
        inner.notice("info", "manual_joined_late", format!("با {} تأخیر به خط زمانی قرارداد پیوستید؛ جبران آفلاین اعمال می‌شود.", format_hms(late)));
    } else if late < 0.0 {
        inner.notice("info", "manual_waiting", format!("در موقعیت قرارداد منتظر شروع هم‌زمان می‌مانیم ({} تا شروع).", format_hms(-late)));
    }
    core.dirty = true;
}

/// Resume after the user overrode playback manually (suspended state).
pub fn resume_contract(inner: &Arc<Inner>, core: &mut CoreState) {
    if !timeline_mode(core) || core.manual.state != ManualState::Suspended {
        return;
    }
    core.manual.state = ManualState::Running;
    core.manual.suspended_reason = None;
    core.follower.reset();
    core.follower.set_offset_ms(core.prefs.manual_offset_ms);
    inner.notice("info", "manual_resumed", "هم‌ترازی با قرارداد زمانی از سر گرفته شد؛ موقعیت اصلاح می‌شود.");
    core.dirty = true;
}

/// Change the contractual start instant (absolute UTC ms, or `None` for a fresh default lead).
pub fn reschedule(inner: &Arc<Inner>, core: &mut CoreState, new_start_utc_ms: Option<f64>) -> Result<TimeContract, String> {
    if !timeline_mode(core) {
        return Err("هم‌ترازی دستی فعال نیست.".into());
    }
    let now = inner.wall_ms();
    let start = new_start_utc_ms.unwrap_or_else(|| now + DEFAULT_START_LEAD_MS.max(core.prefs.manual_lead_ms));
    if start < now + 1_000.0 {
        return Err("زمان شروع جدید باید دست‌کم ۱ ثانیه بعد از اکنون باشد.".into());
    }
    let Some(tl) = core.manual.timeline.as_ref() else { return Err("قرارداد زمانی موجود نیست.".into()) };
    let _ = tl;
    let mut contract = core.manual.contract.clone().ok_or("قرارداد زمانی موجود نیست.")?;
    contract.start_at_utc_ms = start;
    contract.validate().map_err(|e| format!("زمان شروع نامعتبر است: {e}"))?;
    arm_contract(inner, core, contract.clone(), false);
    inner.notice("info", "manual_rescheduled", format!("زمان شروع هم‌زمان به {} (UTC) تغییر کرد.", cinema_core::manual::format_utc_iso(start)));
    Ok(contract)
}

/// Update the position/rate of the contract before it starts (re-arm parked player).
pub fn update_contract(inner: &Arc<Inner>, core: &mut CoreState, position_ms: Option<f64>, rate: Option<f64>) -> Result<TimeContract, String> {
    if !timeline_mode(core) {
        return Err("هم‌ترازی دستی فعال نیست.".into());
    }
    if core.manual.state == ManualState::Running {
        return Err("پس از شروع پخش، موقعیت و سرعت قرارداد قابل ویرایش نیست؛ می‌توانید زمان شروع را تغییر دهید یا از نو هم‌تراز کنید.".into());
    }
    let mut contract = core.manual.contract.clone().ok_or("قرارداد زمانی موجود نیست.")?;
    if let Some(p) = position_ms {
        contract.position_ms = p.max(0.0);
    }
    if let Some(r) = rate {
        contract.rate = r.clamp(0.25, 4.0);
    }
    contract.validate().map_err(|e| format!("مقادیر قرارداد نامعتبر است: {e}"))?;
    arm_contract(inner, core, contract.clone(), false);
    Ok(contract)
}

/// System clock jump handler for manual contracts (networked sessions use monotonic host time
/// and are unaffected). The anchored UTC clock has already been re-anchored when this runs.
pub fn handle_clock_jump(inner: &Arc<Inner>, core: &mut CoreState, jump: WallJump) {
    if core.mode != Mode::ManualSync {
        return;
    }
    let Some(tl) = core.manual.timeline.clone() else { return };
    let now = jump.new_wall_ms;
    let dir = if jump.delta_ms > 0.0 { "جلو" } else { "عقب" };
    let secs = (jump.delta_ms.abs() / 1000.0).round() as i64;
    let msg = format!("ساعت سیستم {secs} ثانیه {dir} رفت؛ زمان‌بندی قرارداد بر اساس ساعت جدید بازمحاسبه شد.");
    core.manual.clock_jump_warning = Some(msg.clone());
    match core.manual.state {
        ManualState::Armed => {
            let remaining = tl.start_at_utc_ms - now;
            if remaining <= 0.0 {
                let late_by = -remaining;
                core.manual.late_by_ms = late_by;
                if late_by <= 2_500.0 && core.manual.prep_ready {
                    core.manual.state = ManualState::Running;
                    core.follower.reset();
                    park_engine(inner, core, tl.expected_position(now), true);
                    inner.notice("warning", "clock_jump_starting_late", format!("{msg} شروع کمی دیرتر انجام می‌شود و جبران می‌شود."));
                } else {
                    core.manual.state = ManualState::Missed;
                    inner.notice("warning", "clock_jump_missed", format!("{msg} اکنون {} از زمان شروع گذشته است؛ می‌توانید با جبران زمانی بپیوندید.", format_hms(late_by)));
                }
            } else {
                inner.notice("info", "clock_changed", msg);
            }
        }
        ManualState::Running => {
            // The offline follower sees a jump-sized drift and applies a hard resync (seeking to
            // the contractual position for the new wall clock) with a cooldown, or soft-corrects
            // it when the jump is small.
            inner.notice("warning", "clock_jump_running", format!("{msg} موقعیت پخش با خط زمانی قرارداد اصلاح می‌شود."));
        }
        _ => {}
    }
    core.dirty = true;
}

pub fn tick_manual(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&PlayerStatus>, wall: f64, _mono: f64) {
    if core.mode != Mode::ManualSync {
        return;
    }
    let Some(tl) = core.manual.timeline.clone() else { return };
    let Some(contract) = core.manual.contract.clone() else { return };

    // 1. Preload / readiness from real engine state only.
    let (ready, detail) = match status {
        None => (false, "موتور پخش در دسترس نیست".to_string()),
        Some(st) => {
            let l = core.loaded.as_ref().filter(|l| l.started);
            if l.is_none() {
                (false, "در انتظار بارگذاری فیلم…".into())
            } else if l.map(|l| l.is_live).unwrap_or(false) {
                (false, "پخش زنده پشتیبانی نمی‌شود".into())
            } else if st.loading || st.phase == PlayerPhase::Loading {
                (false, "در حال بارگذاری فیلم…".into())
            } else if st.phase == PlayerPhase::Error {
                (false, "خطا در پخش فیلم".into())
            } else if st.phase == PlayerPhase::Buffering || st.buffering {
                (false, "بافرینگ…".into())
            } else {
                (true, "آماده".into())
            }
        }
    };
    core.manual.prep_ready = ready;
    core.manual.prep_detail = detail;

    match core.manual.state {
        ManualState::Idle | ManualState::Finished => return,
        ManualState::Armed => {
            let remaining = tl.start_at_utc_ms - wall;
            core.manual.late_by_ms = 0.0;
            // Keep the player parked exactly at the contractual start position.
            if let Some(st) = status {
                let drift = st.position_ms - contract.position_ms;
                let seekable = core.loaded.as_ref().map(|l| l.seekable).unwrap_or(false);
                if st.phase == PlayerPhase::Playing {
                    inner.with_engine(|e| {
                        let _ = e.pause();
                    });
                } else if seekable && !st.seeking && drift.abs() > 400.0 {
                    inner.with_engine(|e| {
                        let _ = e.seek_absolute(contract.position_ms, true);
                    });
                }
            }
            if remaining <= 0.0 {
                if ready {
                    core.manual.state = ManualState::Running;
                    core.manual.late_by_ms = -remaining;
                    core.follower.reset();
                    core.follower.set_offset_ms(core.prefs.manual_offset_ms);
                    set_session_phase(core, SessionPhase::Synchronized);
                    inner.notice("success", "manual_started", "زمان قرارداد فرا رسید؛ پخش هم‌زمان آغاز شد.");
                } else {
                    core.manual.state = ManualState::Missed;
                    core.manual.late_by_ms = -remaining;
                    set_session_phase(core, SessionPhase::Error);
                    inner.notice("warning", "manual_missed", format!("زمان شروع گذشت اما پخش آماده نبود ({}). می‌توانید دیرتر بپیوندید یا زمان شروع را تغییر دهید.", core.manual.prep_detail.clone()));
                }
            } else {
                let phase = if remaining <= 10_000.0 { SessionPhase::Countdown } else { SessionPhase::Ready };
                set_session_phase(core, phase);
            }
        }
        ManualState::Missed => {
            core.manual.late_by_ms = tl.late_by_ms(wall);
            set_session_phase(core, SessionPhase::Error);
        }
        ManualState::Suspended => {
            core.manual.late_by_ms = tl.late_by_ms(wall);
        }
        ManualState::Running => {
            let expected = tl.expected_position(wall);
            core.manual.late_by_ms = tl.late_by_ms(wall);
            core.manual.last_expected_ms = Some(expected);
            let local = core.local_playback(status);
            let out = core.follower.poll(wall, TargetSource::Offline { target_ms: expected, playing: true, base_rate: contract.rate }, &local);
            apply_player_commands(inner, core, &out.commands);
            record_follower_output(inner, core, &out, wall);
            core.manual.last_drift_ms = out.drift_ms;
            core.manual.last_correction = out.rate_correction;
            let correcting = out.rate_correction.abs() > 1e-9;
            if core.manual.last_drift_ms.map(|d| d.abs() > core.prefs.hard_resync_ms).unwrap_or(false) {
                // The follower has already issued (or is about to issue) the hard resync seek.
                core.session_summary_notes.retain(|n| !n.starts_with("manual_hard_resync:"));
                core.session_summary_notes.push("manual_hard_resync:1".into());
            }
            set_session_phase(core, if correcting { SessionPhase::Resyncing } else { SessionPhase::Synchronized });
        }
    }

    // 2. Countdown text on the native video surface for the final seconds before start.
    if core.manual.state == ManualState::Armed {
        let remaining = tl.start_at_utc_ms - wall;
        let osd = if remaining <= 5_000.0 && remaining > 0.0 { Some((remaining / 1000.0).ceil() as i64) } else { None };
        if osd != core.last_countdown_osd {
            core.last_countdown_osd = osd;
            if status.is_some() {
                if let Some(n) = osd {
                    inner.with_engine(|e| e.show_text(&format!("شروع پخش  •  {}", n.max(1)), 1150));
                }
            }
        }
    }
    let _ = title_from;
}
