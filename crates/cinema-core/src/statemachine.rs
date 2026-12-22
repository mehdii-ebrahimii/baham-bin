//! Explicit finite state machines for the session and the media player.
//! Scattered booleans are intentionally avoided: every transition must be listed here.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionPhase {
    Idle,
    Connecting,
    Authenticating,
    ClockCalibration,
    MediaMatching,
    Preparing,
    WaitingForPartner,
    Ready,
    Countdown,
    Synchronized,
    Resyncing,
    Reconnecting,
    Degraded,
    ManualFallback,
    Disconnected,
    Ended,
    Error,
}

impl SessionPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionPhase::Idle => "IDLE",
            SessionPhase::Connecting => "CONNECTING",
            SessionPhase::Authenticating => "AUTHENTICATING",
            SessionPhase::ClockCalibration => "CLOCK_CALIBRATION",
            SessionPhase::MediaMatching => "MEDIA_MATCHING",
            SessionPhase::Preparing => "PREPARING",
            SessionPhase::WaitingForPartner => "WAITING_FOR_PARTNER",
            SessionPhase::Ready => "READY",
            SessionPhase::Countdown => "COUNTDOWN",
            SessionPhase::Synchronized => "SYNCHRONIZED",
            SessionPhase::Resyncing => "RESYNCING",
            SessionPhase::Reconnecting => "RECONNECTING",
            SessionPhase::Degraded => "DEGRADED",
            SessionPhase::ManualFallback => "MANUAL_FALLBACK",
            SessionPhase::Disconnected => "DISCONNECTED",
            SessionPhase::Ended => "ENDED",
            SessionPhase::Error => "ERROR",
        }
    }

    /// True while the device is part of a live session (network or manual).
    pub fn is_active(&self) -> bool {
        !matches!(self, SessionPhase::Idle | SessionPhase::Ended | SessionPhase::Disconnected)
    }
}

use SessionPhase as S;

/// Allowed transitions of the session state machine. See docs/STATE_MACHINES.md.
pub fn session_transitions(from: SessionPhase) -> &'static [SessionPhase] {
    match from {
        // `Idle` is also the reset state before a host session or a manual contract starts, so the
        // runtime-derived phases of a freshly started host/manual session are reachable from it.
        S::Idle => &[S::Connecting, S::WaitingForPartner, S::Preparing, S::Countdown, S::Ready, S::Synchronized, S::Ended],
        // A guest admitted immediately (auto-approve / approved rejoin) skips Authenticating.
        S::Connecting => &[
            S::Authenticating, S::ClockCalibration, S::MediaMatching, S::Preparing, S::WaitingForPartner, S::Ready, S::Countdown,
            S::Synchronized, S::Degraded, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended,
        ],
        S::Authenticating => &[S::ClockCalibration, S::MediaMatching, S::Reconnecting, S::Disconnected, S::Error, S::Ended],
        S::ClockCalibration => &[S::MediaMatching, S::Preparing, S::WaitingForPartner, S::Ready, S::Synchronized, S::Reconnecting, S::Disconnected, S::Error, S::Ended],
        S::MediaMatching => &[S::ClockCalibration, S::Preparing, S::WaitingForPartner, S::Ready, S::Countdown, S::Degraded, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Preparing => &[S::Ready, S::WaitingForPartner, S::Countdown, S::Synchronized, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::WaitingForPartner => &[S::ClockCalibration, S::Preparing, S::Ready, S::Countdown, S::Synchronized, S::Degraded, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Ready => &[S::Preparing, S::Countdown, S::Synchronized, S::WaitingForPartner, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Countdown => &[S::Synchronized, S::Ready, S::Preparing, S::WaitingForPartner, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Synchronized => &[S::Countdown, S::Preparing, S::WaitingForPartner, S::Ready, S::Resyncing, S::Degraded, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Resyncing => &[S::Synchronized, S::Countdown, S::WaitingForPartner, S::Degraded, S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Reconnecting => &[S::Authenticating, S::ClockCalibration, S::MediaMatching, S::Preparing, S::WaitingForPartner, S::Ready, S::Countdown, S::Synchronized, S::Resyncing, S::Degraded, S::Disconnected, S::ManualFallback, S::Error, S::Ended],
        S::Degraded => &[
            S::Authenticating, S::ClockCalibration, S::MediaMatching, S::Preparing, S::WaitingForPartner, S::Ready, S::Countdown, S::Synchronized, S::Resyncing,
            S::Reconnecting, S::Disconnected, S::ManualFallback, S::Error, S::Ended,
        ],
        S::ManualFallback => &[S::ClockCalibration, S::MediaMatching, S::Preparing, S::WaitingForPartner, S::Ready, S::Countdown, S::Synchronized, S::Degraded, S::Reconnecting, S::Disconnected, S::Error, S::Ended],
        S::Disconnected => &[S::Connecting, S::ClockCalibration, S::Reconnecting, S::Idle, S::Ended, S::ManualFallback, S::Error],
        S::Ended => &[S::Idle, S::Connecting],
        // `Error` is used for recoverable conditions (e.g. a missed manual contract that is re-armed),
        // so everything except `Resyncing` is reachable from it.
        S::Error => &[
            S::Idle, S::Connecting, S::ClockCalibration, S::MediaMatching, S::Preparing, S::WaitingForPartner, S::Ready, S::Countdown,
            S::Synchronized, S::Degraded, S::Reconnecting, S::ManualFallback, S::Disconnected, S::Ended,
        ],
    }
}

pub fn session_can_transition(from: SessionPhase, to: SessionPhase) -> bool {
    session_transitions(from).contains(&to)
}

#[derive(Debug, Error, PartialEq)]
#[error("invalid session transition {from:?} -> {to:?}")]
pub struct TransitionError {
    pub from: SessionPhase,
    pub to: SessionPhase,
}

#[derive(Debug)]
pub struct SessionFsm {
    phase: SessionPhase,
    history: Vec<(SessionPhase, SessionPhase)>,
}

impl SessionFsm {
    pub fn new() -> Self {
        Self { phase: SessionPhase::Idle, history: Vec::with_capacity(32) }
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase
    }

    pub fn try_transition(&mut self, to: SessionPhase) -> Result<(), TransitionError> {
        if !session_can_transition(self.phase, to) {
            return Err(TransitionError { from: self.phase, to });
        }
        self.history.push((self.phase, to));
        if self.history.len() > 64 {
            self.history.remove(0);
        }
        self.phase = to;
        Ok(())
    }

    /// Shorthand: transition, ignoring the error (used where any target is acceptable, e.g. reset).
    pub fn set(&mut self, to: SessionPhase) {
        let _ = self.try_transition(to);
    }

    pub fn history(&self) -> &[(SessionPhase, SessionPhase)] {
        &self.history
    }
}

impl Default for SessionFsm {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PlayerPhase {
    Empty,
    Loading,
    Ready,
    Playing,
    Paused,
    Buffering,
    Seeking,
    Ended,
    Error,
}

impl PlayerPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlayerPhase::Empty => "EMPTY",
            PlayerPhase::Loading => "LOADING",
            PlayerPhase::Ready => "READY",
            PlayerPhase::Playing => "PLAYING",
            PlayerPhase::Paused => "PAUSED",
            PlayerPhase::Buffering => "BUFFERING",
            PlayerPhase::Seeking => "SEEKING",
            PlayerPhase::Ended => "ENDED",
            PlayerPhase::Error => "ERROR",
        }
    }

    /// True when the decoder is producing frames continuously.
    pub fn is_actively_playing(&self) -> bool {
        matches!(self, PlayerPhase::Playing)
    }
}

use PlayerPhase as P;

pub fn player_transitions(from: PlayerPhase) -> &'static [PlayerPhase] {
    match from {
        P::Empty => &[P::Loading, P::Error],
        P::Loading => &[P::Ready, P::Playing, P::Paused, P::Buffering, P::Seeking, P::Ended, P::Error, P::Empty],
        P::Ready => &[P::Playing, P::Paused, P::Seeking, P::Loading, P::Ended, P::Error, P::Empty],
        P::Playing => &[P::Paused, P::Buffering, P::Seeking, P::Ended, P::Ready, P::Loading, P::Error, P::Empty],
        P::Paused => &[P::Playing, P::Seeking, P::Buffering, P::Ready, P::Loading, P::Ended, P::Error, P::Empty],
        P::Buffering => &[P::Playing, P::Paused, P::Seeking, P::Ended, P::Loading, P::Error, P::Empty],
        P::Seeking => &[P::Playing, P::Paused, P::Buffering, P::Ready, P::Ended, P::Loading, P::Error, P::Empty],
        P::Ended => &[P::Playing, P::Paused, P::Ready, P::Loading, P::Seeking, P::Empty, P::Error],
        P::Error => &[P::Loading, P::Empty],
    }
}

pub fn player_can_transition(from: PlayerPhase, to: PlayerPhase) -> bool {
    player_transitions(from).contains(&to)
}

#[derive(Debug, Error, PartialEq)]
#[error("invalid player transition {from:?} -> {to:?}")]
pub struct PlayerTransitionError {
    pub from: PlayerPhase,
    pub to: PlayerPhase,
}

#[derive(Debug)]
pub struct PlayerFsm {
    phase: PlayerPhase,
}

impl PlayerFsm {
    pub fn new() -> Self {
        Self { phase: PlayerPhase::Empty }
    }
    pub fn phase(&self) -> PlayerPhase {
        self.phase
    }
    pub fn try_transition(&mut self, to: PlayerPhase) -> Result<(), PlayerTransitionError> {
        if !player_can_transition(self.phase, to) {
            return Err(PlayerTransitionError { from: self.phase, to });
        }
        self.phase = to;
        Ok(())
    }
    /// Force a phase (only for hard resets such as "stop and unload everything").
    pub fn reset(&mut self, to: PlayerPhase) {
        self.phase = to;
    }
}

impl Default for PlayerFsm {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_fsm_follows_join_flow() {
        let mut f = SessionFsm::new();
        for p in [
            SessionPhase::Connecting,
            SessionPhase::Authenticating,
            SessionPhase::ClockCalibration,
            SessionPhase::MediaMatching,
            SessionPhase::Preparing,
            SessionPhase::Ready,
            SessionPhase::Countdown,
            SessionPhase::Synchronized,
        ] {
            f.try_transition(p).unwrap();
        }
        assert_eq!(f.phase(), SessionPhase::Synchronized);
        assert!(f.try_transition(SessionPhase::Connecting).is_err());
        f.try_transition(SessionPhase::Reconnecting).unwrap();
        f.try_transition(SessionPhase::Synchronized).unwrap();
        f.try_transition(SessionPhase::Ended).unwrap();
        f.try_transition(SessionPhase::Idle).unwrap();
    }

    #[test]
    fn every_phase_has_a_path_back_to_idle_or_ended() {
        // Guards against dead ends in the table: every phase can reach Ended (directly or via Disconnected).
        fn reachable(from: SessionPhase, target: SessionPhase) -> bool {
            let mut stack = vec![from];
            let mut seen = vec![];
            while let Some(p) = stack.pop() {
                if p == target {
                    return true;
                }
                if seen.contains(&p) {
                    continue;
                }
                seen.push(p);
                stack.extend_from_slice(session_transitions(p));
            }
            false
        }
        let all = [
            SessionPhase::Idle, SessionPhase::Connecting, SessionPhase::Authenticating, SessionPhase::ClockCalibration,
            SessionPhase::MediaMatching, SessionPhase::Preparing, SessionPhase::WaitingForPartner, SessionPhase::Ready,
            SessionPhase::Countdown, SessionPhase::Synchronized, SessionPhase::Resyncing, SessionPhase::Reconnecting,
            SessionPhase::Degraded, SessionPhase::ManualFallback, SessionPhase::Disconnected, SessionPhase::Ended, SessionPhase::Error,
        ];
        for p in all {
            assert!(reachable(p, SessionPhase::Ended), "{p:?} cannot reach Ended");
            assert!(reachable(p, SessionPhase::Idle), "{p:?} cannot reach Idle");
        }
    }

    #[test]
    fn player_fsm_rejects_illegal_jump() {
        let mut f = PlayerFsm::new();
        assert!(f.try_transition(PlayerPhase::Playing).is_err());
        f.try_transition(PlayerPhase::Loading).unwrap();
        f.try_transition(PlayerPhase::Playing).unwrap();
        f.try_transition(PlayerPhase::Buffering).unwrap();
        f.try_transition(PlayerPhase::Playing).unwrap();
        f.try_transition(PlayerPhase::Ended).unwrap();
        f.try_transition(PlayerPhase::Empty).unwrap();
    }
}
