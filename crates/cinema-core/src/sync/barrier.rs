//! Ready Barrier: before a start / resume / seek / rate change every required device must
//! report READY for the exact `prep_id` and `media_revision`. Stale or duplicate READY
//! messages are rejected.

use std::collections::{BTreeMap, BTreeSet};

use crate::protocol::PrepareAction;
use crate::state::ScheduledCommand;

#[derive(Clone, Debug, PartialEq)]
pub struct ReadyReport {
    pub device_id: String,
    pub prep_id: String,
    pub media_revision: u64,
    pub position_ms: f64,
    pub buffered_ms: Option<f64>,
    /// Host time (device estimate) at which the report was produced.
    pub host_time_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadyVerdict {
    /// Recorded; more devices are still missing.
    Recorded,
    /// This report completed the barrier.
    Complete,
    /// The device explicitly reported it is not ready; the barrier is aborted.
    Declined,
    /// Same device already reported READY for this prep.
    Duplicate,
    /// Report does not match this barrier (wrong prep id or media revision).
    Stale(&'static str),
    /// The barrier is expired, cancelled or finished.
    Closed,
    /// The device is not part of the required set.
    UnknownDevice,
}

#[derive(Clone, Debug)]
pub struct ReadyBarrier {
    pub prep_id: String,
    pub media_revision: u64,
    pub action: PrepareAction,
    pub target_position_ms: f64,
    pub base_rate: f64,
    pub required: BTreeSet<String>,
    pub ready: BTreeMap<String, ReadyReport>,
    pub created_host_ms: f64,
    pub deadline_host_ms: f64,
    pub cancelled: bool,
    pub closed: bool,
}

impl ReadyBarrier {
    pub fn new(
        prep_id: impl Into<String>,
        media_revision: u64,
        action: PrepareAction,
        target_position_ms: f64,
        base_rate: f64,
        required: impl IntoIterator<Item = String>,
        created_host_ms: f64,
        deadline_host_ms: f64,
    ) -> Self {
        Self {
            prep_id: prep_id.into(),
            media_revision,
            action,
            target_position_ms,
            base_rate,
            required: required.into_iter().collect(),
            ready: BTreeMap::new(),
            created_host_ms,
            deadline_host_ms,
            cancelled: false,
            closed: false,
        }
    }

    pub fn mark_ready(&mut self, report: ReadyReport, now_host_ms: f64) -> ReadyVerdict {
        if self.cancelled || self.closed || now_host_ms > self.deadline_host_ms {
            return ReadyVerdict::Closed;
        }
        if report.prep_id != self.prep_id {
            return ReadyVerdict::Stale("prep_id_mismatch");
        }
        if report.media_revision != self.media_revision {
            return ReadyVerdict::Stale("media_revision_mismatch");
        }
        if !self.required.contains(&report.device_id) {
            return ReadyVerdict::UnknownDevice;
        }
        if self.ready.contains_key(&report.device_id) {
            return ReadyVerdict::Duplicate;
        }
        self.ready.insert(report.device_id.clone(), report);
        if self.ready.len() == self.required.len() {
            self.closed = true;
            ReadyVerdict::Complete
        } else {
            ReadyVerdict::Recorded
        }
    }

    /// A device declined readiness for this prep (matching prep and revision).
    pub fn mark_declined(&mut self, device_id: &str, prep_id: &str, media_revision: u64) -> ReadyVerdict {
        if self.cancelled || self.closed {
            return ReadyVerdict::Closed;
        }
        if prep_id != self.prep_id {
            return ReadyVerdict::Stale("prep_id_mismatch");
        }
        if media_revision != self.media_revision {
            return ReadyVerdict::Stale("media_revision_mismatch");
        }
        if !self.required.contains(device_id) {
            return ReadyVerdict::UnknownDevice;
        }
        self.cancelled = true;
        ReadyVerdict::Declined
    }

    pub fn missing(&self) -> Vec<String> {
        self.required.iter().filter(|d| !self.ready.contains_key(*d)).cloned().collect()
    }

    pub fn is_complete(&self) -> bool {
        self.ready.len() == self.required.len()
    }

    pub fn is_expired(&self, now_host_ms: f64) -> bool {
        now_host_ms > self.deadline_host_ms
    }

    pub fn is_open(&self) -> bool {
        !self.cancelled && !self.closed
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    /// Remove a device that left; re-evaluates completion.
    pub fn remove_device(&mut self, device_id: &str) -> bool {
        let existed = self.required.remove(device_id);
        self.ready.remove(device_id);
        if existed && self.is_open() && self.is_complete() {
            self.closed = true;
        }
        existed
    }
}

/// Build the scheduled command that follows a completed barrier.
#[allow(clippy::too_many_arguments)]
pub fn command_from_barrier(
    barrier: &ReadyBarrier,
    command_id: String,
    sequence: u64,
    session_epoch: u64,
    state_revision: u64,
    execute_at_host_ms: f64,
    countdown_ms: u32,
    was_playing: bool,
    issued_by: Option<String>,
    issued_by_name: Option<String>,
    reason: Option<String>,
) -> ScheduledCommand {
    use crate::state::CommandAction;
    let action = match barrier.action {
        PrepareAction::StartPlayback | PrepareAction::Resume => CommandAction::Play,
        PrepareAction::Seek => CommandAction::Seek,
        PrepareAction::RateChange => CommandAction::SetRate,
        PrepareAction::Hold => CommandAction::SetRate,
    };
    let _ = was_playing;
    ScheduledCommand {
        command_id,
        sequence,
        session_epoch,
        media_revision: barrier.media_revision,
        state_revision,
        action,
        target_position_ms: barrier.target_position_ms,
        playback_rate: barrier.base_rate,
        execute_at_host_ms,
        countdown_ms,
        issued_by,
        issued_by_name,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn barrier() -> ReadyBarrier {
        ReadyBarrier::new("prep-1", 3, PrepareAction::Resume, 12_000.0, 1.0, ["host".to_string(), "g1".to_string()], 1_000.0, 9_000.0)
    }

    fn report(device: &str, prep: &str, rev: u64) -> ReadyReport {
        ReadyReport { device_id: device.into(), prep_id: prep.into(), media_revision: rev, position_ms: 12_000.0, buffered_ms: Some(2_000.0), host_time_ms: 2_000.0 }
    }

    #[test]
    fn completes_only_when_all_required_devices_report() {
        let mut b = barrier();
        assert_eq!(b.mark_ready(report("host", "prep-1", 3), 2_000.0), ReadyVerdict::Recorded);
        assert!(!b.is_complete());
        assert_eq!(b.missing(), vec!["g1".to_string()]);
        assert_eq!(b.mark_ready(report("host", "prep-1", 3), 2_100.0), ReadyVerdict::Duplicate);
        assert_eq!(b.mark_ready(report("g1", "prep-1", 3), 2_200.0), ReadyVerdict::Complete);
        assert!(b.is_complete());
        // Further reports are closed out.
        assert_eq!(b.mark_ready(report("g1", "prep-1", 3), 2_300.0), ReadyVerdict::Closed);
    }

    #[test]
    fn stale_readiness_is_rejected() {
        let mut b = barrier();
        assert_eq!(b.mark_ready(report("g1", "prep-old", 3), 2_000.0), ReadyVerdict::Stale("prep_id_mismatch"));
        assert_eq!(b.mark_ready(report("g1", "prep-1", 2), 2_000.0), ReadyVerdict::Stale("media_revision_mismatch"));
        assert_eq!(b.mark_ready(report("intruder", "prep-1", 3), 2_000.0), ReadyVerdict::UnknownDevice);
        assert!(!b.is_complete());
    }

    #[test]
    fn expired_and_declined_barriers_are_closed() {
        let mut b = barrier();
        assert_eq!(b.mark_ready(report("host", "prep-1", 3), 9_500.0), ReadyVerdict::Closed);
        let mut b2 = barrier();
        assert_eq!(b2.mark_declined("g1", "prep-1", 3), ReadyVerdict::Declined);
        assert!(!b2.is_open());
        assert_eq!(b2.mark_ready(report("host", "prep-1", 3), 2_000.0), ReadyVerdict::Closed);
    }

    #[test]
    fn device_leaving_completes_barrier_when_others_are_ready() {
        let mut b = barrier();
        b.mark_ready(report("host", "prep-1", 3), 2_000.0);
        assert!(b.remove_device("g1"));
        assert!(b.is_complete());
        assert!(b.closed);
    }
}
