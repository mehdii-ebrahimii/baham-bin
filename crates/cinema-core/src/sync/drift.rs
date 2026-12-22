//! Adaptive Drift Correction.
//!
//! Three tiers:
//!  - Deadband: |drift| < deadband → no correction.
//!  - Soft correction: gradually scale playback rate by at most `max_rate_correction`.
//!  - Hard resync: a controlled seek when the drift stays large (hysteresis + cooldown).
//!
//! The controller is pure: the caller passes the local monotonic time, the measured drift
//! (`local_position - target_position`), the user's base rate and playback flags. It returns
//! the action to apply. Correction is always expressed relative to the user's base rate.

#[derive(Clone, Debug)]
pub struct DriftConfig {
    /// Enter soft correction above this drift.
    pub deadband_ms: f64,
    /// Leave soft correction below this drift (hysteresis).
    pub exit_deadband_ms: f64,
    /// Drift at which soft correction reaches its maximum rate change.
    pub soft_max_ms: f64,
    /// Hard resync threshold (only when the source is seekable).
    pub hard_threshold_ms: f64,
    /// Drift must stay above the hard threshold for this long before seeking.
    pub hard_sustain_ms: f64,
    /// Maximum relative rate change (0.03 = ±3%).
    pub max_rate_correction: f64,
    /// No corrections at all for this long after a hard resync.
    pub resync_cooldown_ms: f64,
}

impl Default for DriftConfig {
    fn default() -> Self {
        Self {
            deadband_ms: 100.0,
            exit_deadband_ms: 60.0,
            soft_max_ms: 700.0,
            hard_threshold_ms: 1_200.0,
            hard_sustain_ms: 800.0,
            max_rate_correction: 0.03,
            resync_cooldown_ms: 4_000.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriftModeKind {
    Normal,
    Soft,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackFlags {
    pub playing: bool,
    pub buffering: bool,
    pub seeking: bool,
    pub ready: bool,
    pub source_seekable: bool,
}

impl PlaybackFlags {
    pub fn playing_ready(seekable: bool) -> Self {
        Self { playing: true, buffering: false, seeking: false, ready: true, source_seekable: seekable }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DriftAction {
    None,
    /// Set the effective playback rate (base rate × correction).
    SetRate(f64),
    /// Seek to the target position (host/session timeline coordinates).
    HardResync { target_position_ms: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DriftOutput {
    pub action: DriftAction,
    /// Effective playback rate the player should be running at.
    pub rate: f64,
    /// Correction factor in [-max, +max], independent of the base rate.
    pub rate_correction: f64,
    pub mode: DriftModeKind,
}

pub struct DriftController {
    cfg: DriftConfig,
    mode: DriftModeKind,
    active_correction: f64,
    last_emitted_rate: f64,
    hard_out_since: Option<f64>,
    cooldown_until: Option<f64>,
    hard_resyncs: u32,
    soft_adjustments: u32,
}

impl DriftController {
    pub fn new(cfg: DriftConfig) -> Self {
        Self {
            cfg,
            mode: DriftModeKind::Normal,
            active_correction: 0.0,
            last_emitted_rate: 1.0,
            hard_out_since: None,
            cooldown_until: None,
            hard_resyncs: 0,
            soft_adjustments: 0,
        }
    }

    pub fn config(&self) -> &DriftConfig {
        &self.cfg
    }

    pub fn set_config(&mut self, cfg: DriftConfig) {
        self.cfg = cfg;
    }

    pub fn mode(&self) -> DriftModeKind {
        self.mode
    }

    pub fn active_correction(&self) -> f64 {
        self.active_correction
    }

    pub fn hard_resync_count(&self) -> u32 {
        self.hard_resyncs
    }

    pub fn soft_adjustment_count(&self) -> u32 {
        self.soft_adjustments
    }

    pub fn in_cooldown(&self, now_local_ms: f64) -> bool {
        self.cooldown_until.map(|t| now_local_ms < t).unwrap_or(false)
    }

    /// Reset transient state (e.g. after a new command, media change, pause or epoch change).
    pub fn reset(&mut self) {
        self.mode = DriftModeKind::Normal;
        self.active_correction = 0.0;
        self.hard_out_since = None;
        self.cooldown_until = None;
    }

    /// Forget cooldown too (full reset on media change / disconnect).
    pub fn hard_reset(&mut self) {
        self.reset();
        self.last_emitted_rate = 1.0;
    }

    fn hold(&mut self, base_rate: f64) -> DriftOutput {
        self.active_correction = 0.0;
        let action = if (base_rate - self.last_emitted_rate).abs() > 1e-4 {
            self.last_emitted_rate = base_rate;
            DriftAction::SetRate(base_rate)
        } else {
            DriftAction::None
        };
        DriftOutput { action, rate: base_rate, rate_correction: 0.0, mode: self.mode }
    }

    /// Feed one drift observation. `drift_ms = local_position - target_position`
    /// (positive = local playback is ahead of the session timeline).
    pub fn update(
        &mut self,
        now_local_ms: f64,
        drift_ms: f64,
        base_rate: f64,
        flags: &PlaybackFlags,
        target_position_ms: f64,
    ) -> DriftOutput {
        // Never correct while the player is not in steady playback.
        if !flags.playing || flags.buffering || flags.seeking || !flags.ready || !drift_ms.is_finite() {
            self.mode = DriftModeKind::Normal;
            self.hard_out_since = None;
            return self.hold(base_rate);
        }
        if let Some(until) = self.cooldown_until {
            if now_local_ms < until {
                return self.hold(base_rate);
            }
            self.cooldown_until = None;
        }

        let abs = drift_ms.abs();

        // Hard resync eligibility: drift must stay large long enough.
        if abs >= self.cfg.hard_threshold_ms && flags.source_seekable {
            let since = *self.hard_out_since.get_or_insert(now_local_ms);
            if now_local_ms - since >= self.cfg.hard_sustain_ms {
                self.hard_out_since = None;
                self.mode = DriftModeKind::Normal;
                self.cooldown_until = Some(now_local_ms + self.cfg.resync_cooldown_ms);
                self.hard_resyncs += 1;
                self.active_correction = 0.0;
                let action = if (base_rate - self.last_emitted_rate).abs() > 1e-4 {
                    self.last_emitted_rate = base_rate;
                    DriftAction::SetRate(base_rate)
                } else {
                    DriftAction::None
                };
                let _ = action;
                return DriftOutput {
                    action: DriftAction::HardResync { target_position_ms },
                    rate: base_rate,
                    rate_correction: 0.0,
                    mode: DriftModeKind::Normal,
                };
            }
        } else {
            self.hard_out_since = None;
        }

        // Hysteresis for soft mode.
        match self.mode {
            DriftModeKind::Normal => {
                if abs > self.cfg.deadband_ms {
                    self.mode = DriftModeKind::Soft;
                }
            }
            DriftModeKind::Soft => {
                if abs < self.cfg.exit_deadband_ms {
                    self.mode = DriftModeKind::Normal;
                }
            }
        }

        let desired = if self.mode == DriftModeKind::Soft {
            let span = (self.cfg.soft_max_ms - self.cfg.exit_deadband_ms).max(1.0);
            let norm = ((abs - self.cfg.exit_deadband_ms) / span).clamp(0.0, 1.0);
            let shape = norm * norm * (3.0 - 2.0 * norm); // smoothstep: continuous at both ends
            -drift_ms.signum() * self.cfg.max_rate_correction * shape
        } else {
            0.0
        };
        self.active_correction = desired;
        let rate = (base_rate * (1.0 + desired)).clamp(0.25, 4.0);
        let action = if (rate - self.last_emitted_rate).abs() > 2e-4 {
            self.last_emitted_rate = rate;
            self.soft_adjustments += 1;
            DriftAction::SetRate(rate)
        } else {
            DriftAction::None
        };
        DriftOutput { action, rate, rate_correction: desired, mode: self.mode }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: f64 = 10_000.0;

    #[test]
    fn deadband_does_nothing() {
        let mut c = DriftController::new(DriftConfig::default());
        let out = c.update(T, 50.0, 1.0, &PlaybackFlags::playing_ready(true), 5_000.0);
        assert_eq!(out.action, DriftAction::None);
        assert_eq!(out.rate, 1.0);
        assert_eq!(out.mode, DriftModeKind::Normal);
    }

    #[test]
    fn soft_correction_slows_down_when_ahead_and_speeds_up_when_behind() {
        let mut c = DriftController::new(DriftConfig::default());
        let out = c.update(T, 300.0, 1.0, &PlaybackFlags::playing_ready(true), 5_000.0);
        assert!(matches!(out.action, DriftAction::SetRate(r) if r < 1.0));
        assert!(out.rate_correction < 0.0 && out.rate_correction >= -0.03);
        assert_eq!(out.mode, DriftModeKind::Soft);

        let mut c2 = DriftController::new(DriftConfig::default());
        let out2 = c2.update(T, -300.0, 1.0, &PlaybackFlags::playing_ready(true), 5_000.0);
        assert!(out2.rate > 1.0);
        assert!(out2.rate_correction > 0.0 && out2.rate_correction <= 0.03);
    }

    #[test]
    fn correction_never_exceeds_max_and_respects_base_rate() {
        let mut c = DriftController::new(DriftConfig::default());
        let out = c.update(T, 690.0, 1.5, &PlaybackFlags::playing_ready(true), 5_000.0);
        let corr = out.rate_correction;
        assert!(corr.abs() <= 0.03 + 1e-9);
        assert!((out.rate - 1.5 * (1.0 + corr)).abs() < 1e-9);
    }

    #[test]
    fn returns_to_base_rate_inside_exit_deadband() {
        let mut c = DriftController::new(DriftConfig::default());
        c.update(T, 400.0, 1.0, &PlaybackFlags::playing_ready(true), 5_000.0);
        // Drift reduced to 80ms: still in soft mode (hysteresis keeps it until < 60ms).
        let mid = c.update(T + 200.0, 80.0, 1.0, &PlaybackFlags::playing_ready(true), 5_000.0);
        assert_eq!(mid.mode, DriftModeKind::Soft);
        let out = c.update(T + 400.0, 40.0, 1.0, &PlaybackFlags::playing_ready(true), 5_000.0);
        assert_eq!(out.mode, DriftModeKind::Normal);
        assert_eq!(out.rate, 1.0);
        assert_eq!(out.rate_correction, 0.0);
        assert!(matches!(out.action, DriftAction::None | DriftAction::SetRate(_)));
    }

    #[test]
    fn hard_resync_requires_sustained_drift_hysteresis_and_cooldown() {
        let mut c = DriftController::new(DriftConfig::default());
        let flags = PlaybackFlags::playing_ready(true);
        // First observation above threshold: no seek yet.
        let a = c.update(T, 2_000.0, 1.0, &flags, 30_000.0);
        assert!(!matches!(a.action, DriftAction::HardResync { .. }));
        // A brief drop below threshold resets the timer.
        c.update(T + 300.0, 100.0, 1.0, &flags, 30_000.0);
        let b = c.update(T + 600.0, 2_000.0, 1.0, &flags, 30_000.0);
        assert!(!matches!(b.action, DriftAction::HardResync { .. }));
        // Sustained for >= 800ms → HardResync to the target position.
        let d = c.update(T + 1_500.0, 2_000.0, 1.0, &flags, 30_000.0);
        assert_eq!(d.action, DriftAction::HardResync { target_position_ms: 30_000.0 });
        assert_eq!(c.hard_resync_count(), 1);
        // During cooldown nothing happens.
        let e = c.update(T + 2_000.0, 2_000.0, 1.0, &flags, 30_000.0);
        assert_eq!(e.action, DriftAction::None);
        assert!(c.in_cooldown(T + 2_000.0));
        // After cooldown (4000ms) a new sustained drift can trigger again.
        let f = c.update(T + 5_600.0, 2_000.0, 1.0, &flags, 30_000.0);
        assert!(!matches!(f.action, DriftAction::HardResync { .. }));
        let g = c.update(T + 6_500.0, 2_000.0, 1.0, &flags, 30_000.0);
        assert!(matches!(g.action, DriftAction::HardResync { .. }));
        assert_eq!(c.hard_resync_count(), 2);
    }

    #[test]
    fn no_corrections_during_buffering_seeking_or_pause() {
        let mut c = DriftController::new(DriftConfig::default());
        let mut flags = PlaybackFlags::playing_ready(true);
        flags.buffering = true;
        let out = c.update(T, 3_000.0, 1.0, &flags, 30_000.0);
        assert_eq!(out.action, DriftAction::None);
        flags.buffering = false;
        flags.playing = false;
        assert_eq!(c.update(T + 100.0, 3_000.0, 1.0, &flags, 30_000.0).action, DriftAction::None);
        flags.playing = true;
        flags.seeking = true;
        assert_eq!(c.update(T + 200.0, 3_000.0, 1.0, &flags, 30_000.0).action, DriftAction::None);
    }

    #[test]
    fn non_seekable_source_never_hard_resyncs() {
        let mut c = DriftController::new(DriftConfig::default());
        let flags = PlaybackFlags::playing_ready(false);
        c.update(T, 5_000.0, 1.0, &flags, 30_000.0);
        let out = c.update(T + 2_000.0, 5_000.0, 1.0, &flags, 30_000.0);
        assert!(!matches!(out.action, DriftAction::HardResync { .. }));
    }
}
