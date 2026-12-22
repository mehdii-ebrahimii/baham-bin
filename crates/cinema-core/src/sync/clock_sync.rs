//! Shared Clock Synchronization (NTP-like four-timestamp estimator).
//!
//! For every probe the guest records `t0` (send, local monotonic ms) and `t3` (receive, local
//! monotonic ms). The host answers with `t1` (receive, host time) and `t2` (send, host time).
//! From these:
//!   RTT        = (t3 - t0) - (t2 - t1)
//!   offset     = ((t1 - t0) + (t2 - t3)) / 2       (host_time - local_time)
//!   host(t)    = t + offset
//!
//! Offsets come from the sample with the lowest RTT in a sliding window; high-RTT outliers are
//! filtered; once calibrated the offset moves gradually (bounded step per sample), with a hard
//! re-seed when the jump is large (network change, sleep/wake, reconnect).

use std::collections::VecDeque;

/// Minimum samples before the clock counts as calibrated.
pub const DEFAULT_INIT_SAMPLES: usize = 10;
pub const DEFAULT_MAX_SAMPLES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockSample {
    /// Local monotonic ms at send.
    pub t0: f64,
    /// Host time at receive.
    pub t1: f64,
    /// Host time at send.
    pub t2: f64,
    /// Local monotonic ms at receive.
    pub t3: f64,
}

impl ClockSample {
    pub fn rtt_ms(&self) -> f64 {
        ((self.t3 - self.t0) - (self.t2 - self.t1)).max(0.0)
    }

    /// host_time - local_time
    pub fn offset_ms(&self) -> f64 {
        ((self.t1 - self.t0) + (self.t2 - self.t3)) / 2.0
    }

    pub fn is_sane(&self) -> bool {
        let rtt = self.rtt_ms();
        self.t0.is_finite()
            && self.t1.is_finite()
            && self.t2.is_finite()
            && self.t3.is_finite()
            && self.t3 >= self.t0
            && self.t2 >= self.t1
            && rtt <= 10_000.0
            && self.offset_ms().abs() <= 4_102_444_800_000.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SampleVerdict {
    /// Accepted while still collecting initial samples.
    Calibrating { samples: usize, needed: usize },
    /// The initial calibration completed with this sample.
    Calibrated,
    /// Accepted and applied smoothly.
    Accepted,
    /// Accepted, but the offset jumped so much that it was re-seeded.
    Reseeded { delta_ms: f64 },
    /// Rejected as a high-latency outlier (not stored).
    Outlier(&'static str),
    /// Rejected as malformed.
    Rejected(&'static str),
}

#[derive(Clone, Debug)]
pub struct SharedClockConfig {
    pub init_samples: usize,
    pub max_samples: usize,
    /// RTT above `best_rtt * factor + slack` is treated as an outlier.
    pub outlier_rtt_factor: f64,
    pub outlier_rtt_slack_ms: f64,
    /// Maximum offset change applied per accepted sample while calibrated.
    pub max_step_per_sample_ms: f64,
    /// Offset differences beyond this re-seed immediately (discontinuity).
    pub reseed_threshold_ms: f64,
}

impl Default for SharedClockConfig {
    fn default() -> Self {
        Self {
            init_samples: DEFAULT_INIT_SAMPLES,
            max_samples: DEFAULT_MAX_SAMPLES,
            outlier_rtt_factor: 2.5,
            outlier_rtt_slack_ms: 5.0,
            max_step_per_sample_ms: 10.0,
            reseed_threshold_ms: 250.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SharedClock {
    cfg: SharedClockConfig,
    samples: VecDeque<ClockSample>,
    offset_ms: f64,
    min_rtt_ms: f64,
    last_rtt_ms: Option<f64>,
    jitter_ms: f64,
    dispersion_ms: f64,
    calibrated: bool,
    accepted_count: usize,
    reseed_count: u32,
}

impl SharedClock {
    pub fn new() -> Self {
        Self::with_config(SharedClockConfig::default())
    }

    pub fn with_config(cfg: SharedClockConfig) -> Self {
        Self {
            cfg,
            samples: VecDeque::new(),
            offset_ms: 0.0,
            min_rtt_ms: f64::INFINITY,
            last_rtt_ms: None,
            jitter_ms: 0.0,
            dispersion_ms: 0.0,
            calibrated: false,
            accepted_count: 0,
            reseed_count: 0,
        }
    }

    /// Forget every sample and offset (reconnect, network change, sleep/wake).
    pub fn reset(&mut self) {
        let cfg = self.cfg.clone();
        *self = Self::with_config(cfg);
    }

    pub fn is_calibrated(&self) -> bool {
        self.calibrated && self.offset_ms.is_finite()
    }

    pub fn offset_ms(&self) -> f64 {
        self.offset_ms
    }

    pub fn rtt_ms(&self) -> f64 {
        if self.min_rtt_ms.is_finite() {
            self.min_rtt_ms
        } else {
            0.0
        }
    }

    pub fn jitter_ms(&self) -> f64 {
        self.jitter_ms
    }

    /// Half the best round-trip time plus half the jitter plus offset dispersion.
    pub fn uncertainty_ms(&self) -> f64 {
        if self.samples.is_empty() {
            return 1_000.0;
        }
        (self.min_rtt_ms / 2.0 + self.jitter_ms / 2.0 + self.dispersion_ms).max(3.0)
    }

    pub fn samples(&self) -> usize {
        self.samples.len()
    }

    pub fn reseed_count(&self) -> u32 {
        self.reseed_count
    }

    /// Convert local monotonic ms to estimated host time.
    pub fn host_now(&self, local_mono_ms: f64) -> f64 {
        local_mono_ms + self.offset_ms
    }

    /// Convert a host-time instant to local monotonic ms.
    pub fn local_from_host(&self, host_ms: f64) -> f64 {
        host_ms - self.offset_ms
    }

    pub fn add_sample(&mut self, sample: ClockSample, _now_local_ms: f64) -> SampleVerdict {
        if !sample.is_sane() {
            return SampleVerdict::Rejected("insane_sample");
        }
        let rtt = sample.rtt_ms();
        // Outlier filter relative to the best RTT seen so far in the window.
        if let Some(best) = self.samples.iter().map(|s| s.rtt_ms()).fold(None, |acc: Option<f64>, r| Some(acc.map_or(r, |a| a.min(r)))) {
            if rtt > best * self.cfg.outlier_rtt_factor + self.cfg.outlier_rtt_slack_ms {
                return SampleVerdict::Outlier("rtt_outlier");
            }
        }

        // RFC 3550 style interarrival jitter on RTT samples.
        if let Some(prev) = self.last_rtt_ms {
            self.jitter_ms += ((rtt - prev).abs() - self.jitter_ms) / 16.0;
        }
        self.last_rtt_ms = Some(rtt);

        self.samples.push_back(sample);
        while self.samples.len() > self.cfg.max_samples {
            self.samples.pop_front();
        }

        // Reference sample = lowest RTT in the window.
        // Iterate from the newest sample backwards so ties in RTT pick the most recent one.
        let reference = *self
            .samples
            .iter()
            .rev()
            .min_by(|a, b| a.rtt_ms().partial_cmp(&b.rtt_ms()).unwrap_or(std::cmp::Ordering::Equal))
            .expect("window not empty");
        let min_rtt = reference.rtt_ms().min(self.min_rtt_ms);
        self.min_rtt_ms = min_rtt;

        // Dispersion of offsets among "good" samples (within 50% of the best RTT).
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for s in &self.samples {
            if s.rtt_ms() <= min_rtt * 1.5 + 2.0 {
                let o = s.offset_ms();
                lo = lo.min(o);
                hi = hi.max(o);
            }
        }
        self.dispersion_ms = if lo.is_finite() { ((hi - lo) / 2.0).max(0.0) } else { 0.0 };

        let target = reference.offset_ms();
        self.accepted_count += 1;

        if !self.calibrated {
            self.offset_ms = target;
            if self.accepted_count >= self.cfg.init_samples {
                self.calibrated = true;
                SampleVerdict::Calibrated
            } else {
                SampleVerdict::Calibrating { samples: self.accepted_count, needed: self.cfg.init_samples }
            }
        } else {
            let delta = target - self.offset_ms;
            if delta.abs() > self.cfg.reseed_threshold_ms {
                self.offset_ms = target;
                self.reseed_count += 1;
                SampleVerdict::Reseeded { delta_ms: delta }
            } else {
                self.offset_ms += delta.clamp(-self.cfg.max_step_per_sample_ms, self.cfg.max_step_per_sample_ms);
                SampleVerdict::Accepted
            }
        }
    }
}

impl Default for SharedClock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulate a probe with true offset `host_minus_local` and symmetric delay `one_way`.
    fn probe(t0_local: f64, host_minus_local: f64, one_way: f64, host_processing: f64) -> ClockSample {
        let t1 = t0_local + one_way + host_minus_local;
        let t2 = t1 + host_processing;
        let t3 = t2 - host_minus_local + one_way;
        ClockSample { t0: t0_local, t1, t2, t3 }
    }

    #[test]
    fn estimates_offset_and_rtt_under_symmetric_latency() {
        let mut sc = SharedClock::new();
        for i in 0..10 {
            let s = probe(1000.0 + i as f64 * 100.0, 5000.0, 20.0, 1.0);
            sc.add_sample(s, 0.0);
        }
        assert!(sc.is_calibrated());
        assert!((sc.offset_ms() - 5000.0).abs() < 1e-6);
        assert!((sc.rtt_ms() - 40.0).abs() < 1e-6);
        assert!((sc.host_now(2000.0) - 7000.0).abs() < 1e-6);
        assert!(sc.uncertainty_ms() >= 20.0);
    }

    #[test]
    fn asymmetric_jitter_outliers_are_filtered() {
        let mut sc = SharedClock::new();
        for i in 0..10 {
            sc.add_sample(probe(1000.0 + i as f64 * 100.0, 5000.0, 10.0, 1.0), 0.0);
        }
        let base_offset = sc.offset_ms();
        // One very delayed probe (RTT 400ms) with a wrong apparent offset must be rejected.
        let mut delayed = probe(9000.0, 5000.0, 10.0, 1.0);
        delayed.t3 += 380.0;
        let v = sc.add_sample(delayed, 0.0);
        assert!(matches!(v, SampleVerdict::Outlier(_)));
        assert_eq!(sc.offset_ms(), base_offset);
    }

    #[test]
    fn offset_changes_are_smoothed_while_calibrated() {
        let mut sc = SharedClock::new();
        for i in 0..10 {
            sc.add_sample(probe(1000.0 + i as f64 * 100.0, 5000.0, 10.0, 1.0), 0.0);
        }
        // Clock relationship shifts by 60ms (under reseed threshold).
        let v = sc.add_sample(probe(5000.0, 5060.0, 10.0, 1.0), 0.0);
        assert_eq!(v, SampleVerdict::Accepted);
        assert!((sc.offset_ms() - 5010.0).abs() < 1e-6, "step is capped at max_step_per_sample_ms");
        for i in 0..20 {
            sc.add_sample(probe(6000.0 + i as f64 * 100.0, 5060.0, 10.0, 1.0), 0.0);
        }
        assert!((sc.offset_ms() - 5060.0).abs() < 1e-6);
    }

    #[test]
    fn large_jump_triggers_reseed() {
        let mut sc = SharedClock::new();
        for i in 0..10 {
            sc.add_sample(probe(1000.0 + i as f64 * 100.0, 5000.0, 10.0, 1.0), 0.0);
        }
        let v = sc.add_sample(probe(5000.0, -3000.0, 10.0, 1.0), 0.0);
        assert!(matches!(v, SampleVerdict::Reseeded { .. }));
        assert!((sc.offset_ms() + 3000.0).abs() < 1e-6);
        assert_eq!(sc.reseed_count(), 1);
    }

    #[test]
    fn reset_forgets_calibration() {
        let mut sc = SharedClock::new();
        for i in 0..10 {
            sc.add_sample(probe(1000.0 + i as f64 * 100.0, 5000.0, 10.0, 1.0), 0.0);
        }
        assert!(sc.is_calibrated());
        sc.reset();
        assert!(!sc.is_calibrated());
        assert_eq!(sc.offset_ms(), 0.0);
    }

    #[test]
    fn insane_samples_are_rejected() {
        let mut sc = SharedClock::new();
        let bad = ClockSample { t0: 100.0, t1: 50.0, t2: 40.0, t3: 90.0 }; // t2 < t1
        assert!(matches!(sc.add_sample(bad, 0.0), SampleVerdict::Rejected(_)));
    }
}
