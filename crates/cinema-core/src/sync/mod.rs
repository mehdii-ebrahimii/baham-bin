//! Synchronization engine modules: shared clock estimation, drift control, ready barrier,
//! scheduled command queue, the playback follower and timing helpers.

pub mod barrier;
pub mod clock_sync;
pub mod drift;
pub mod engine;
pub mod scheduler;

pub use barrier::{command_from_barrier, ReadyBarrier, ReadyReport, ReadyVerdict};
pub use clock_sync::{ClockSample, SampleVerdict, SharedClock, SharedClockConfig};
pub use drift::{DriftAction, DriftConfig, DriftController, DriftModeKind, DriftOutput, PlaybackFlags};
pub use engine::{FollowerOutput, LocalPlayback, PlaybackFollower, PlayerCommand, TargetSource};
pub use scheduler::{CommandScheduler, ScheduleOutcome};

/// Lead-time policy for scheduled network commands (spec §9.3 / §22).
#[derive(Clone, Debug)]
pub struct LeadConfig {
    /// Fixed safety margin for local decoding / IPC latency.
    pub base_margin_ms: f64,
    pub per_rtt: f64,
    pub per_jitter: f64,
    pub per_uncertainty: f64,
    pub step_ms: f64,
    pub min_ms: u32,
    pub max_ms: u32,
}

impl Default for LeadConfig {
    fn default() -> Self {
        Self { base_margin_ms: 250.0, per_rtt: 1.0, per_jitter: 3.0, per_uncertainty: 2.0, step_ms: 50.0, min_ms: 100, max_ms: 5_000 }
    }
}

/// How far in the future a scheduled command must be placed so every device receives and
/// executes it in time. Scales with RTT, jitter and clock uncertainty; rounded up to `step_ms`.
pub fn compute_lead_ms(rtt_ms: f64, jitter_ms: f64, uncertainty_ms: f64, cfg: &LeadConfig) -> u32 {
    let raw = cfg.base_margin_ms
        + cfg.per_rtt * rtt_ms.max(0.0)
        + cfg.per_jitter * jitter_ms.max(0.0)
        + cfg.per_uncertainty * uncertainty_ms.max(0.0);
    let step = cfg.step_ms.max(1.0);
    let rounded = (raw / step).ceil() * step;
    (rounded as u32).clamp(cfg.min_ms, cfg.max_ms)
}

/// Exponential backoff with full jitter for reconnects. `rng` must be in `[0, 1)`.
pub fn backoff_delay_ms(attempt: u32, base_ms: u64, cap_ms: u64, rng: f64) -> u64 {
    let exp = base_ms.saturating_mul(1u64 << attempt.min(20)).min(cap_ms);
    let r = rng.clamp(0.0, 0.999_999);
    (exp as f64 * r) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lead_scales_with_network_conditions() {
        let cfg = LeadConfig::default();
        // Perfect network: base margin rounded up to 50 → 250.
        assert_eq!(compute_lead_ms(0.0, 0.0, 0.0, &cfg), 250);
        assert_eq!(compute_lead_ms(0.0, 0.0, 3.0, &cfg), 300);
        // Typical LAN/Tailscale: rtt 40, jitter 5, uncertainty 22 → 250 + 40 + 15 + 44 = 349 → 350.
        assert_eq!(compute_lead_ms(40.0, 5.0, 22.0, &cfg), 350);
        // Bad network: rtt 400, jitter 80, uncertainty 260 → 250+400+240+520 = 1410 → 1450.
        assert_eq!(compute_lead_ms(400.0, 80.0, 260.0, &cfg), 1450);
        assert!(compute_lead_ms(100_000.0, 100_000.0, 100_000.0, &cfg) <= cfg.max_ms);
    }

    #[test]
    fn backoff_grows_exponentially_and_is_capped() {
        assert_eq!(backoff_delay_ms(0, 500, 15_000, 0.5), 250);
        assert_eq!(backoff_delay_ms(1, 500, 15_000, 0.5), 500);
        assert_eq!(backoff_delay_ms(3, 500, 15_000, 0.5), 2_000);
        assert_eq!(backoff_delay_ms(10, 500, 15_000, 0.5), 7_500);
        assert!(backoff_delay_ms(4, 500, 15_000, 0.999) <= 8_000);
    }
}
