//! Adaptive buffer management: watches the demuxer cache level reported by the engine and
//! predicts imminent stalls so the runtime can downshift quality or grow the cache before
//! playback actually stops. Pure logic, fed by real engine samples.

#[derive(Clone, Debug)]
pub struct BufferConfig {
    /// Below this much forward buffer, a stall is considered possible.
    pub low_water_ms: f64,
    /// Critical level: stall is imminent.
    pub critical_water_ms: f64,
    /// Required buffer before resuming after a stall in Strict mode.
    pub resume_water_ms: f64,
    /// Cache duration bounds (mpv `cache-secs`).
    pub min_cache_secs: f64,
    pub max_cache_secs: f64,
    /// Memory ceiling for the demuxer cache on network sources.
    pub network_max_bytes: u64,
    pub local_max_bytes: u64,
}

impl Default for BufferConfig {
    fn default() -> Self {
        Self {
            low_water_ms: 6_000.0,
            critical_water_ms: 2_000.0,
            resume_water_ms: 2_500.0,
            min_cache_secs: 15.0,
            max_cache_secs: 90.0,
            network_max_bytes: 64 * 1024 * 1024,
            local_max_bytes: 128 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BufferHint {
    Healthy,
    Low,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufferSample {
    pub now_ms: f64,
    /// Forward buffer duration (ms) from the engine (`demuxer-cache-duration`).
    pub buffered_ms: Option<f64>,
    /// mpv `cache-buffering-state` (0..=100).
    pub buffering_percent: Option<f64>,
    pub network: bool,
    /// Player is playing (not paused).
    pub playing: bool,
    /// Player is already stalled waiting for cache.
    pub stalled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BufferDecision {
    pub hint: BufferHint,
    /// Buffer is decreasing towards the critical level.
    pub predicted_stall: bool,
    /// Suggested `cache-secs` value if it should change.
    pub recommended_cache_secs: Option<f64>,
    /// Suggest lowering stream quality (if the source exposes lower variants).
    pub suggest_quality_downshift: bool,
    /// Ready to leave a buffering wait.
    pub ready_to_resume: bool,
}

pub struct BufferManager {
    cfg: BufferConfig,
    ewma_level_ms: Option<f64>,
    ewma_slope_ms_per_s: f64,
    last: Option<BufferSample>,
    cache_secs: f64,
    upshift_streak: u32,
}

impl BufferManager {
    pub fn new(cfg: BufferConfig) -> Self {
        let cache_secs = cfg.min_cache_secs;
        Self { cfg, ewma_level_ms: None, ewma_slope_ms_per_s: 0.0, last: None, cache_secs, upshift_streak: 0 }
    }

    pub fn config(&self) -> &BufferConfig {
        &self.cfg
    }

    pub fn cache_secs(&self) -> f64 {
        self.cache_secs
    }

    pub fn reset(&mut self) {
        self.ewma_level_ms = None;
        self.ewma_slope_ms_per_s = 0.0;
        self.last = None;
        self.upshift_streak = 0;
    }

    pub fn update(&mut self, s: BufferSample) -> BufferDecision {
        let level = match s.buffered_ms {
            Some(v) if v.is_finite() => v.max(0.0),
            _ => {
                // No cache info (e.g. local file without demuxer cache): everything is healthy.
                self.last = Some(s);
                return BufferDecision {
                    hint: BufferHint::Healthy,
                    predicted_stall: false,
                    recommended_cache_secs: None,
                    suggest_quality_downshift: false,
                    ready_to_resume: true,
                };
            }
        };
        // Smooth level and its slope.
        self.ewma_level_ms = Some(match self.ewma_level_ms {
            Some(prev) => prev + (level - prev) * 0.3,
            None => level,
        });
        if let Some(prev) = self.last {
            let dt = (s.now_ms - prev.now_ms) / 1000.0;
            if dt >= 0.2 {
                if let Some(prev_level) = prev.buffered_ms {
                    let inst_slope = (level - prev_level) / dt;
                    self.ewma_slope_ms_per_s += (inst_slope - self.ewma_slope_ms_per_s) * 0.25;
                }
            }
        }
        self.last = Some(s);

        let percent = s.buffering_percent.unwrap_or(100.0);
        let draining = s.playing && self.ewma_slope_ms_per_s < -50.0;

        let hint = if s.stalled || percent < 99.0 || level <= self.cfg.critical_water_ms {
            BufferHint::Critical
        } else if level < self.cfg.low_water_ms && draining {
            BufferHint::Low
        } else {
            BufferHint::Healthy
        };

        // Predict a stall: level is close to the critical watermark and still falling.
        let time_to_critical_s = if self.ewma_slope_ms_per_s < -1.0 {
            ((level - self.cfg.critical_water_ms) / -self.ewma_slope_ms_per_s).max(0.0)
        } else {
            f64::INFINITY
        };
        let predicted_stall = s.network && s.playing && !s.stalled && (hint == BufferHint::Critical || time_to_critical_s < 3.0);

        // Grow the cache when the network is struggling, shrink it slowly when healthy.
        let mut recommended = None;
        if s.network {
            if hint != BufferHint::Healthy || predicted_stall {
                let target = (self.cache_secs * 1.5).min(self.cfg.max_cache_secs);
                if target > self.cache_secs + 0.5 {
                    self.cache_secs = target;
                    recommended = Some(self.cache_secs);
                }
                self.upshift_streak = 0;
            } else if level > self.cfg.low_water_ms * 2.0 {
                self.upshift_streak += 1;
                if self.upshift_streak >= 10 && self.cache_secs > self.cfg.min_cache_secs + 0.5 {
                    self.cache_secs = (self.cache_secs * 0.85).max(self.cfg.min_cache_secs);
                    recommended = Some(self.cache_secs);
                    self.upshift_streak = 0;
                }
            }
        }

        BufferDecision {
            hint,
            predicted_stall,
            recommended_cache_secs: recommended,
            suggest_quality_downshift: predicted_stall && hint == BufferHint::Critical,
            ready_to_resume: !s.stalled && percent >= 99.0 && level >= self.cfg.resume_water_ms.min(self.cfg.low_water_ms),
        }
    }

    /// Cache byte limits for a source kind.
    pub fn max_bytes_for(&self, network: bool) -> u64 {
        if network {
            self.cfg.network_max_bytes
        } else {
            self.cfg.local_max_bytes
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(now: f64, level: Option<f64>, playing: bool) -> BufferSample {
        BufferSample { now_ms: now, buffered_ms: level, buffering_percent: Some(100.0), network: true, playing, stalled: false }
    }

    #[test]
    fn healthy_stream_does_not_react() {
        let mut bm = BufferManager::new(BufferConfig::default());
        let d = bm.update(sample(0.0, Some(12_000.0), true));
        assert_eq!(d.hint, BufferHint::Healthy);
        assert!(!d.predicted_stall);
        assert!(d.recommended_cache_secs.is_none());
        assert!(d.ready_to_resume);
    }

    #[test]
    fn draining_buffer_predicts_stall_and_grows_cache() {
        let mut bm = BufferManager::new(BufferConfig::default());
        bm.update(sample(0.0, Some(9_000.0), true));
        let mut t = 0.0;
        let mut level: f64 = 9_000.0;
        let mut last_decision = None;
        for _ in 0..20 {
            t += 500.0;
            level -= 1_000.0; // buffer drains 2x faster than realtime
            last_decision = Some(bm.update(sample(t, Some(level.max(0.0)), true)));
        }
        let d = last_decision.unwrap();
        assert_ne!(d.hint, BufferHint::Healthy);
        assert!(d.predicted_stall);
        assert!(bm.cache_secs() > 15.0, "cache should grow: {}", bm.cache_secs());
        assert!(d.suggest_quality_downshift);
    }

    #[test]
    fn stalled_device_waits_for_resume_watermark() {
        let mut bm = BufferManager::new(BufferConfig::default());
        let mut s = sample(0.0, Some(500.0), false);
        s.stalled = true;
        s.buffering_percent = Some(20.0);
        let d = bm.update(s);
        assert_eq!(d.hint, BufferHint::Critical);
        assert!(!d.ready_to_resume);
        // Cache refills: 1s is not enough, 4s is.
        let mut s1 = sample(1000.0, Some(1_200.0), false);
        s1.stalled = true;
        assert!(!bm.update(s1).ready_to_resume);
        let s2 = sample(2500.0, Some(4_000.0), false);
        assert!(bm.update(s2).ready_to_resume);
    }

    #[test]
    fn missing_cache_info_is_healthy() {
        let mut bm = BufferManager::new(BufferConfig::default());
        let d = bm.update(BufferSample { now_ms: 0.0, buffered_ms: None, buffering_percent: None, network: false, playing: true, stalled: false });
        assert_eq!(d.hint, BufferHint::Healthy);
        assert!(d.ready_to_resume);
    }
}
