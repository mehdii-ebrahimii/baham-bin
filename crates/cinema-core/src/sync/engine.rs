//! PlaybackFollower: device-side (and host-local) engine that follows an authoritative
//! `PlaybackState` (or an offline manual timeline) and converts it into concrete player
//! commands: scheduled executions, pause/seek reconciliation and drift correction.
//!
//! It is completely independent from UI, media backend and network transport. The runtime
//! calls `poll()` frequently (and precisely at `next_deadline_host_ms`) and executes the
//! returned `PlayerCommand`s.

use crate::protocol::PrepareAction;
use crate::state::{CommandAction, PlaybackPhase, PlaybackState, ScheduledCommand};
use crate::statemachine::PlayerPhase;

use super::drift::{DriftAction, DriftConfig, DriftController, PlaybackFlags};
use super::scheduler::{CommandScheduler, ScheduleOutcome};

/// Tolerance when reconciling a paused player with the authoritative position.
pub const PAUSE_ALIGN_THRESHOLD_MS: f64 = 120.0;
/// Tolerance when a play command checks whether the player is already at the target.
pub const PLAY_ALIGN_THRESHOLD_MS: f64 = 150.0;
/// Minimum difference before issuing a seek command.
pub const SEEK_EPSILON_MS: f64 = 15.0;

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerCommand {
    /// Start/resume playback now; optionally seek to `seek_to` first (local coordinates).
    Play { seek_to: Option<f64> },
    Pause,
    /// Absolute exact seek in local media coordinates.
    Seek { position_ms: f64 },
    /// Set the effective playback rate (base rate × drift correction).
    SetRate { rate: f64 },
}

/// Snapshot of the local player, supplied by the runtime every time it polls.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalPlayback {
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
    pub phase: PlayerPhase,
    pub rate: f64,
    pub seekable: bool,
    pub buffered_ms: Option<f64>,
    /// Media revision currently loaded locally (if the runtime tracks it).
    pub media_revision: Option<u64>,
}

impl Default for LocalPlayback {
    fn default() -> Self {
        Self {
            position_ms: 0.0,
            duration_ms: None,
            phase: PlayerPhase::Empty,
            rate: 1.0,
            seekable: false,
            buffered_ms: None,
            media_revision: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum TargetSource<'a> {
    /// Networked session: follow the authoritative state.
    Authority(&'a PlaybackState),
    /// Manual (offline) sync: follow the contractual timeline.
    Offline { target_ms: f64, playing: bool, base_rate: f64 },
}

#[derive(Clone, Debug, Default)]
pub struct FollowerOutput {
    pub commands: Vec<PlayerCommand>,
    /// Measured drift (`local - target`) when drift monitoring was active.
    pub drift_ms: Option<f64>,
    /// Local target position the device was compared against.
    pub target_position_ms: Option<f64>,
    /// Whether the target position or play state was known this poll.
    pub has_target: bool,
    pub rate_correction: f64,
    pub next_deadline_host_ms: Option<f64>,
    /// Effective playback rate expected by the follower (base × correction).
    pub expected_rate: Option<f64>,
}

pub struct PlaybackFollower {
    scheduler: CommandScheduler,
    drift: DriftController,
    epoch: Option<u64>,
    last_state_revision: u64,
    media_revision: Option<u64>,
    offset_ms: f64,
    last_command_id: Option<String>,
    last_command_action: Option<CommandAction>,
    hard_resyncs: u32,
}

impl PlaybackFollower {
    pub fn new(drift_cfg: DriftConfig) -> Self {
        Self {
            scheduler: CommandScheduler::new(),
            drift: DriftController::new(drift_cfg),
            epoch: None,
            last_state_revision: 0,
            media_revision: None,
            offset_ms: 0.0,
            last_command_id: None,
            last_command_action: None,
            hard_resyncs: 0,
        }
    }

    pub fn drift_controller(&self) -> &DriftController {
        &self.drift
    }

    pub fn drift_controller_mut(&mut self) -> &mut DriftController {
        &mut self.drift
    }

    /// Manual timeline offset in milliseconds: `local_position = session_position + offset`.
    pub fn set_offset_ms(&mut self, offset_ms: f64) {
        if (self.offset_ms - offset_ms).abs() > 1e-6 {
            self.offset_ms = offset_ms;
            self.drift.reset();
        }
    }

    pub fn offset_ms(&self) -> f64 {
        self.offset_ms
    }

    pub fn last_command_id(&self) -> Option<&str> {
        self.last_command_id.as_deref()
    }

    pub fn last_command_action(&self) -> Option<CommandAction> {
        self.last_command_action
    }

    pub fn hard_resync_count(&self) -> u32 {
        self.hard_resyncs
    }

    pub fn pending_commands(&self) -> usize {
        self.scheduler.pending_len()
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.scheduler.next_deadline()
    }

    pub fn is_pending(&self, command_id: &str) -> bool {
        self.scheduler.is_pending(command_id)
    }

    /// Full reset: new epoch / new session / leave.
    pub fn reset(&mut self) {
        self.scheduler.clear();
        self.drift.hard_reset();
        self.epoch = None;
        self.last_state_revision = 0;
        self.media_revision = None;
        self.offset_ms = 0.0;
        self.last_command_id = None;
        self.last_command_action = None;
    }

    /// Adopt a new authoritative state. Returns true if it was newer and adopted.
    ///
    /// - Older revisions and other epochs are ignored (epoch change resets the follower).
    /// - The state's pending scheduled command is queued; commands that are no longer the
    ///   authoritative pending one are cancelled.
    pub fn on_state(&mut self, state: &PlaybackState, now_host_ms: f64) -> bool {
        if let Some(epoch) = self.epoch {
            if state.epoch < epoch {
                return false;
            }
            if state.epoch > epoch {
                self.scheduler.clear();
                self.drift.hard_reset();
                self.last_state_revision = 0;
                self.epoch = Some(state.epoch);
            }
        } else {
            self.epoch = Some(state.epoch);
        }
        if state.state_revision < self.last_state_revision {
            return false;
        }
        if state.state_revision == self.last_state_revision && self.media_revision == Some(state.media_revision) {
            return false;
        }
        let media_changed = self.media_revision != Some(state.media_revision);
        self.last_state_revision = state.state_revision;
        self.media_revision = Some(state.media_revision);
        if media_changed {
            self.scheduler.cancel_all();
            self.drift.reset();
        }

        // Keep only the authoritative pending command.
        let keep = state.scheduled.as_ref().map(|c| c.command_id.clone());
        let removed = self.scheduler.retain_only(keep.as_deref());
        let _ = removed;
        if let Some(cmd) = &state.scheduled {
            // If execution time already passed, it is applied as due immediately on next poll.
            let _ = self.scheduler.schedule(cmd.clone(), now_host_ms);
        }
        true
    }

    /// Queue a scheduled command received directly (SCHEDULE_PLAY / SCHEDULE_PAUSE / ...).
    pub fn on_command(&mut self, cmd: ScheduledCommand, now_host_ms: f64) -> ScheduleOutcome {
        if let Some(epoch) = self.epoch {
            if cmd.session_epoch != epoch {
                return ScheduleOutcome::StaleSequence;
            }
        }
        self.scheduler.schedule(cmd, now_host_ms)
    }

    pub fn on_prepare(&mut self, action: PrepareAction, target_position_ms: f64, base_rate: f64, _prep_id: &str) {
        // Preparing means we are about to receive a new command: anything previously scheduled
        // is superseded. The drift controller restarts from a clean state.
        self.scheduler.cancel_all();
        self.drift.reset();
        let _ = (action, target_position_ms, base_rate);
    }

    pub fn cancel_command(&mut self, command_id: &str) -> bool {
        self.scheduler.cancel(command_id)
    }

    pub fn cancel_all(&mut self) -> Vec<String> {
        let ids = self.scheduler.cancel_all();
        self.drift.reset();
        ids
    }

    fn local_target(&self, session_target_ms: f64, duration_ms: Option<f64>) -> f64 {
        let shifted = (session_target_ms + self.offset_ms).max(0.0);
        match duration_ms {
            Some(d) if d.is_finite() && d > 0.0 => shifted.min(d),
            _ => shifted,
        }
    }

    fn apply_command(&mut self, cmd: &ScheduledCommand, local: &LocalPlayback) -> Vec<PlayerCommand> {
        let target = self.local_target(cmd.target_position_ms, local.duration_ms);
        self.last_command_id = Some(cmd.command_id.clone());
        self.last_command_action = Some(cmd.action);
        let delta = (local.position_ms - target).abs();
        match cmd.action {
            CommandAction::Play | CommandAction::Resume => {
                if matches!(local.phase, PlayerPhase::Paused | PlayerPhase::Playing) && delta <= PLAY_ALIGN_THRESHOLD_MS {
                    vec![PlayerCommand::Play { seek_to: None }]
                } else {
                    vec![PlayerCommand::Play { seek_to: Some(target) }]
                }
            }
            CommandAction::Pause => {
                let mut v = vec![PlayerCommand::Pause];
                if local.seekable && delta > 250.0 {
                    v.push(PlayerCommand::Seek { position_ms: target });
                }
                v
            }
            CommandAction::Seek => {
                if delta > SEEK_EPSILON_MS {
                    vec![PlayerCommand::Seek { position_ms: target }]
                } else {
                    vec![]
                }
            }
            CommandAction::SetRate => vec![PlayerCommand::SetRate { rate: cmd.playback_rate }],
            CommandAction::LoadMedia => vec![],
        }
    }

    /// Main periodic evaluation.
    pub fn poll(&mut self, now_host_ms: f64, source: TargetSource<'_>, local: &LocalPlayback) -> FollowerOutput {
        let mut out = FollowerOutput::default();

        // 1. Execute everything that is due right now (ascending execute time / sequence).
        let due = self.scheduler.due(now_host_ms);
        for cmd in due {
            let cmds = self.apply_command(&cmd, local);
            out.commands.extend(cmds);
            self.drift.reset();
        }
        if !out.commands.is_empty() {
            // A due command was emitted in this poll. Reconciliation / drift correction starts
            // from the next poll, once the runtime reports the player's updated state.
            out.next_deadline_host_ms = self.scheduler.next_deadline();
            return out;
        }

        // 2. Determine the desired timeline.
        let (target_session, want_playing, base_rate, pending) = match &source {
            TargetSource::Authority(state) => {
                if state.media_revision != self.media_revision.unwrap_or(state.media_revision) {
                    out.next_deadline_host_ms = self.scheduler.next_deadline();
                    return out;
                }
                let pending = state.is_pending_at(now_host_ms);
                let phase = state.phase_at(now_host_ms);
                let want_playing = !pending && phase == PlaybackPhase::Playing;
                (state.position_at(now_host_ms), want_playing, state.rate_at(now_host_ms), pending)
            }
            TargetSource::Offline { target_ms, playing, base_rate } => (*target_ms, *playing, *base_rate, false),
        };
        let target_local = self.local_target(target_session, local.duration_ms);
        out.target_position_ms = Some(target_local);
        out.has_target = true;
        out.next_deadline_host_ms = self.scheduler.next_deadline();

        // While a scheduled transition is pending (countdown), do not reconcile or correct:
        // the barrier already prepared the player and the command executes at its deadline.
        if pending || self.scheduler.pending_len() > 0 {
            out.expected_rate = Some(base_rate);
            return out;
        }

        let steady_phase = matches!(local.phase, PlayerPhase::Playing | PlayerPhase::Paused | PlayerPhase::Ready);
        let flags = PlaybackFlags {
            playing: want_playing && local.phase == PlayerPhase::Playing && steady_phase,
            buffering: local.phase == PlayerPhase::Buffering,
            seeking: matches!(local.phase, PlayerPhase::Seeking | PlayerPhase::Loading),
            ready: steady_phase && local.media_revision.map(|r| r == self.media_revision.unwrap_or(r)).unwrap_or(true),
            source_seekable: local.seekable,
        };

        if want_playing {
            match local.phase {
                PlayerPhase::Playing => {
                    let drift = local.position_ms - target_local;
                    out.drift_ms = Some(drift);
                    let d = self.drift.update(now_host_ms, drift, base_rate, &flags, target_local);
                    out.rate_correction = d.rate_correction;
                    out.expected_rate = Some(d.rate);
                    match d.action {
                        DriftAction::None => {}
                        DriftAction::SetRate(r) => out.commands.push(PlayerCommand::SetRate { rate: r }),
                        DriftAction::HardResync { target_position_ms } => {
                            self.hard_resyncs += 1;
                            out.commands.push(PlayerCommand::Seek { position_ms: target_position_ms });
                        }
                    }
                }
                PlayerPhase::Paused | PlayerPhase::Ready => {
                    // Not playing when it should be: resume (seek first if far away).
                    let seek_to = if local.seekable && (local.position_ms - target_local).abs() > PLAY_ALIGN_THRESHOLD_MS {
                        Some(target_local)
                    } else {
                        None
                    };
                    out.commands.push(PlayerCommand::Play { seek_to });
                    self.drift.reset();
                    out.rate_correction = 0.0;
                    out.expected_rate = Some(base_rate);
                }
                PlayerPhase::Ended | PlayerPhase::Empty | PlayerPhase::Error => {
                    // Cannot resume without (re)loading; the runtime surfaces this.
                    let d = self.drift.update(now_host_ms, 0.0, base_rate, &PlaybackFlags { playing: false, ..flags }, target_local);
                    out.expected_rate = Some(d.rate);
                }
                PlayerPhase::Buffering | PlayerPhase::Seeking | PlayerPhase::Loading => {
                    let d = self.drift.update(now_host_ms, 0.0, base_rate, &flags, target_local);
                    out.expected_rate = Some(d.rate);
                }
            }
        } else {
            // Authoritative timeline is paused / buffering / idle / preparing.
            match local.phase {
                PlayerPhase::Playing => {
                    out.commands.push(PlayerCommand::Pause);
                    if local.seekable && (local.position_ms - target_local).abs() > 250.0 {
                        out.commands.push(PlayerCommand::Seek { position_ms: target_local });
                    }
                }
                PlayerPhase::Paused | PlayerPhase::Ready => {
                    if local.seekable && (local.position_ms - target_local).abs() > PAUSE_ALIGN_THRESHOLD_MS {
                        out.commands.push(PlayerCommand::Seek { position_ms: target_local });
                    }
                }
                _ => {}
            }
            let d = self.drift.update(now_host_ms, 0.0, base_rate, &PlaybackFlags { playing: false, ..flags }, target_local);
            out.rate_correction = 0.0;
            out.expected_rate = Some(d.rate);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{BufferingPolicy, ControlMode};
    use crate::state::TimelineSegment;

    fn paused_state(rev: u64) -> PlaybackState {
        let mut s = PlaybackState::initial("S1", 1, ControlMode::Shared, BufferingPolicy::Strict);
        s.media_revision = 1;
        s.duration_ms = Some(600_000.0);
        s.state_revision = rev;
        s.phase = PlaybackPhase::Paused;
        s.current = TimelineSegment::new(0.0, 10_000.0, 1.0, false);
        s
    }

    fn playing_local(pos: f64) -> LocalPlayback {
        LocalPlayback {
            position_ms: pos,
            duration_ms: Some(600_000.0),
            phase: PlayerPhase::Playing,
            rate: 1.0,
            seekable: true,
            buffered_ms: Some(5_000.0),
            media_revision: Some(1),
        }
    }

    fn paused_local(pos: f64) -> LocalPlayback {
        LocalPlayback { phase: PlayerPhase::Paused, ..playing_local(pos) }
    }

    #[test]
    fn adopts_increasing_revisions_only() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let s2 = paused_state(2);
        let s1 = paused_state(1);
        assert!(f.on_state(&s2, 1_000.0));
        assert!(!f.on_state(&s1, 1_000.0));
        assert!(!f.on_state(&s2, 1_000.0));
        let s3 = paused_state(3);
        assert!(f.on_state(&s3, 1_000.0));
    }

    #[test]
    fn play_command_starts_at_execute_time_not_before() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let mut s = paused_state(1);
        let cmd = ScheduledCommand {
            command_id: "c1".into(),
            sequence: 1,
            session_epoch: 1,
            media_revision: 1,
            state_revision: 2,
            action: CommandAction::Play,
            target_position_ms: 10_000.0,
            playback_rate: 1.0,
            execute_at_host_ms: 5_000.0,
            countdown_ms: 3000,
            issued_by: None,
            issued_by_name: None,
            reason: None,
        };
        s.commit_scheduled(2_000.0, cmd, TimelineSegment::new(5_000.0, 10_000.0, 1.0, true), PlaybackPhase::Playing);
        f.on_state(&s, 2_000.0);
        let local = paused_local(10_000.0);
        // Before execute time: nothing to do except waiting for the deadline.
        let out = f.poll(4_000.0, TargetSource::Authority(&s), &local);
        assert!(out.commands.is_empty(), "{:?}", out.commands);
        assert_eq!(out.next_deadline_host_ms, Some(5_000.0));
        // At execute time: Play.
        let out = f.poll(5_000.0, TargetSource::Authority(&s), &local);
        assert_eq!(out.commands, vec![PlayerCommand::Play { seek_to: None }]);
        // Afterwards (player reports Playing at the expected position): nothing more.
        let playing = playing_local(10_000.0);
        let out = f.poll(5_100.0, TargetSource::Authority(&s), &playing);
        assert!(out.commands.is_empty(), "{:?}", out.commands);
        // If the player silently stayed paused, the follower resumes it (with a seek when the
        // target has moved further than the play-align threshold).
        let out = f.poll(5_200.0, TargetSource::Authority(&s), &local);
        assert_eq!(out.commands, vec![PlayerCommand::Play { seek_to: Some(10_200.0) }]);
    }

    #[test]
    fn paused_device_pauses_and_aligns() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let s = paused_state(1);
        f.on_state(&s, 1_000.0);
        let out = f.poll(1_000.0, TargetSource::Authority(&s), &playing_local(12_000.0));
        assert_eq!(out.commands[0], PlayerCommand::Pause);
        assert!(out.commands.contains(&PlayerCommand::Seek { position_ms: 10_000.0 }));

        // Already paused but 500ms off → seek to align.
        let out = f.poll(1_100.0, TargetSource::Authority(&s), &paused_local(10_500.0));
        assert_eq!(out.commands, vec![PlayerCommand::Seek { position_ms: 10_000.0 }]);
        // Aligned -> nothing.
        let out = f.poll(1_200.0, TargetSource::Authority(&s), &paused_local(10_050.0));
        assert!(out.commands.is_empty());
    }

    #[test]
    fn playing_state_resumes_when_local_paused() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let mut s = paused_state(1);
        s.phase = PlaybackPhase::Playing;
        s.current = TimelineSegment::new(0.0, 10_000.0, 1.0, true);
        f.on_state(&s, 1_000.0);
        // Target at host time 1_000 is 11_000; the paused local player sits at 10_000 (1s off),
        // so the play is combined with a seek.
        let out = f.poll(1_000.0, TargetSource::Authority(&s), &paused_local(10_000.0));
        assert_eq!(out.commands, vec![PlayerCommand::Play { seek_to: Some(11_000.0) }]);
        // Close to target (within the align threshold): plain Play.
        let out = f.poll(1_000.0, TargetSource::Authority(&s), &paused_local(10_950.0));
        assert_eq!(out.commands, vec![PlayerCommand::Play { seek_to: None }]);
        // Far away paused local: seek+play.
        let out = f.poll(1_000.0, TargetSource::Authority(&s), &paused_local(20_000.0));
        assert_eq!(out.commands, vec![PlayerCommand::Play { seek_to: Some(11_000.0) }]);
    }

    #[test]
    fn drift_correction_changes_rate_not_base_rate() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let mut s = paused_state(1);
        s.phase = PlaybackPhase::Playing;
        s.base_rate = 1.25;
        s.current = TimelineSegment::new(0.0, 10_000.0, 1.25, true);
        f.on_state(&s, 1_000.0);
        // At host time 9_000 the timeline is at 10_000 + 9_000*1.25 = 21_250.
        let local = LocalPlayback { rate: 1.25, ..playing_local(21_650.0) };
        let out = f.poll(9_000.0, TargetSource::Authority(&s), &local);
        assert_eq!(out.target_position_ms, Some(21_250.0));
        assert!((out.drift_ms.unwrap() - 400.0).abs() < 1e-6);
        let set_rate = out.commands.iter().find_map(|c| match c {
            PlayerCommand::SetRate { rate } => Some(*rate),
            _ => None,
        });
        let r = set_rate.expect("soft correction should emit SetRate");
        assert!(r < 1.25 && r >= 1.25 * 0.97, "rate {r}");
        assert!(out.rate_correction < 0.0);
    }

    #[test]
    fn manual_offset_shifts_local_target() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        f.set_offset_ms(1_200.0);
        let s = paused_state(1); // session paused at 10_000
        f.on_state(&s, 1_000.0);
        // Local copy with 1.2s longer intro must sit at 11_200.
        let out = f.poll(1_000.0, TargetSource::Authority(&s), &paused_local(10_000.0));
        assert_eq!(out.target_position_ms, Some(11_200.0));
        assert_eq!(out.commands, vec![PlayerCommand::Seek { position_ms: 11_200.0 }]);
    }

    #[test]
    fn epoch_change_resets_previous_schedule() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let mut s = paused_state(1);
        let cmd = ScheduledCommand {
            command_id: "c1".into(),
            sequence: 1,
            session_epoch: 1,
            media_revision: 1,
            state_revision: 2,
            action: CommandAction::Play,
            target_position_ms: 10_000.0,
            playback_rate: 1.0,
            execute_at_host_ms: 5_000.0,
            countdown_ms: 0,
            issued_by: None,
            issued_by_name: None,
            reason: None,
        };
        s.commit_scheduled(2_000.0, cmd, TimelineSegment::new(5_000.0, 10_000.0, 1.0, true), PlaybackPhase::Playing);
        f.on_state(&s, 2_000.0);
        assert_eq!(f.pending_commands(), 1);
        // New epoch (host transfer): old schedule is dropped, local stays paused.
        let mut s2 = paused_state(2);
        s2.epoch = 2;
        s2.current = TimelineSegment::new(3_000.0, 10_000.0, 1.0, false);
        assert!(f.on_state(&s2, 3_000.0));
        let out = f.poll(5_000.0, TargetSource::Authority(&s2), &paused_local(10_000.0));
        assert!(!out.commands.iter().any(|c| matches!(c, PlayerCommand::Play { .. })));
    }

    #[test]
    fn offline_target_source_drives_drift_correction() {
        let mut f = PlaybackFollower::new(DriftConfig::default());
        let local = playing_local(30_500.0);
        let out = f.poll(
            100_000.0,
            TargetSource::Offline { target_ms: 30_000.0, playing: true, base_rate: 1.0 },
            &local,
        );
        assert!((out.drift_ms.unwrap() - 500.0).abs() < 1e-6);
        assert!(matches!(out.commands.first(), Some(PlayerCommand::SetRate { rate }) if *rate < 1.0));
    }
}
