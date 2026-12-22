//! Clock Manager: separates the *wall clock* (UTC, can jump) from the *monotonic clock*
//! (never jumps) and exposes an anchored wall clock that is immune to small adjustments
//! but re-anchors (and reports) when the system clock jumps significantly.
//!
//! Design notes:
//! - A "deadline" is always stored as an absolute UTC timestamp (ms since Unix epoch).
//! - Durations / countdowns are measured with the monotonic clock, never by counting ticks.
//! - `ClockManager::poll_wall()` compares the live system wall clock against the anchored
//!   estimate. A jump larger than `WALL_JUMP_THRESHOLD_MS` re-anchors the estimate and is
//!   returned so scheduling code can re-evaluate the deadline.

/// Jumps above this are treated as a system clock change rather than drift.
pub const WALL_JUMP_THRESHOLD_MS: f64 = 1_500.0;

/// Something that can read both clocks. Implementations exist for the real system and for
/// deterministic tests.
pub trait ClockSource: Send {
    /// UTC milliseconds since Unix epoch. May jump backwards or forwards.
    fn wall_ms(&self) -> f64;
    /// Monotonically increasing milliseconds. Origin is arbitrary, rate is 1.
    fn monotonic_ms(&self) -> f64;
}

/// Real system clocks.
pub struct SystemClock {
    origin: std::time::Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self { origin: std::time::Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ClockSource for SystemClock {
    fn wall_ms(&self) -> f64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs_f64() * 1000.0,
            Err(e) => -(e.duration().as_secs_f64() * 1000.0),
        }
    }

    fn monotonic_ms(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * 1000.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockReading {
    /// Anchored UTC milliseconds. Smooth; only follows the system clock at `poll_wall`.
    pub wall_ms: f64,
    pub mono_ms: f64,
    pub clock_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallJump {
    /// Signed jump in milliseconds (positive = system clock moved forward).
    pub delta_ms: f64,
    pub new_wall_ms: f64,
    pub clock_epoch: u64,
}

pub struct ClockManager {
    source: Box<dyn ClockSource>,
    /// Immutable anchors taken at creation. `stable_wall_ms()` is derived from these using the
    /// monotonic clock only, so it never jumps even if the system clock is changed.
    origin_wall_ms: f64,
    origin_mono_ms: f64,
    /// Re-anchorable anchors used by `now()` / `poll_wall()` for UTC-wall semantics.
    base_wall_ms: f64,
    base_mono_ms: f64,
    clock_epoch: u64,
    last_jump: Option<WallJump>,
}

impl ClockManager {
    pub fn new(source: Box<dyn ClockSource>) -> Self {
        let w = source.wall_ms();
        let m = source.monotonic_ms();
        Self { source, origin_wall_ms: w, origin_mono_ms: m, base_wall_ms: w, base_mono_ms: m, clock_epoch: 0, last_jump: None }
    }

    /// Monotonic-derived wall time that NEVER jumps. Used as "host time" for networked sessions
    /// (scheduled commands, clock sync) so a system clock change cannot break running sessions.
    pub fn stable_wall_ms(&self) -> f64 {
        self.origin_wall_ms + (self.source.monotonic_ms() - self.origin_mono_ms)
    }

    pub fn system() -> Self {
        Self::new(Box::new(SystemClock::new()))
    }

    /// Monotonic milliseconds since manager creation (safe for measuring intervals).
    pub fn mono_ms(&self) -> f64 {
        self.source.monotonic_ms()
    }

    /// Anchored wall clock reading. Never jumps; call `poll_wall` to observe system changes.
    pub fn now(&self) -> ClockReading {
        let mono_ms = self.source.monotonic_ms();
        ClockReading {
            wall_ms: self.base_wall_ms + (mono_ms - self.base_mono_ms),
            mono_ms,
            clock_epoch: self.clock_epoch,
        }
    }

    pub fn wall_ms(&self) -> f64 {
        self.now().wall_ms
    }

    pub fn clock_epoch(&self) -> u64 {
        self.clock_epoch
    }

    pub fn last_jump(&self) -> Option<WallJump> {
        self.last_jump
    }

    /// Compare the live system wall clock with the anchored estimate. If the difference is
    /// significant, re-anchor to the live clock and return the jump. Small differences are
    /// ignored (no re-anchor) so that the returned `wall_ms` stays smooth.
    pub fn poll_wall(&mut self) -> Option<WallJump> {
        let live = self.source.wall_ms();
        let mono = self.source.monotonic_ms();
        let anchored = self.base_wall_ms + (mono - self.base_mono_ms);
        let delta = live - anchored;
        if delta.abs() >= WALL_JUMP_THRESHOLD_MS {
            self.base_wall_ms = live;
            self.base_mono_ms = mono;
            self.clock_epoch += 1;
            let jump = WallJump { delta_ms: delta, new_wall_ms: live, clock_epoch: self.clock_epoch };
            self.last_jump = Some(jump);
            Some(jump)
        } else {
            None
        }
    }

    /// Remaining time until a UTC deadline using the monotonic-safe anchored clock.
    pub fn remaining_until(&self, deadline_utc_ms: f64) -> f64 {
        deadline_utc_ms - self.wall_ms()
    }

    /// Duration between two anchored readings, using the monotonic clock.
    pub fn elapsed_since(&self, earlier_mono_ms: f64) -> f64 {
        self.mono_ms() - earlier_mono_ms
    }
}

/// Evaluate a manual-sync contract against a wall-clock jump (pure helper, used by UI/tests).
/// Returns `None` when the contract is still valid, otherwise a human-oriented reason code.
pub fn contract_after_jump(deadline_utc_ms: f64, new_wall_ms: f64, grace_ms: f64) -> Option<&'static str> {
    if new_wall_ms > deadline_utc_ms + grace_ms {
        Some("deadline_passed_after_clock_jump")
    } else {
        None
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub struct ManualClock {
        pub state: Arc<Mutex<ManualClockState>>,
    }

    pub struct ManualClockState {
        pub wall_ms: f64,
        pub mono_ms: f64,
    }

    impl ManualClock {
        pub fn new(wall_ms: f64) -> Self {
            Self { state: Arc::new(Mutex::new(ManualClockState { wall_ms, mono_ms: 1_000.0 })) }
        }
        pub fn advance(&self, ms: f64) {
            let mut s = self.state.lock().unwrap();
            s.wall_ms += ms;
            s.mono_ms += ms;
        }
        pub fn jump_wall(&self, delta_ms: f64) {
            self.state.lock().unwrap().wall_ms += delta_ms;
        }
        pub fn set_wall(&self, wall_ms: f64) {
            self.state.lock().unwrap().wall_ms = wall_ms;
        }
        pub fn handle(&self) -> Box<dyn ClockSource> {
            Box::new(self.clone())
        }
    }

    impl ClockSource for ManualClock {
        fn wall_ms(&self) -> f64 {
            self.state.lock().unwrap().wall_ms
        }
        fn monotonic_ms(&self) -> f64 {
            self.state.lock().unwrap().mono_ms
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::ManualClock;
    use super::*;

    #[test]
    fn anchored_wall_is_smooth_and_detects_jumps() {
        let manual = ManualClock::new(1_700_000_000_000.0);
        let mut cm = ClockManager::new(manual.handle());
        manual.advance(1_000.0);
        assert_eq!(cm.poll_wall(), None);
        assert!((cm.wall_ms() - 1_700_000_001_000.0).abs() < 1e-6);
        // 5 seconds backwards jump
        manual.jump_wall(-5_000.0);
        let jump = cm.poll_wall().expect("jump detected");
        assert!((jump.delta_ms + 5_000.0).abs() < 1e-6);
        assert_eq!(cm.clock_epoch(), 1);
        assert!(cm.remaining_until(jump.new_wall_ms + 2_500.0) - 2_500.0 < 1e-6);
    }

    #[test]
    fn midnight_crossing_is_continuous() {
        // 23:59:50 UTC on 2026-12-20
        let start = 1_797_803_990_000.0;
        let manual = ManualClock::new(start);
        let mut cm = ClockManager::new(manual.handle());
        manual.advance(25_000.0);
        assert_eq!(cm.poll_wall(), None);
        assert!((cm.wall_ms() - (start + 25_000.0)).abs() < 1e-6);
        assert!((cm.remaining_until(start + 30_000.0) - 5_000.0).abs() < 1e-6);
    }

    #[test]
    fn stable_wall_never_jumps_even_when_system_clock_changes() {
        let manual = ManualClock::new(1_700_000_000_000.0);
        let mut cm = ClockManager::new(manual.handle());
        manual.advance(1_000.0);
        let before = cm.stable_wall_ms();
        manual.jump_wall(-60_000.0);
        // Polling detects the jump for UTC-wall consumers …
        assert!(cm.poll_wall().is_some());
        // … but the monotonic-derived host time is unaffected (only real elapsed time counts).
        manual.advance(500.0);
        assert!((cm.stable_wall_ms() - (before + 500.0)).abs() < 1e-6);
        // `now()` (re-anchored) follows the new UTC wall clock.
        assert!((cm.now().wall_ms - 1_700_000_001_500.0 + 60_000.0).abs() < 1e-6);
    }

    #[test]
    fn small_drift_is_ignored() {
        let manual = ManualClock::new(1_000_000.0);
        let mut cm = ClockManager::new(manual.handle());
        manual.jump_wall(200.0);
        assert_eq!(cm.poll_wall(), None);
        assert_eq!(cm.clock_epoch(), 0);
    }
}
