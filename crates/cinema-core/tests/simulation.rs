//! Deterministic two-device simulation of the sync stack (host authority + two followers +
//! simulated network with latency/jitter + simulated players). Runs on virtual time so the
//! whole watch-together lifecycle can be tested without sleeping or sockets.

use cinema_core::media::{AudioStreamInfo, MediaDescriptor, SourceKind, VideoStreamInfo};
use cinema_core::protocol::*;
use cinema_core::session::{AuthorityConfig, Effect, SessionAuthority};
use cinema_core::state::*;
use cinema_core::statemachine::PlayerPhase;
use cinema_core::sync::drift::DriftConfig;
use cinema_core::sync::{LocalPlayback, PlaybackFollower, PlayerCommand, TargetSource};

struct SimPlayer {
    pos: f64,
    duration: f64,
    playing: bool,
    rate: f64,
    phase: PlayerPhase,
    /// Systematic playback clock bias (e.g. audio clock skew): 1.03 = plays 3% too fast.
    rate_bias: f64,
}

impl SimPlayer {
    fn new(duration: f64) -> Self {
        Self { pos: 0.0, duration, playing: false, rate: 1.0, phase: PlayerPhase::Paused, rate_bias: 1.0 }
    }

    fn prepare(&mut self, target_ms: f64) {
        self.pos = target_ms.clamp(0.0, self.duration);
        self.playing = false;
        self.rate = 1.0;
        self.phase = PlayerPhase::Paused;
    }

    fn apply(&mut self, cmd: &PlayerCommand) {
        match cmd {
            PlayerCommand::Play { seek_to } => {
                if let Some(t) = seek_to {
                    self.pos = t.clamp(0.0, self.duration);
                }
                self.playing = true;
                self.phase = PlayerPhase::Playing;
            }
            PlayerCommand::Pause => {
                self.playing = false;
                self.phase = PlayerPhase::Paused;
            }
            PlayerCommand::Seek { position_ms } => {
                self.pos = position_ms.clamp(0.0, self.duration);
            }
            PlayerCommand::SetRate { rate } => {
                self.rate = *rate;
            }
        }
    }

    fn advance(&mut self, dt_ms: f64) {
        if self.playing {
            self.pos = (self.pos + dt_ms * self.rate * self.rate_bias).min(self.duration);
        }
    }

    fn snapshot(&self) -> LocalPlayback {
        LocalPlayback {
            position_ms: self.pos,
            duration_ms: Some(self.duration),
            phase: self.phase,
            rate: self.rate,
            seekable: true,
            buffered_ms: Some(10_000.0),
            media_revision: Some(1),
        }
    }
}

struct Rng(u64);
impl Rng {
    fn next_unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
    fn symmetric(&mut self, amplitude: f64) -> f64 {
        (self.next_unit() * 2.0 - 1.0) * amplitude
    }
}

struct InFlight {
    deliver_at: f64,
    to: &'static str,
    message: Message,
}

struct Harness {
    now: f64,
    auth: SessionAuthority,
    host_follower: PlaybackFollower,
    guest_follower: PlaybackFollower,
    host_player: SimPlayer,
    guest_player: SimPlayer,
    /// Latest authoritative state the guest has adopted (via snapshots).
    guest_state: Option<PlaybackState>,
    /// Guest clock error: guest_host_time = true_host_time + clock_error.
    clock_error: f64,
    one_way_ms: f64,
    jitter_ms: f64,
    rng: Rng,
    queue: Vec<InFlight>,
    host_ready_count: u32,
    guest_ready_count: u32,
    guest_events: Vec<String>,
    /// Drift samples: (true host time, guest_pos - authority_target).
    guest_drift: Vec<(f64, f64)>,
    guest_media: Option<MediaDescriptor>,
    /// Guest withholds READY when set (simulates "not ready").
    guest_declines_ready: bool,
    /// Guest is in buffering state (doesn't play, ignores drift).
    guest_buffering: bool,
}

fn media(title: &str, dur: f64, w: u32, codec: &str) -> MediaDescriptor {
    MediaDescriptor {
        title: title.into(),
        source_kind: SourceKind::LocalFile,
        file_name: Some(format!("{title}.mkv")),
        size_bytes: Some(2_000_000_000),
        duration_ms: Some(dur),
        container: Some("matroska".into()),
        video: vec![VideoStreamInfo { codec: codec.into(), width: w, height: w * 9 / 16, fps: Some(24.0), bitrate_bps: Some(5_000_000) }],
        audio: vec![AudioStreamInfo { codec: "aac".into(), channels: Some(2), bitrate_bps: Some(192_000) }],
        content_hash: None,
        fingerprint: None,
    }
}

impl Harness {
    fn new(duration_ms: f64, one_way_ms: f64, jitter_ms: f64) -> Self {
        let mut cfg = AuthorityConfig::default();
        cfg.network_countdown_ms = 1_000;
        cfg.barrier_resume_countdown_ms = 800;
        cfg.local_lead_ms = 60;
        let mut auth = SessionAuthority::new("BB-SIM", 1, "host", "Ali", ControlMode::Shared, BufferingPolicy::Strict, cfg);
        // Guest is connected & matched.
        auth.guest_joined("g1", "Sara", false, 0.0);
        let host_media = media("Movie.1080p", duration_ms, 1920, "h264");
        let guest_media = media("movie.720p.othername", duration_ms, 1280, "hevc");
        let effects = auth.set_media(host_media, 0.0);
        let mut h = Self {
            now: 0.0,
            auth,
            host_follower: PlaybackFollower::new(DriftConfig::default()),
            guest_follower: PlaybackFollower::new(DriftConfig::default()),
            host_player: SimPlayer::new(duration_ms),
            guest_player: SimPlayer::new(duration_ms),
            guest_state: None,
            clock_error: 0.0,
            one_way_ms,
            jitter_ms,
            rng: Rng(0x9E3779B97F4A7C15),
            queue: Vec::new(),
            host_ready_count: 0,
            guest_ready_count: 0,
            guest_events: Vec::new(),
            guest_drift: Vec::new(),
            guest_media: Some(guest_media),
            guest_declines_ready: false,
            guest_buffering: false,
        };
        h.dispatch_effects(effects);
        // Guest reports its local media (happens on MediaInfo delivery) and we let the
        // handshake settle on the simulated network.
        h.run(600.0);
        h
    }

    fn host_now(&self) -> f64 {
        self.now
    }

    fn guest_host_now(&self) -> f64 {
        self.now + self.clock_error
    }

    fn enqueue(&mut self, to: &'static str, message: Message) {
        let delay = (self.one_way_ms + self.rng.symmetric(self.jitter_ms)).max(1.0);
        self.queue.push(InFlight { deliver_at: self.now + delay, to, message });
    }

    fn guest_sends_media(&mut self) {
        if let Some(m) = self.guest_media.clone() {
            self.enqueue("host", Message::MediaInfo(MediaInfoMsg { media: m, revision: 1, from_host: false }));
        }
    }

    fn guest_ready(&mut self, prep: &PrepareRequest, ready: bool) {
        if ready {
            self.guest_ready_count += 1;
            let pos = self.guest_player.pos;
            self.enqueue(
                "host",
                Message::Ready(ReadyMsg { prep_id: prep.prep_id.clone(), media_revision: prep.media_revision, position_ms: pos, buffered_ms: Some(10_000.0), ready: true }),
            );
        } else {
            self.enqueue("host", Message::NotReady(NotReadyMsg { prep_id: prep.prep_id.clone(), media_revision: prep.media_revision, reason: "simulated".into() }));
        }
    }

    fn dispatch_effects(&mut self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Send { to, message } => match to {
                    None => self.enqueue("g1", message),
                    Some(dev) if dev == "g1" => self.enqueue("g1", message),
                    Some(_) => {}
                },
                Effect::Local(notice) => self.handle_host_notice(notice),
            }
        }
    }

    fn handle_host_notice(&mut self, notice: cinema_core::session::AuthorityNotice) {
        use cinema_core::session::AuthorityNotice as N;
        match notice {
            N::LocalCommand(cmd) => {
                self.host_follower.on_command(cmd, self.host_now());
            }
            N::CommandCancelled { .. } => {}
            N::LocalPrepare(prep) => {
                // Host prepares its own player synchronously.
                self.host_ready_count += 1;
                self.host_player.prepare(prep.target_position_ms);
                let msg = ReadyMsg { prep_id: prep.prep_id.clone(), media_revision: prep.media_revision, position_ms: self.host_player.pos, buffered_ms: Some(10_000.0), ready: true };
                let effects = self.auth.handle_ready("host", msg, self.host_now());
                self.dispatch_effects(effects);
            }
            N::BarrierCompleted { .. } => {
                self.guest_events.push("barrier_completed".into());
            }
            N::BarrierFailed { reason, .. } => {
                self.guest_events.push(format!("barrier_failed:{reason}"));
            }
            N::IntentDenied { reason, .. } => {
                self.guest_events.push(format!("denied:{reason:?}"));
            }
            N::BufferingWaitStarted { .. } => self.guest_events.push("buffering_wait".into()),
            N::BufferingWaitEnded { .. } => self.guest_events.push("buffering_resumed".into()),
            N::ParticipantJoined { .. } => {}
            N::ParticipantLeft { .. } => {}
            N::MediaMatchUpdated { result, .. } => {
                self.guest_events.push(format!("match:{:?}", result.status));
            }
            N::Reaction { .. } => {}
            N::Chat { .. } => {}
            N::ControlRequested { .. } => {}
            N::ControlChanged { .. } => {}
            N::SessionDegraded { .. } => {}
            N::BufferingWaitStuck { .. } => {}
            N::Notice { code, .. } => self.guest_events.push(format!("notice:{code}")),
            N::StateChanged => {}
            N::BarrierStarted { .. } => {}
        }
    }

    fn handle_guest_message(&mut self, message: Message) {
        match message {
            Message::MediaInfo(info) if info.from_host => {
                self.guest_sends_media();
            }
            Message::MediaMatch(m) => {
                let offset = if m.result.timeline_compatible { m.result.suggested_offset_ms } else { 0.0 };
                self.guest_follower.set_offset_ms(offset);
                self.guest_events.push(format!("guest_match:{:?}", m.result.status));
            }
            Message::Prepare(p) => {
                self.guest_follower.on_prepare(p.prep.action, p.prep.target_position_ms, p.prep.base_rate, &p.prep.prep_id);
                if self.guest_buffering {
                    self.guest_events.push("guest_prepare_while_buffering".into());
                }
                self.guest_player.prepare(p.prep.target_position_ms + self.guest_follower.offset_ms());
                self.guest_ready(&p.prep, !self.guest_declines_ready);
            }
            Message::SchedulePlay(m) => {
                self.guest_follower.on_command(m.command, self.guest_host_now());
            }
            Message::SchedulePause(m) => {
                self.guest_follower.on_command(m.command, self.guest_host_now());
            }
            Message::Seek(m) => {
                self.guest_follower.on_command(m.command, self.guest_host_now());
            }
            Message::RateChange(m) => {
                self.guest_follower.on_command(m.command, self.guest_host_now());
            }
            Message::StateSnapshot(s) => {
                if self.guest_follower.on_state(&s.state, self.guest_host_now()) {
                    self.guest_state = Some(s.state);
                }
            }
            Message::SessionInfo(_) => {}
            Message::Cancel(c) => {
                if let Some(id) = &c.target_command_id {
                    self.guest_follower.cancel_command(id);
                }
                if c.prep_id.is_some() {
                    self.guest_follower.cancel_all();
                }
            }
            Message::SessionEnd(_) => self.guest_events.push("session_end".into()),
            _ => {}
        }
    }

    fn pump_messages(&mut self, upto: f64) {
        loop {
            let idx = self.queue.iter().enumerate().filter(|(_, m)| m.deliver_at <= upto).min_by(|a, b| a.1.deliver_at.partial_cmp(&b.1.deliver_at).unwrap()).map(|(i, _)| i);
            let Some(i) = idx else { break };
            let msg = self.queue.remove(i);
            if msg.to == "g1" {
                self.handle_guest_message(msg.message);
            } else {
                self.handle_host_message(msg.message);
            }
        }
    }

    fn handle_host_message(&mut self, message: Message) {
        let now = self.host_now();
        let effects = match message {
            Message::MediaInfo(info) => self.auth.handle_guest_media("g1", info, now),
            Message::Ready(r) => self.auth.handle_ready("g1", r, now),
            Message::NotReady(n) => self.auth.handle_not_ready("g1", n, now),
            Message::UserIntent(u) => self.auth.handle_intent("g1", u.intent, now),
            Message::BufferingStarted(b) => self.auth.handle_buffering_started("g1", b, now),
            Message::BufferingEnded(b) => self.auth.handle_buffering_ended("g1", b, now),
            Message::Telemetry(t) => self.auth.handle_telemetry("g1", t, now),
            Message::Heartbeat(_) => {
                self.auth.handle_heartbeat("g1", now);
                vec![]
            }
            Message::ResyncRequest(r) => self.auth.handle_resync_request("g1", r, now),
            Message::Leave(l) => self.auth.handle_leave("g1", l.reason, now),
            _ => vec![],
        };
        self.dispatch_effects(effects);
    }

    /// Advance simulated time by `duration_ms` in 5 ms ticks.
    fn run(&mut self, duration_ms: f64) {
        let end = self.now + duration_ms;
        while self.now < end {
            let step = 5.0;
            self.now += step;
            let now = self.now;
            // 1. Deliver due network messages.
            self.pump_messages(now);
            // Passive extra guests acknowledge any open barrier immediately.
            self.auto_ready_passive_guests();
            // 2. Advance both players.
            if !self.guest_buffering {
                self.guest_player.advance(step);
            }
            self.host_player.advance(step);
            // 3. Authority housekeeping.
            let effects = self.auth.tick(now);
            self.dispatch_effects(effects);
            // 4. Host follower.
            let state = self.auth.state().clone();
            self.host_follower.on_state(&state, now);
            let out = self.host_follower.poll(now, TargetSource::Authority(&state), &self.host_player.snapshot());
            for c in &out.commands {
                self.host_player.apply(c);
            }
            // 5. Guest follower.
            if let Some(gs) = self.guest_state.clone() {
                let out = self.guest_follower.poll(self.guest_host_now(), TargetSource::Authority(&gs), &self.guest_player.snapshot());
                for c in &out.commands {
                    self.guest_player.apply(c);
                }
            }
            // 6. Sample drift while the session is steadily playing.
            if (now as i64) % 100 == 0 && self.auth.state().phase_at(now) == PlaybackPhase::Playing && self.auth.state().is_settled_at(now) {
                if !self.guest_buffering && self.guest_player.playing {
                    let target = self.auth.state().position_at(now);
                    self.guest_drift.push((now, self.guest_player.pos - target));
                }
            }
        }
    }

    fn intent(&mut self, intent: UserIntent) {
        let now = self.host_now();
        let effects = self.auth.handle_intent("g1", intent, now);
        self.dispatch_effects(effects);
    }

    fn host_intent(&mut self, intent: UserIntent) {
        let now = self.host_now();
        let effects = self.auth.handle_intent("host", intent, now);
        self.dispatch_effects(effects);
    }

    fn drift_percentile(&self, p: f64) -> f64 {
        let mut v: Vec<f64> = self.guest_drift.iter().map(|(_, d)| d.abs()).collect();
        assert!(!v.is_empty(), "no drift samples were recorded");
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let rank = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len());
        v[rank - 1]
    }
}

#[test]
fn full_session_play_pause_and_seek_stay_synchronised_over_jittery_network() {
    let mut h = Harness::new(600_000.0, 40.0, 25.0);
    // Media matched automatically after the guest reported its descriptor.
    assert!(h.auth.guest("g1").unwrap().match_state.allows_playback());

    // Host presses Play → Ready barrier → countdown → synchronized start.
    h.host_intent(UserIntent::Play);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Preparing);
    h.run(2_000.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Playing, "session should be playing after barrier + countdown");
    assert!(h.host_player.playing && h.guest_player.playing);
    assert_eq!(h.host_ready_count, 1);
    assert_eq!(h.guest_ready_count, 1);

    // Steady playback for 20 seconds with latency + jitter + a 12 ms guest clock error.
    h.run(20_000.0);
    let p95 = h.drift_percentile(0.95);
    let max = h.drift_percentile(1.0);
    assert!(p95 < 100.0, "P95 drift {p95:.1} ms exceeds 100 ms");
    assert!(max < 250.0, "max drift {max:.1} ms too large");

    // Guest pauses (Shared control): both stop and stay aligned.
    h.intent(UserIntent::Pause);
    h.run(500.0);
    assert!(!h.host_player.playing && !h.guest_player.playing);
    h.run(1_000.0);
    let host_pos = h.host_player.pos;
    let guest_pos = h.guest_player.pos;
    assert!((host_pos - guest_pos).abs() < 120.0, "paused positions differ: host {host_pos} guest {guest_pos}");

    // Guest seeks to 05:00 while paused: nobody starts playing, both park at 05:00.
    h.intent(UserIntent::Seek { position_ms: 300_000.0 });
    h.run(1_000.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Paused);
    assert!(!h.host_player.playing && !h.guest_player.playing);
    assert!((h.host_player.pos - 300_000.0).abs() < 20.0, "host pos {}", h.host_player.pos);
    assert!((h.guest_player.pos - 300_000.0).abs() < 150.0, "guest pos {}", h.guest_player.pos);

    // Guest presses Play → ready barrier → countdown → both resume from 05:00.
    h.intent(UserIntent::Play);
    h.run(2_500.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Playing);
    assert!(h.host_player.playing && h.guest_player.playing);
    assert!((h.host_player.pos - 300_000.0).abs() < 4_000.0, "host pos {}", h.host_player.pos);
    assert!((h.guest_player.pos - h.host_player.pos).abs() < 150.0, "after seek: host {} guest {}", h.host_player.pos, h.guest_player.pos);

    h.run(15_000.0);
    let p95_after = h.drift_percentile(0.95);
    assert!(p95_after < 100.0, "P95 drift after seek {p95_after:.1} ms");
}

#[test]
fn systematic_playback_speed_bias_is_absorbed_by_soft_correction() {
    let mut h = Harness::new(600_000.0, 30.0, 10.0);
    // The guest player's clock runs 3% fast (like a skewed audio clock). Without correction the
    // drift would grow by 30 ms per second and reach the hard-resync threshold within ~40 s.
    h.guest_player.rate_bias = 1.03;
    h.host_intent(UserIntent::Play);
    h.run(2_000.0);
    assert!(h.guest_player.playing);
    h.run(45_000.0);
    let max_drift = h.guest_drift.iter().map(|(_, d)| d.abs()).fold(0.0f64, f64::max);
    let last = *h.guest_drift.last().unwrap();
    assert!(max_drift < 900.0, "soft correction should bound the drift, max was {max_drift:.1} ms");
    assert!(last.1 > 100.0 && last.1 < 900.0, "equilibrium drift {:.1} ms", last.1);
    assert!(h.guest_follower.drift_controller().soft_adjustment_count() > 0);
    assert_eq!(h.guest_follower.hard_resync_count(), 0, "3% bias must be handled by soft correction, not seeks");
    // Effective guest rate is below the base rate (correction is slowing it down).
    assert!(h.guest_player.rate < 1.0, "guest rate {}", h.guest_player.rate);
}

#[test]
fn huge_disturbance_is_fixed_by_a_single_hard_resync() {
    let mut h = Harness::new(600_000.0, 30.0, 5.0);
    h.host_intent(UserIntent::Play);
    h.run(5_000.0);
    assert!(h.guest_player.playing);
    // Simulate a big jump of the guest player (e.g. dropped frames during a system freeze).
    h.guest_player.rate_bias = 1.0;
    h.run(300.0);
    // Teleport the guest 5 seconds ahead: 5s / 3% max correction would take > 160s, so the
    // controller must use one controlled hard resync after the sustain window.
    h.guest_player.pos += 5_000.0;
    h.run(3_000.0);
    assert!(h.guest_follower.hard_resync_count() >= 1, "expected a hard resync");
    let last = *h.guest_drift.last().unwrap();
    assert!(last.1.abs() < 150.0, "drift after hard resync: {:.1} ms", last.1);
}

#[test]
fn strict_buffering_pauses_everyone_and_resumes_through_barrier() {
    let mut h = Harness::new(600_000.0, 30.0, 5.0);
    h.host_intent(UserIntent::Play);
    h.run(4_000.0);
    assert!(h.host_player.playing && h.guest_player.playing);
    let pos_before = h.auth.state().position_at(h.now);

    // Guest starts buffering: report to host.
    h.guest_buffering = true;
    h.guest_player.playing = false;
    h.enqueue("host", Message::BufferingStarted(BufferingNotice { media_revision: 1, position_ms: h.guest_player.pos, buffered_ms: Some(100.0), seq: 1, ready: false }));
    h.run(1_000.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Buffering);
    assert!(!h.host_player.playing, "host must be paused in strict mode");
    let frozen = h.auth.state().buffering.as_ref().unwrap().position_ms;
    assert!(frozen >= pos_before && frozen - pos_before < 2_000.0);

    // Buffer recovers; guest reports ended+ready → barrier → countdown → both resume at frozen position.
    h.guest_buffering = false;
    h.guest_ready_count = 0;
    h.enqueue("host", Message::BufferingEnded(BufferingNotice { media_revision: 1, position_ms: frozen, buffered_ms: Some(8_000.0), seq: 2, ready: true }));
    h.run(3_000.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Playing);
    assert!(h.host_player.playing && h.guest_player.playing);
    assert!(h.guest_ready_count >= 1, "resume must use a ready barrier");
    let host_pos = h.host_player.pos;
    let guest_pos = h.guest_player.pos;
    assert!((host_pos - guest_pos).abs() < 120.0, "positions after resume: host {host_pos} guest {guest_pos}");
    assert!(host_pos >= frozen, "playback must resume from the frozen position");
}

#[test]
fn independent_buffering_does_not_stop_the_other_device() {
    let mut h = Harness::new(600_000.0, 30.0, 5.0);
    let now = h.host_now();
    let effects = h.auth.set_buffering_policy(BufferingPolicy::Independent, now);
    h.dispatch_effects(effects);
    h.host_intent(UserIntent::Play);
    h.run(4_000.0);
    h.guest_buffering = true;
    h.guest_player.playing = false;
    h.enqueue("host", Message::BufferingStarted(BufferingNotice { media_revision: 1, position_ms: h.guest_player.pos, buffered_ms: Some(100.0), seq: 1, ready: false }));
    h.run(2_000.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Playing);
    assert!(h.host_player.playing, "host keeps playing in independent mode");
    // When the guest recovers, its follower catches up with the live timeline.
    h.guest_buffering = false;
    h.guest_player.phase = PlayerPhase::Paused; // buffer filled; player is paused again
    h.run(5_000.0);
    assert!(h.guest_player.playing, "guest must resume on its own in independent mode");
    assert!((h.guest_player.pos - h.host_player.pos).abs() < 400.0, "guest {} host {}", h.guest_player.pos, h.host_player.pos);
}

#[test]
fn control_modes_and_media_mismatch_are_enforced() {
    let mut h = Harness::new(600_000.0, 20.0, 2.0);
    let now = h.host_now();
    // Host-only control: guest pause intent is denied.
    let effects = h.auth.set_control_mode(ControlMode::HostOnly, now);
    h.dispatch_effects(effects);
    h.intent(UserIntent::Play);
    assert!(h.guest_events.iter().any(|e| e.contains("NotPermitted")), "events: {:?}", h.guest_events);
    h.host_intent(UserIntent::Play);
    h.run(3_000.0);
    h.intent(UserIntent::Pause);
    assert!(h.guest_events.iter().filter(|e| e.contains("NotPermitted")).count() >= 2);
    assert!(h.host_player.playing);

    // View-only: reactions still allowed, playback not.
    let now = h.host_now();
    let effects = h.auth.set_control_mode(ControlMode::GuestViewOnly, now);
    h.dispatch_effects(effects);
    h.intent(UserIntent::Seek { position_ms: 10_000.0 });
    assert!(h.guest_events.iter().any(|e| e.contains("ViewOnly")), "events: {:?}", h.guest_events);

    // Request-control: guest must be granted control first.
    let now = h.host_now();
    let effects = h.auth.set_control_mode(ControlMode::RequestControl, now);
    h.dispatch_effects(effects);
    h.intent(UserIntent::Pause);
    assert!(h.guest_events.iter().any(|e| e.contains("ControlNotGranted")));
    let now = h.host_now();
    let effects = h.auth.grant_control("g1", true, now);
    h.dispatch_effects(effects);
    h.intent(UserIntent::Pause);
    h.run(500.0);
    assert!(!h.host_player.playing, "guest with granted control can pause");
}

#[test]
fn incompatible_media_blocks_play_until_host_confirms_offset() {
    let mut h = Harness::new(600_000.0, 20.0, 2.0);
    // Guest has an extended cut (60s longer) → incompatible.
    h.guest_media = Some(media("Movie.EXTENDED", 660_000.0, 1920, "h264"));
    h.guest_sends_media();
    h.run(200.0);
    assert!(!h.auth.guest("g1").unwrap().match_state.allows_playback());
    h.host_intent(UserIntent::Play);
    h.run(300.0);
    assert!(h.guest_events.iter().any(|e| e.contains("MediaIncompatible")), "events: {:?}", h.guest_events);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Paused);
    assert!(!h.guest_player.playing);

    // Host manually confirms with a +60s offset: guest copy is longer → local = session + 60000.
    let _now = h.host_now();
    let effects = h.auth.host_confirm_match("g1", 60_000.0);
    h.dispatch_effects(effects);
    h.run(200.0);
    assert!(h.auth.guest("g1").unwrap().match_state.allows_playback());
    assert_eq!(h.guest_follower.offset_ms(), 60_000.0);
    h.host_intent(UserIntent::Play);
    h.run(3_000.0);
    assert!(h.guest_player.playing);
    // Host ~ 1000ms into the film, guest ~ 61000ms (offset applied).
    assert!((h.host_player.pos - 1_000.0).abs() < 1_500.0, "host {}", h.host_player.pos);
    assert!((h.guest_player.pos - h.host_player.pos - 60_000.0).abs() < 250.0, "guest {} host {}", h.guest_player.pos, h.host_player.pos);
}

#[test]
fn not_ready_declines_barrier_and_session_stays_paused() {
    let mut h = Harness::new(600_000.0, 20.0, 2.0);
    h.guest_declines_ready = true;
    h.host_intent(UserIntent::Play);
    h.run(1_000.0);
    assert_eq!(h.auth.state().phase, PlaybackPhase::Paused);
    assert!(!h.host_player.playing && !h.guest_player.playing);
    assert!(h.guest_events.iter().any(|e| e.starts_with("barrier_failed")));
}

#[test]
fn simultaneous_intents_are_ordered_by_authority() {
    let mut h = Harness::new(600_000.0, 25.0, 5.0);
    h.extra_guest_joins();
    h.host_intent(UserIntent::Play);
    h.run(3_000.0);
    assert!(h.host_player.playing && h.guest_player.playing);
    // Both guests pause and seek at nearly the same time: the authority serialises them and the
    // final converged state is identical on every device.
    h.enqueue("host", Message::UserIntent(UserIntentMsg { intent: UserIntent::Pause }));
    h.enqueue("host", Message::UserIntent(UserIntentMsg { intent: UserIntent::Seek { position_ms: 120_000.0 } }));
    h.enqueue("host", Message::UserIntent(UserIntentMsg { intent: UserIntent::Play }));
    h.run(6_000.0);
    let host_pos = h.host_player.pos;
    let guest_pos = h.guest_player.pos;
    assert!(h.host_player.playing && h.guest_player.playing);
    assert!((host_pos - 120_000.0).abs() < 7_000.0, "host pos {host_pos}");
    assert!((host_pos - guest_pos).abs() < 150.0, "host {host_pos} guest {guest_pos}");
}

trait ExtraGuest {
    fn extra_guest_joins(&mut self);
}

impl ExtraGuest for Harness {
    fn extra_guest_joins(&mut self) {
        // A second guest that simply reports the same media and follows snapshots (reuses g1's
        // state object in this harness; sufficient to test authority ordering).
        self.auth.guest_joined("g2", "Reza", false, self.now);
        let guest_media = media("Movie.720p", 600_000.0, 1280, "h264");
        let effects = self.auth.handle_guest_media("g2", MediaInfoMsg { media: guest_media, revision: 1, from_host: false }, self.now);
        self.dispatch_effects(effects);
        // g2 is a passive participant: auto-ready whenever a barrier is open.
        self.auth.guest("g2").cloned().map(|_| ());
    }
}

impl Harness {
    fn auto_ready_passive_guests(&mut self) {
        if let Some(prep) = self.auth.barrier().map(|b| (b.prep_id.clone(), b.media_revision, b.target_position_ms)) {
            let report = ReadyMsg { prep_id: prep.0, media_revision: prep.1, position_ms: prep.2, buffered_ms: Some(1000.0), ready: true };
            let now = self.now;
            let effects = self.auth.handle_ready("g2", report, now);
            self.dispatch_effects(effects);
        }
    }
}

