//! Scheduled command queue. Commands are executed exactly once, in sequence order, at their
//! shared host-time instant. The runtime asks for `next_deadline()` and sleeps until then
//! (absolute deadline, not tick counting).

use crate::protocol::CommandDedup;
use crate::state::ScheduledCommand;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleOutcome {
    /// Stored; will be returned by `due()` at its execution time.
    Scheduled,
    /// Execution time is already reached; the caller must apply it immediately.
    DueNow,
    /// Same command id was already scheduled/applied; must not be executed again.
    Duplicate,
    /// Sequence number is not newer than the last accepted command.
    StaleSequence,
}

#[derive(Debug, Default)]
pub struct CommandScheduler {
    pending: Vec<ScheduledCommand>,
    applied: CommandDedup,
    last_sequence: u64,
}

impl CommandScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn schedule(&mut self, cmd: ScheduledCommand, now_host_ms: f64) -> ScheduleOutcome {
        if self.applied.contains(&cmd.command_id) || self.pending.iter().any(|c| c.command_id == cmd.command_id) {
            return ScheduleOutcome::Duplicate;
        }
        if self.last_sequence > 0 && cmd.sequence <= self.last_sequence {
            return ScheduleOutcome::StaleSequence;
        }
        self.last_sequence = cmd.sequence;
        if cmd.execute_at_host_ms <= now_host_ms {
            self.applied.record(&cmd.command_id);
            return ScheduleOutcome::DueNow;
        }
        self.pending.push(cmd);
        ScheduleOutcome::Scheduled
    }

    /// Remove and return all commands whose execution time has arrived, oldest first.
    pub fn due(&mut self, now_host_ms: f64) -> Vec<ScheduledCommand> {
        let mut out: Vec<ScheduledCommand> = Vec::new();
        let mut keep: Vec<ScheduledCommand> = Vec::with_capacity(self.pending.len());
        for cmd in self.pending.drain(..) {
            if cmd.execute_at_host_ms <= now_host_ms {
                if self.applied.record(&cmd.command_id) {
                    out.push(cmd);
                }
            } else {
                keep.push(cmd);
            }
        }
        self.pending = keep;
        out.sort_by(|a, b| {
            a.execute_at_host_ms
                .partial_cmp(&b.execute_at_host_ms)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.sequence.cmp(&b.sequence))
        });
        out
    }

    /// Host time of the next pending command (for precise deadline sleeps).
    pub fn next_deadline(&self) -> Option<f64> {
        self.pending
            .iter()
            .map(|c| c.execute_at_host_ms)
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
    }

    /// Pending command that a countdown should be shown for (the earliest one).
    pub fn next_command(&self) -> Option<&ScheduledCommand> {
        self.pending
            .iter()
            .min_by(|a, b| a.execute_at_host_ms.partial_cmp(&b.execute_at_host_ms).unwrap_or(std::cmp::Ordering::Equal))
    }

    pub fn is_pending(&self, command_id: &str) -> bool {
        self.pending.iter().any(|c| c.command_id == command_id)
    }

    pub fn was_applied(&self, command_id: &str) -> bool {
        self.applied.contains(command_id)
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Cancel a pending command. Returns true if it was pending.
    pub fn cancel(&mut self, command_id: &str) -> bool {
        let before = self.pending.len();
        self.pending.retain(|c| c.command_id != command_id);
        // A cancelled command must never execute, but its id may still arrive again; record it.
        if self.pending.len() != before {
            self.applied.record(command_id);
            true
        } else {
            false
        }
    }

    /// Keep only the pending command with the given id; every other pending command is
    /// cancelled (and recorded so a late duplicate can never execute).
    pub fn retain_only(&mut self, keep: Option<&str>) -> Vec<String> {
        let mut removed = Vec::new();
        let mut kept = Vec::new();
        for c in self.pending.drain(..) {
            if Some(c.command_id.as_str()) == keep {
                kept.push(c);
            } else {
                self.applied.record(&c.command_id);
                removed.push(c.command_id);
            }
        }
        self.pending = kept;
        removed
    }

    /// Cancel every pending command and return their ids.
    pub fn cancel_all(&mut self) -> Vec<String> {
        let ids: Vec<String> = self.pending.drain(..).map(|c| c.command_id).collect();
        for id in &ids {
            self.applied.record(id);
        }
        ids
    }

    /// Full reset for a new epoch / session (forgets applied ids and sequence).
    pub fn clear(&mut self) {
        self.pending.clear();
        self.applied.clear();
        self.last_sequence = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::CommandAction;

    fn cmd(id: &str, seq: u64, exec: f64) -> ScheduledCommand {
        ScheduledCommand {
            command_id: id.into(),
            sequence: seq,
            session_epoch: 1,
            media_revision: 1,
            state_revision: 1,
            action: CommandAction::Play,
            target_position_ms: 0.0,
            playback_rate: 1.0,
            execute_at_host_ms: exec,
            countdown_ms: 0,
            issued_by: None,
            issued_by_name: None,
            reason: None,
        }
    }

    #[test]
    fn commands_fire_exactly_once_at_deadline() {
        let mut s = CommandScheduler::new();
        assert_eq!(s.schedule(cmd("c1", 1, 5_000.0), 1_000.0), ScheduleOutcome::Scheduled);
        assert_eq!(s.next_deadline(), Some(5_000.0));
        assert!(s.due(4_999.0).is_empty());
        let due = s.due(5_000.0);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].command_id, "c1");
        assert!(s.due(5_001.0).is_empty());
        assert!(s.was_applied("c1"));
        assert_eq!(s.schedule(cmd("c1", 1, 5_000.0), 6_000.0), ScheduleOutcome::Duplicate);
    }

    #[test]
    fn late_command_is_due_immediately_and_stale_sequence_is_rejected() {
        let mut s = CommandScheduler::new();
        assert_eq!(s.schedule(cmd("c1", 1, 1_000.0), 2_000.0), ScheduleOutcome::DueNow);
        assert_eq!(s.schedule(cmd("c0", 1, 3_000.0), 2_000.0), ScheduleOutcome::StaleSequence);
        assert_eq!(s.schedule(cmd("c2", 2, 3_000.0), 2_000.0), ScheduleOutcome::Scheduled);
        assert_eq!(s.schedule(cmd("c3", 2, 4_000.0), 2_000.0), ScheduleOutcome::StaleSequence);
    }

    #[test]
    fn cancel_prevents_execution() {
        let mut s = CommandScheduler::new();
        s.schedule(cmd("c1", 1, 5_000.0), 1_000.0);
        assert!(s.cancel("c1"));
        assert!(s.due(6_000.0).is_empty());
        assert_eq!(s.schedule(cmd("c1", 1, 7_000.0), 6_000.0), ScheduleOutcome::Duplicate);
        assert!(s.cancel_all().is_empty());
    }

    #[test]
    fn multiple_commands_ordered_by_execution_time() {
        let mut s = CommandScheduler::new();
        s.schedule(cmd("c1", 1, 6_000.0), 0.0);
        s.schedule(cmd("c2", 2, 5_000.0), 0.0);
        assert_eq!(s.next_deadline(), Some(5_000.0));
        let due = s.due(6_000.0);
        let ids: Vec<&str> = due.iter().map(|c| c.command_id.as_str()).collect();
        assert_eq!(ids, vec!["c2", "c1"]);
        assert!(s.due(6_000.0).is_empty());
    }
}
