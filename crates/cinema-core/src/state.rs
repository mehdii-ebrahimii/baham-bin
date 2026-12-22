//! Authoritative playback state and predictive timeline model.
//!
//! A `PlaybackState` describes a piecewise-linear timeline with at most two segments:
//! - `previous`: the timeline that was valid *before* a scheduled transition;
//! - `current`: the timeline that becomes valid at `current.start_host_ms`.
//!
//! When `scheduled` is `Some`, `current.start_host_ms` lies in the future and both the
//! pre-command (`previous`) and post-command (`current`) timelines are known. Once the
//! execution time has passed, `position_at` naturally evaluates `current`.
//! All times in this module are *host time* (UTC milliseconds on the host's monotonic-safe
//! clock) unless explicitly stated otherwise.

use serde::{Deserialize, Serialize};

use crate::protocol::{ControlMode, BufferingPolicy};

pub const MIN_RATE: f64 = 0.25;
pub const MAX_RATE: f64 = 4.0;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackPhase {
    Idle,
    Preparing,
    Playing,
    Paused,
    Buffering,
    Ended,
}

/// A linear timeline segment: `position(t) = position + (t - start) * rate` while playing.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TimelineSegment {
    pub start_host_ms: f64,
    pub position_ms: f64,
    pub rate: f64,
    pub playing: bool,
}

impl TimelineSegment {
    pub fn new(start_host_ms: f64, position_ms: f64, rate: f64, playing: bool) -> Self {
        Self { start_host_ms, position_ms, rate: rate.clamp(MIN_RATE, MAX_RATE), playing }
    }

    pub fn position_at(&self, host_ms: f64) -> f64 {
        if self.playing {
            let elapsed = (host_ms - self.start_host_ms).max(0.0);
            self.position_ms + elapsed * self.rate
        } else {
            self.position_ms
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CommandAction {
    /// Start playing from a paused/ready state at `target_position_ms`.
    Play,
    /// Resume after buffering or an intermission.
    Resume,
    Pause,
    Seek,
    SetRate,
    /// Load (or switch) the session media; issued with PREPARE/snapshot, not scheduled.
    LoadMedia,
}

impl CommandAction {
    /// Whether the resulting timeline keeps running (playing) after execution.
    pub fn playing_after(&self, was_playing: bool) -> bool {
        match self {
            CommandAction::Play | CommandAction::Resume => true,
            CommandAction::Pause => false,
            CommandAction::Seek | CommandAction::SetRate => was_playing,
            CommandAction::LoadMedia => false,
        }
    }
}

/// A command that must execute at a shared host-time instant on every device.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledCommand {
    pub command_id: String,
    pub sequence: u64,
    pub session_epoch: u64,
    pub media_revision: u64,
    pub state_revision: u64,
    pub action: CommandAction,
    pub target_position_ms: f64,
    pub playback_rate: f64,
    /// Host-time (UTC ms) at which every device must execute the command.
    pub execute_at_host_ms: f64,
    /// Cinematic countdown duration shown before `execute_at` (0 = none).
    pub countdown_ms: u32,
    pub issued_by: Option<String>,
    pub issued_by_name: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    User,
    PartnerRequest,
    Buffering,
    BarrierFailed,
    Intermission,
    MediaLoading,
    SessionPaused,
    HostTransfer,
    SyncLost,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PauseInfo {
    pub reason: PauseReason,
    pub by_device_id: Option<String>,
    pub by_name: Option<String>,
}

impl PauseInfo {
    pub fn user(by_device_id: Option<String>, by_name: Option<String>) -> Self {
        Self { reason: PauseReason::User, by_device_id, by_name }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BufferingInfo {
    pub started_host_ms: f64,
    pub device_id: String,
    pub device_name: Option<String>,
    pub position_ms: f64,
    pub buffered_ms: Option<f64>,
    /// Devices the session is waiting for before resuming.
    pub waiting_for: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    pub session_id: String,
    pub epoch: u64,
    pub media_id: Option<String>,
    pub media_revision: u64,
    /// Incremented on every authoritative change (snapshot broadcast).
    pub state_revision: u64,
    /// Broadcast sequence number (incremented on every periodic snapshot too).
    pub sequence: u64,
    pub phase: PlaybackPhase,
    pub current: TimelineSegment,
    pub previous: Option<TimelineSegment>,
    /// Phase shown while a scheduled command is pending (before `execute_at`).
    pub interim_phase: Option<PlaybackPhase>,
    /// User-selected base playback rate (never includes drift correction).
    pub base_rate: f64,
    pub scheduled: Option<ScheduledCommand>,
    pub buffering: Option<BufferingInfo>,
    pub pause_reason: Option<PauseInfo>,
    pub duration_ms: Option<f64>,
    pub updated_by: Option<String>,
    pub control_mode: ControlMode,
    pub buffering_policy: BufferingPolicy,
}

impl PlaybackState {
    pub fn initial(session_id: impl Into<String>, epoch: u64, control_mode: ControlMode, buffering_policy: BufferingPolicy) -> Self {
        Self {
            session_id: session_id.into(),
            epoch,
            media_id: None,
            media_revision: 0,
            state_revision: 0,
            sequence: 0,
            phase: PlaybackPhase::Idle,
            current: TimelineSegment::new(0.0, 0.0, 1.0, false),
            previous: None,
            interim_phase: None,
            base_rate: 1.0,
            scheduled: None,
            buffering: None,
            pause_reason: None,
            duration_ms: None,
            updated_by: None,
            control_mode,
            buffering_policy,
        }
    }

    fn clamp_position(&self, pos: f64) -> f64 {
        match self.duration_ms {
            Some(d) if d.is_finite() && d > 0.0 => pos.clamp(0.0, d),
            _ => pos.max(0.0),
        }
    }

    /// Whether a scheduled transition is still pending at host time `t`.
    pub fn is_pending_at(&self, t: f64) -> bool {
        self.scheduled.is_some() && t < self.current.start_host_ms
    }

    /// Predicted playback position at host time `t`.
    pub fn position_at(&self, t: f64) -> f64 {
        let seg = if self.is_pending_at(t) {
            self.previous.unwrap_or_else(|| {
                // Fall back to the pre-command timeline (non-playing at the target position).
                TimelineSegment::new(self.current.start_host_ms, self.current.position_ms, self.current.rate, false)
            })
        } else {
            self.current
        };
        self.clamp_position(seg.position_at(t))
    }

    /// Base playback rate that is in effect at host time `t`.
    pub fn rate_at(&self, t: f64) -> f64 {
        if self.is_pending_at(t) {
            self.previous.map(|p| p.rate).unwrap_or(self.base_rate)
        } else {
            self.current.rate
        }
    }

    pub fn playing_at(&self, t: f64) -> bool {
        if self.is_pending_at(t) {
            self.previous.map(|p| p.playing).unwrap_or(false)
        } else {
            self.current.playing && t >= self.current.start_host_ms
        }
    }

    pub fn phase_at(&self, t: f64) -> PlaybackPhase {
        if self.is_pending_at(t) {
            return self.interim_phase.unwrap_or(PlaybackPhase::Paused);
        }
        match self.phase {
            PlaybackPhase::Idle | PlaybackPhase::Ended | PlaybackPhase::Preparing => self.phase,
            PlaybackPhase::Buffering => {
                if self.current.playing && t >= self.current.start_host_ms {
                    PlaybackPhase::Playing
                } else {
                    PlaybackPhase::Buffering
                }
            }
            PlaybackPhase::Playing => {
                if self.current.playing {
                    PlaybackPhase::Playing
                } else {
                    PlaybackPhase::Paused
                }
            }
            PlaybackPhase::Paused => PlaybackPhase::Paused,
        }
    }

    /// True when the whole timeline is in a steady state (no pending transition).
    pub fn is_settled_at(&self, t: f64) -> bool {
        !self.is_pending_at(t)
    }

    /// Commit an immediately-effective pause at `now`, freezing the timeline at the
    /// predicted position. Clears any pending command.
    pub fn freeze_paused(&mut self, now: f64, pause: Option<PauseInfo>, phase: PlaybackPhase) {
        let pos = self.position_at(now);
        let rate = self.base_rate;
        self.previous = None;
        self.scheduled = None;
        self.interim_phase = None;
        self.current = TimelineSegment::new(now, pos, rate, false);
        self.phase = phase;
        self.pause_reason = pause;
        self.buffering = None;
    }

    /// Commit a scheduled transition: `previous` keeps the old timeline, `current` starts at
    /// `cmd.execute_at_host_ms` with the provided resulting segment.
    pub fn commit_scheduled(&mut self, now: f64, cmd: ScheduledCommand, resulting: TimelineSegment, result_phase: PlaybackPhase) {
        // The previous timeline is whatever is in effect at `now` (including a previous pending
        // command, which we collapse into its predicted value).
        let prev_pos = self.position_at(now);
        let prev_rate = self.rate_at(now);
        let prev_playing = self.playing_at(now);
        self.previous = Some(TimelineSegment::new(now, prev_pos, prev_rate, prev_playing));
        self.interim_phase = Some(self.phase_at(now));
        self.current = resulting;
        self.base_rate = cmd.playback_rate.clamp(MIN_RATE, MAX_RATE);
        self.scheduled = Some(cmd);
        self.phase = result_phase;
        self.buffering = None;
        self.pause_reason = None;
        self.state_revision += 1;
        self.sequence += 1;
    }

    /// Cancel a pending scheduled transition and return to the pre-command timeline.
    /// If the command had not executed yet, the previous segment becomes current again
    /// (re-anchored at `now`); a Preparing/Barrier-frozen pause keeps its position.
    pub fn settle_to_pre_command(&mut self, now: f64) {
        let pending_in_future = self.scheduled.as_ref().map(|c| now < c.execute_at_host_ms).unwrap_or(false);
        if pending_in_future {
            if let Some(prev) = self.previous {
                let pos = self.clamp_position(prev.position_at(now));
                self.current = TimelineSegment::new(now, pos, prev.rate, prev.playing);
                self.phase = if prev.playing { PlaybackPhase::Playing } else { PlaybackPhase::Paused };
            }
        }
        self.previous = None;
        self.interim_phase = None;
        self.scheduled = None;
    }

    /// Fold a pending scheduled command into `current` once its execution time has passed.
    pub fn settle(&mut self, now: f64) {
        if let Some(cmd) = &self.scheduled {
            if now >= cmd.execute_at_host_ms {
                self.previous = None;
                self.interim_phase = None;
                self.scheduled = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> PlaybackState {
        let mut s = PlaybackState::initial("S", 1, ControlMode::Shared, BufferingPolicy::Strict);
        s.media_revision = 1;
        s.duration_ms = Some(600_000.0);
        s.phase = PlaybackPhase::Paused;
        s.current = TimelineSegment::new(1_000.0, 10_000.0, 1.0, false);
        s
    }

    fn cmd(action: CommandAction, target: f64, rate: f64, exec: f64) -> ScheduledCommand {
        ScheduledCommand {
            command_id: "c1".into(),
            sequence: 1,
            session_epoch: 1,
            media_revision: 1,
            state_revision: 1,
            action,
            target_position_ms: target,
            playback_rate: rate,
            execute_at_host_ms: exec,
            countdown_ms: 3000,
            issued_by: None,
            issued_by_name: None,
            reason: None,
        }
    }

    #[test]
    fn scheduled_play_holds_position_until_execute_then_advances() {
        let mut s = test_state();
        let c = cmd(CommandAction::Play, 10_000.0, 1.0, 5_000.0);
        s.commit_scheduled(2_000.0, c, TimelineSegment::new(5_000.0, 10_000.0, 1.0, true), PlaybackPhase::Playing);
        // before execute: paused at 10_000
        assert_eq!(s.phase_at(3_000.0), PlaybackPhase::Paused);
        assert!((s.position_at(3_000.0) - 10_000.0).abs() < 1e-9);
        assert!(!s.playing_at(4_999.0));
        // at execute: starts
        assert_eq!(s.phase_at(5_000.0), PlaybackPhase::Playing);
        assert!(s.playing_at(5_000.0));
        assert!((s.position_at(5_000.0) - 10_000.0).abs() < 1e-9);
        // 2.5s later at 1.0x
        assert!((s.position_at(7_500.0) - 12_500.0).abs() < 1e-6);
        s.settle(7_500.0);
        assert!(s.scheduled.is_none());
        assert!((s.position_at(7_500.0) - 12_500.0).abs() < 1e-6);
    }

    #[test]
    fn seek_while_playing_keeps_old_timeline_until_execute() {
        let mut s = test_state();
        s.phase = PlaybackPhase::Playing;
        s.current = TimelineSegment::new(1_000.0, 10_000.0, 2.0, true);
        let c = cmd(CommandAction::Seek, 100_000.0, 2.0, 4_000.0);
        s.commit_scheduled(2_000.0, c, TimelineSegment::new(4_000.0, 100_000.0, 2.0, true), PlaybackPhase::Playing);
        // at 3_000 old timeline: 10_000 + 2_000*2 = 14_000
        assert!((s.position_at(3_000.0) - 14_000.0).abs() < 1e-6);
        assert_eq!(s.phase_at(3_000.0), PlaybackPhase::Playing);
        // at 5_500 new timeline: 100_000 + 1_500*2 = 103_000
        assert!((s.position_at(5_500.0) - 103_000.0).abs() < 1e-6);
    }

    #[test]
    fn position_is_clamped_to_media_duration() {
        let mut s = test_state();
        s.duration_ms = Some(20_000.0);
        assert_eq!(s.position_at(0.0), 10_000.0);
        s.current = TimelineSegment::new(0.0, 19_000.0, 1.0, true);
        assert_eq!(s.position_at(50_000.0), 20_000.0);
    }

    #[test]
    fn pause_freezes_at_predicted_position() {
        let mut s = test_state();
        s.phase = PlaybackPhase::Playing;
        s.current = TimelineSegment::new(1_000.0, 10_000.0, 1.5, true);
        s.freeze_paused(3_000.0, Some(PauseInfo::user(Some("d1".into()), Some("Ali".into()))), PlaybackPhase::Paused);
        assert!((s.position_at(3_000.0) - 13_000.0).abs() < 1e-6);
        assert!((s.position_at(9_000.0) - 13_000.0).abs() < 1e-6);
        assert_eq!(s.phase_at(9_000.0), PlaybackPhase::Paused);
        assert_eq!(s.pause_reason.as_ref().unwrap().by_name.as_deref(), Some("Ali"));
    }
}
