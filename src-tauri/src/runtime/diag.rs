//! Session diagnostics: built only from real measurements (clock samples, telemetry, engine
//! status, drift controller). Export is sanitized: no tokens, no secrets, no full URLs.

use std::sync::Arc;

use cinema_core::manual::{format_timecode, format_utc_iso};
use cinema_core::protocol::Role;
use cinema_core::statemachine::PlayerPhase;
use cinema_media::mpv::PlayerStatus;

use crate::state::*;
use crate::types::*;

pub fn build_diagnostics(inner: &Arc<Inner>, core: &CoreState, status: Option<&PlayerStatus>) -> DiagnosticsSnapshot {
    let wall = inner.wall_ms();
    let mono = inner.mono_ms();
    let stable = inner.host_stable_ms();

    let mut connection_status = "offline".to_string();
    let mut peer: Option<String> = None;
    let mut endpoint: Option<String> = None;
    let mut rtt_ms: Option<f64> = None;
    let mut jitter_ms: Option<f64> = None;
    let mut clock_offset_ms: Option<f64> = None;
    let mut clock_uncertainty_ms: Option<f64> = None;
    let mut clock_samples = 0usize;
    let mut clock_calibrated = false;
    let mut local_target_ref: Option<f64> = None;
    let mut last_heartbeat_age_ms: Option<f64> = None;
    let mut last_state_revision: Option<u64> = None;
    let mut reconnect_attempts = 0u32;
    let mut partner_positions: Vec<PartnerEstimateUi> = Vec::new();
    let mut base_rate = if core.mode == Mode::Solo { core.solo_rate } else { core.prefs.rate };
    let mut notes: Vec<String> = Vec::new();

    match core.mode {
        Mode::Solo => {
            connection_status = "offline_solo".into();
        }
        Mode::ManualSync => {
            connection_status = "offline_manual_sync".into();
            if let Some(c) = &core.manual.contract {
                base_rate = c.rate;
                notes.push(format!(
                    "قرارداد دستی: شروع {} (UTC)، موقعیت {}، سرعت {:.3}x",
                    format_utc_iso(c.start_at_utc_ms),
                    format_timecode(c.position_ms),
                    c.rate
                ));
            }
            if let Some(tl) = &core.manual.timeline {
                local_target_ref = Some(tl.expected_position(wall));
            }
        }
        Mode::Host => {
            if let Some(h) = &core.host {
                let connected = h.authority.guests().filter(|g| g.info.connected).count();
                connection_status = if connected > 0 { "host_with_guests".into() } else { "host_listening".into() };
                endpoint = Some(format!("{}:{}", h.bind_ip, h.ctl.local_addr.port()));
                peer = h.authority.guests().find(|g| g.info.connected).map(|g| g.info.name.clone());
                rtt_ms = Some(h.quality_sent.rtt_ms);
                jitter_ms = Some(h.quality_sent.jitter_ms);
                clock_offset_ms = Some(0.0);
                clock_uncertainty_ms = Some(h.quality_sent.uncertainty_ms);
                clock_calibrated = true;
                let st = h.authority.state();
                base_rate = st.base_rate;
                local_target_ref = Some(st.position_at(stable));
                last_state_revision = Some(st.state_revision);
                let now = stable;
                last_heartbeat_age_ms = h.authority.guests().filter(|g| g.info.connected).map(|g| (now - g.info.last_seen_host_ms).max(0.0)).fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.min(v))));
                for g in h.authority.guests().filter(|g| g.info.connected) {
                    if let Some(t) = &g.info.telemetry {
                        let pos = t.estimated_position(now);
                        partner_positions.push(PartnerEstimateUi {
                            device_id: g.info.device_id.clone(),
                            name: g.info.name.clone(),
                            position_ms: pos,
                            drift_ms: local_target_ref.map(|r| pos - r).unwrap_or(0.0),
                            buffering: t.buffering,
                            buffered_ms: t.buffered_ms,
                            hwdec: Some(t.hwdec.clone()),
                            dropped_frames: t.dropped_frames,
                        });
                    }
                }
                notes.push(format!("سرور تعبیه‌شده فقط روی نشانی خصوصی {} ({}) Bind شده است؛ هیچ Bind عمومی یا Funnel وجود ندارد.", h.bind_ip, h.net_kind.as_str()));
            }
        }
        Mode::Guest => {
            if let Some(g) = &core.guest {
                let cal = core.shared_clock.is_calibrated();
                connection_status = if g.pending_approval {
                    "pending_approval".into()
                } else if g.reconnecting || !g.connected {
                    "reconnecting".into()
                } else if g.auth_accepted {
                    "connected".into()
                } else {
                    "connecting".into()
                };
                peer = g.participants.iter().find(|p| p.role == Role::Host).map(|p| p.name.clone()).or_else(|| Some(g.host_name.clone()));
                endpoint = Some(g.host_input.clone());
                rtt_ms = Some(core.shared_clock.rtt_ms());
                jitter_ms = Some(core.shared_clock.jitter_ms());
                clock_offset_ms = Some(core.shared_clock.offset_ms());
                clock_uncertainty_ms = Some(core.shared_clock.uncertainty_ms());
                clock_samples = core.shared_clock.samples();
                clock_calibrated = cal;
                reconnect_attempts = g.reconnect_attempt.unwrap_or(0);
                last_state_revision = Some(g.last_state_revision);
                let host_now = core.shared_clock.host_now(mono);
                if let Some(st) = &g.state {
                    base_rate = st.base_rate;
                    local_target_ref = Some(st.position_at(host_now));
                }
                if cal && g.last_snapshot_host_ms > 0.0 {
                    last_heartbeat_age_ms = Some((host_now - g.last_snapshot_host_ms).max(0.0));
                }
                for p in g.participants.iter().filter(|p| p.role == Role::Host) {
                    if let Some(t) = &p.telemetry {
                        let pos = t.estimated_position(host_now);
                        partner_positions.push(PartnerEstimateUi {
                            device_id: p.device_id.clone(),
                            name: p.name.clone(),
                            position_ms: pos,
                            drift_ms: local_target_ref.map(|r| pos - r).unwrap_or(0.0),
                            buffering: t.buffering,
                            buffered_ms: t.buffered_ms,
                            hwdec: Some(t.hwdec.clone()),
                            dropped_frames: t.dropped_frames,
                        });
                    }
                }
                if !cal {
                    notes.push("ساعت مشترک هنوز کالیبره نشده است؛ هیچ دستور زمان‌بندی‌شده‌ای اجرا نمی‌شود و «هم‌زمان‌شده» نمایش داده نمی‌شود.".into());
                }
            }
        }
    }

    let local_position_ms = status.map(|s| s.position_ms).unwrap_or(0.0);
    let drift_ms = match core.mode {
        Mode::ManualSync => core.manual.last_drift_ms,
        _ => core.last_follower_drift_ms,
    };
    let rate_correction = match core.mode {
        Mode::ManualSync => core.manual.last_correction,
        _ => core.last_follower_correction,
    };
    let effective_rate = core.last_follower_expected_rate.unwrap_or(base_rate * (1.0 + rate_correction));
    let exactly_on_contract = if core.mode == Mode::ManualSync && core.manual.state == ManualState::Running {
        drift_ms.map(|d| d.abs() <= core.prefs.deadband_ms)
    } else {
        None
    };

    if core.loaded.as_ref().map(|l| l.is_live).unwrap_or(false) {
        notes.push("منبع فعلی پخش زنده است؛ پخش زنده از همگام‌سازی زمانی دقیق خارج است.".into());
    }
    if let Some(e) = &core.engine_error {
        notes.push(format!("موتور پخش: {e}"));
    }
    if let Some(st) = status {
        if st.hwdec_failed {
            notes.push("رمزگشایی سخت‌افزاری ناموفق بود و به پخش نرم‌افزاری برگشتیم.".into());
        } else if let Some(hw) = &st.hwdec_current {
            notes.push(format!("رمزگشای فعال: {hw} ({})", st.current_vo.clone().unwrap_or_else(|| "vo نامشخص".into())));
        }
    }
    if !core.tailscale_status.installed {
        notes.push(core.tailscale_status.hint().to_string());
    } else if !core.tailscale_status.is_ready() {
        notes.push(core.tailscale_status.hint().to_string());
    }
    for n in &core.session_summary_notes {
        notes.push(cinema_core::diagnostics::sanitize_diagnostic_line(n));
    }
    if connection_status == "host_with_guests" || connection_status == "connected" {
        notes.push("کانال کنترل: WebSocket روی آدرس خصوصی؛ توکن‌ها فقط در حافظه‌اند و در این خروجی وجود ندارند.".into());
    }

    let summary = core.diag.summary();
    DiagnosticsSnapshot {
        now_ms: wall,
        mode: core.mode,
        session_phase: core.session_fsm.phase(),
        player_phase: core.player_fsm.phase(),
        connection_status,
        route: None,
        peer,
        endpoint,
        rtt_ms,
        jitter_ms,
        clock_offset_ms,
        clock_uncertainty_ms,
        clock_samples,
        clock_calibrated,
        local_position_ms,
        target_position_ms: if core.last_follower_had_target { core.last_follower_target_ms } else { local_target_ref },
        partner_positions,
        drift_ms,
        rate_correction,
        effective_rate,
        base_rate,
        buffered_ms: status.and_then(|s| s.cache_duration_ms),
        buffer_hint: core.buffer_hint.clone(),
        last_heartbeat_age_ms,
        last_state_revision,
        last_command_id: core.follower.last_command_id().map(|s| s.to_string()),
        exactly_on_contract,
        reconnect_attempts,
        dropped_frames: status.map(|s| s.dropped_frames).unwrap_or(0),
        decoder_dropped_frames: status.map(|s| s.decoder_dropped_frames).unwrap_or(0),
        hwdec_requested: status.map(|s| s.hwdec_requested.clone()),
        hwdec_current: status.and_then(|s| s.hwdec_current.clone()),
        hwdec_failed: status.map(|s| s.hwdec_failed).unwrap_or(false),
        decoder_vo: status.and_then(|s| s.current_vo.clone()),
        hard_resyncs: core.diag.hard_resyncs,
        soft_adjustments: core.diag.soft_adjustments,
        metrics: summary,
        drift_history: core.diag.drift_history(),
        rtt_history: core.diag.rtt_history(),
        tailscale: core.tailscale_status.clone(),
        last_error: core.last_error.clone(),
        notes,
    }
}

/// Sanitized, self-contained diagnostics text suitable for sharing in a bug report.
pub fn export_diagnostics(inner: &Arc<Inner>, core: &CoreState, status: Option<&PlayerStatus>) -> String {
    let d = build_diagnostics(inner, core, status);
    let header = format!(
        "Baham Bin diagnostics v1\nExported (UTC): {}\nApp: {}\nPlatform: {} {}\nMode: {:?}\nSession phase: {:?}\nPlayer phase: {:?}\n",
        format_utc_iso(inner.wall_ms()),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        core.mode,
        core.session_fsm.phase(),
        core.player_fsm.phase(),
    );
    let json = serde_json::to_string_pretty(&d).unwrap_or_else(|_| "{}".into());
    let raw = format!("{header}\n{json}\n");
    cinema_core::diagnostics::sanitize_diagnostic_text(&raw)
}

/// Wrapper so other modules can read the player phase without importing statemachine.
pub fn is_player_playing(p: PlayerPhase) -> bool {
    p == PlayerPhase::Playing
}
