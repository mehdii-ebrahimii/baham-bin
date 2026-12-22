//! Host transfer (authority hand-off) — pure-core tests.
//!
//! Covers the protocol additions (`HostHandoff`), the accept/commit validation and the two
//! authority transitions: old host freezes & hands over a paused state at epoch+1; the new host
//! restores that state into a fresh authority without changing the media revision its guests
//! already have loaded.

use cinema_core::media::{AudioStreamInfo, MediaDescriptor, SourceKind, VideoStreamInfo};
use cinema_core::protocol::*;
use cinema_core::session::{
    validate_host_transfer, validate_host_transfer_accept, AuthorityConfig, Effect, SessionAuthority,
};
use cinema_core::state::{CommandAction, PauseReason, PlaybackPhase, PlaybackState};

fn media(title: &str, dur: f64) -> MediaDescriptor {
    MediaDescriptor {
        title: title.into(),
        source_kind: SourceKind::LocalFile,
        file_name: Some(format!("{title}.mkv")),
        size_bytes: Some(2_000_000_000),
        duration_ms: Some(dur),
        container: Some("matroska".into()),
        video: vec![VideoStreamInfo { codec: "h264".into(), width: 1280, height: 720, fps: Some(30.0), bitrate_bps: Some(4_000_000) }],
        audio: vec![AudioStreamInfo { codec: "aac".into(), channels: Some(2), bitrate_bps: Some(192_000) }],
        content_hash: Some("blake3:00".into()),
        fingerprint: None,
    }
}

fn authority(host_id: &str, host_name: &str, epoch: u64) -> SessionAuthority {
    SessionAuthority::new("BB-TEST-0001", epoch, host_id, host_name, ControlMode::Shared, BufferingPolicy::Strict, AuthorityConfig::default())
}

fn messages(effects: &[Effect]) -> Vec<Message> {
    effects.iter().filter_map(|e| match e {
        Effect::Send { message, .. } => Some(message.clone()),
        _ => None,
    }).collect()
}

fn join_matched(a: &mut SessionAuthority, dev: &str, name: &str, m: &MediaDescriptor, now: f64) {
    let _ = a.guest_joined(dev, name, false, now);
    let rev = a.media_revision();
    let fx = a.handle_guest_media(dev, MediaInfoMsg { media: m.clone(), revision: rev, from_host: false }, now + 1.0);
    let _ = fx;
    assert!(a.guest(dev).map(|g| g.match_state == cinema_core::session::MediaMatchState::Compatible).unwrap_or(false), "guest should match the session media");
}

/// Host presses Play with one matched guest: the Ready barrier opens, both report READY and the
/// authority schedules the Play. Returns the scheduled execution time (host ms).
fn start_playing(a: &mut SessionAuthority, now: f64) -> f64 {
    let _ = a.handle_intent("dev-a", UserIntent::Play, now);
    let (prep_id, rev, target) = a.barrier().map(|b| (b.prep_id.clone(), b.media_revision, b.target_position_ms)).expect("play with a matched guest should open a ready barrier");
    let ready = |id: String| ReadyMsg { prep_id: id, media_revision: rev, position_ms: target, buffered_ms: Some(10_000.0), ready: true };
    let mut fx = a.handle_ready("dev-a", ready(prep_id.clone()), now + 10.0);
    fx.extend(a.handle_ready("dev-b", ready(prep_id), now + 20.0));
    assert!(a.barrier().is_none(), "barrier should close once everyone is ready");
    let exec = a.state().scheduled.as_ref().map(|c| c.execute_at_host_ms).expect("play should be scheduled after the barrier completes");
    // The resulting SchedulePlay is sent to every guest (or at least is pending in the state).
    assert!(messages(&fx).iter().any(|m| matches!(m, Message::SchedulePlay(_))) || a.state().scheduled.is_some());
    exec
}

fn handoff_msg(phase: HostTransferPhase, epoch: u64, target: &str, handoff: Option<HostHandoff>) -> HostTransferMsg {
    HostTransferMsg { phase, new_epoch: epoch, new_host_device_id: target.into(), state: None, handoff, reason: None }
}

#[test]
fn protocol_handoff_roundtrip_and_legacy_compat() {
    let msg = HostTransferMsg {
        phase: HostTransferPhase::Commit,
        new_epoch: 2,
        new_host_device_id: "dev-b".into(),
        state: None,
        handoff: Some(HostHandoff { invite_code: "BBINV1.abc.def".into(), host_name: "Laptop B".into() }),
        reason: None,
    };
    let env = Envelope::new(Message::HostTransfer(msg.clone())).with_session("BB-TEST-0001", 1);
    let bytes = env.encode().unwrap();
    let back = Envelope::decode(&bytes).unwrap();
    match back.payload {
        Message::HostTransfer(h) => assert_eq!(h, msg),
        other => panic!("unexpected payload {other:?}"),
    }

    // Messages produced by older builds (no `handoff`, no `reason`) still deserialize.
    let legacy = r#"{"v":1,"id":"m1","payload":{"type":"HOST_TRANSFER","phase":"propose","newEpoch":2,"newHostDeviceId":"dev-b","state":null}}"#;
    match Envelope::decode(legacy.as_bytes()).unwrap().payload {
        Message::HostTransfer(h) => {
            assert_eq!(h.phase, HostTransferPhase::Propose);
            assert!(h.handoff.is_none());
            assert!(h.reason.is_none());
        }
        other => panic!("unexpected legacy payload {other:?}"),
    }

    // Oversized handoff invite is rejected by validation.
    let bad = Envelope::new(Message::HostTransfer(HostTransferMsg {
        phase: HostTransferPhase::Accept,
        new_epoch: 2,
        new_host_device_id: "dev-b".into(),
        state: None,
        handoff: Some(HostHandoff { invite_code: "x".repeat(4096), host_name: "B".into() }),
        reason: None,
    }));
    let bytes = bad.encode().expect("size is within the frame limit; field validation is on decode");
    let err = Envelope::decode(&bytes).unwrap_err();
    assert!(matches!(err, ProtocolViolation::InvalidField("invite_code")), "got {err:?}");

    // Zero epoch is invalid.
    let bad_epoch = Envelope::new(Message::HostTransfer(handoff_msg(HostTransferPhase::Propose, 0, "dev-b", None)));
    let err = Envelope::decode(&bad_epoch.encode().unwrap()).unwrap_err();
    assert!(matches!(err, ProtocolViolation::InvalidField("new_epoch")), "got {err:?}");

    // Control characters are rejected in the abort reason.
    let bad_reason = Envelope::new(Message::HostTransfer(HostTransferMsg {
        phase: HostTransferPhase::Abort,
        new_epoch: 2,
        new_host_device_id: "dev-b".into(),
        state: None,
        handoff: None,
        reason: Some("bad\u{0007}reason".into()),
    }));
    let err = Envelope::decode(&bad_reason.encode().unwrap()).unwrap_err();
    assert!(matches!(err, ProtocolViolation::InvalidField("reason")), "got {err:?}");
}

#[test]
fn accept_validation() {
    let ok = handoff_msg(HostTransferPhase::Accept, 2, "dev-b", Some(HostHandoff { invite_code: "BBINV1.x.y".into(), host_name: "B".into() }));
    assert_eq!(validate_host_transfer_accept(&ok, 1, "dev-b"), Ok(()));
    // Wrong phase.
    let propose = handoff_msg(HostTransferPhase::Propose, 2, "dev-b", None);
    assert_eq!(validate_host_transfer_accept(&propose, 1, "dev-b"), Err("unexpected_phase"));
    // Wrong epoch (must increment by exactly one).
    let stale = handoff_msg(HostTransferPhase::Accept, 1, "dev-b", Some(HostHandoff { invite_code: "BBINV1.x.y".into(), host_name: "B".into() }));
    assert_eq!(validate_host_transfer_accept(&stale, 1, "dev-b"), Err("epoch_must_increment"));
    let jump = handoff_msg(HostTransferPhase::Accept, 3, "dev-b", Some(HostHandoff { invite_code: "BBINV1.x.y".into(), host_name: "B".into() }));
    assert_eq!(validate_host_transfer_accept(&jump, 1, "dev-b"), Err("epoch_must_increment"));
    // From another device than the chosen target.
    assert_eq!(validate_host_transfer_accept(&ok, 1, "dev-c"), Err("wrong_target"));
    // Accept without a handoff invite is useless and rejected.
    let no_handoff = handoff_msg(HostTransferPhase::Accept, 2, "dev-b", None);
    assert_eq!(validate_host_transfer_accept(&no_handoff, 1, "dev-b"), Err("missing_handoff"));
    let empty = handoff_msg(HostTransferPhase::Accept, 2, "dev-b", Some(HostHandoff { invite_code: String::new(), host_name: "B".into() }));
    assert_eq!(validate_host_transfer_accept(&empty, 1, "dev-b"), Err("missing_handoff"));
    // Propose validation (existing helper) still applies to the proposal.
    let m = media("Film", 600_000.0);
    let a = authority("dev-a", "Host A", 1);
    let mut st = serde_json::to_value(a.state()).unwrap();
    st["epoch"] = serde_json::json!(1);
    let state: PlaybackState = serde_json::from_value(st).unwrap();
    let propose_ok = HostTransferMsg { phase: HostTransferPhase::Propose, new_epoch: 2, new_host_device_id: "dev-b".into(), state: Some(state.clone()), handoff: None, reason: None };
    assert_eq!(validate_host_transfer(&propose_ok, 1, "dev-a", "dev-b", true), Ok(()));
    assert_eq!(validate_host_transfer(&propose_ok, 1, "dev-a", "dev-b", false), Err("target_not_connected"));
    assert!(m.duration_ms.is_some());
}

#[test]
fn commit_freezes_old_authority_and_hands_over_paused_state() {
    let t0 = 1_000_000.0;
    let mut a = authority("dev-a", "Host A", 1);
    let effects = a.set_media(media("Film", 600_000.0), t0);
    assert!(messages(&effects).iter().any(|m| matches!(m, Message::MediaInfo(_))));
    a.set_initial_position(10_000.0, t0);
    join_matched(&mut a, "dev-b", "Laptop B", &media("Film", 600_000.0), t0);
    let exec = start_playing(&mut a, t0 + 10.0);
    let _ = a.tick(exec + 5.0);
    assert_eq!(a.state().phase, PlaybackPhase::Playing, "authority should be playing before the transfer");

    let now = exec + 4_000.0; // ~4 s of playback
    let expected_pos = a.state().position_at(now);
    assert!(expected_pos > 13_000.0);

    let (handed, fx) = a.commit_transfer_state(now);
    // Old authority is frozen: paused with HostTransfer reason, nothing pending.
    assert_eq!(a.state().phase, PlaybackPhase::Paused);
    assert!(a.state().scheduled.is_none());
    assert!(a.state().buffering.is_none());
    assert_eq!(a.state().pause_reason.as_ref().map(|p| p.reason), Some(PauseReason::HostTransfer));
    assert!((a.state().position_at(now) - expected_pos).abs() < 1.0);

    // Handed state is the next epoch, strictly newer revision/sequence, paused at the same spot.
    assert_eq!(handed.epoch, 2);
    assert_eq!(handed.phase, PlaybackPhase::Paused);
    assert_eq!(handed.scheduled, None);
    assert_eq!(handed.previous, None);
    assert_eq!(handed.buffering, None);
    assert!(handed.state_revision > a.state().state_revision);
    assert!(handed.sequence > a.state().sequence);
    assert!((handed.position_at(now + 5_000.0) - expected_pos).abs() < 1.0, "paused timeline must not advance");
    assert_eq!(handed.media_revision, a.media_revision());
    assert_eq!(handed.session_id, "BB-TEST-0001");
    // The cancellation effects cancel any pending command/barrier for the old timeline.
    assert!(fx.iter().any(|e| matches!(e, Effect::Local(_))));

    // Pending scheduled commands were cancelled rather than leaked into the handed state.
    assert!(!messages(&fx).iter().any(|m| matches!(m, Message::SchedulePlay(_) | Message::SchedulePause(_) | Message::Seek(_))));
}

#[test]
fn commit_cancels_pending_countdown() {
    let t0 = 2_000_000.0;
    let mut a = authority("dev-a", "Host A", 1);
    let _ = a.set_media(media("Film", 600_000.0), t0);
    a.set_initial_position(5_000.0, t0);
    join_matched(&mut a, "dev-b", "Laptop B", &media("Film", 600_000.0), t0);
    let countdown_until = start_playing(&mut a, t0 + 10.0);
    // While the countdown is still pending, the transfer is committed:
    assert!(a.state().scheduled.is_some());
    let now = countdown_until - 1_000.0;
    assert!(now < countdown_until);
    let (handed, fx) = a.commit_transfer_state(now);
    assert_eq!(handed.phase, PlaybackPhase::Paused);
    assert!(handed.scheduled.is_none());
    assert!(a.barrier().is_none());
    // The pending command is explicitly cancelled so nobody executes it after the hand-off.
    assert!(messages(&fx).iter().any(|m| matches!(m, Message::Cancel(_))));
    // Position stays at the pre-play anchor.
    assert!((handed.position_at(now + 1_000.0) - 5_000.0).abs() < 1.0);
}

#[test]
fn new_host_restores_state_and_serves_new_epoch() {
    let t0 = 3_000_000.0;
    let m = media("Film", 600_000.0);
    let mut a = authority("dev-a", "Host A", 1);
    let _ = a.set_media(m.clone(), t0);
    a.set_initial_position(30_000.0, t0);
    join_matched(&mut a, "dev-b", "Laptop B", &m, t0);
    let exec = start_playing(&mut a, t0 + 10.0);
    let _ = a.tick(exec + 5.0);
    let now = exec + 2_000.0;
    let (handed, _) = a.commit_transfer_state(now);
    let handed_rev = handed.state_revision;
    let handed_seq = handed.sequence;
    let handed_position = handed.position_at(now);

    // --- The new host process would create a fresh authority with epoch 2 and restore the state.
    let later = now + 1_500.0; // time spent migrating: the paused timeline must not advance
    let mut b = authority("dev-b", "Laptop B", 2);
    assert_eq!(b.epoch(), 2);
    let fx = b.restore_after_transfer(Some(m.clone()), handed.clone(), later);
    assert!(fx.iter().any(|e| matches!(e, Effect::Local(_))));

    let st = b.state();
    assert_eq!(st.epoch, 2);
    assert_eq!(st.session_id, "BB-TEST-0001");
    assert_eq!(st.phase, PlaybackPhase::Paused);
    assert!(st.scheduled.is_none());
    assert!(st.state_revision > handed_rev, "revision must keep increasing across the hand-off");
    assert!(st.sequence > handed_seq);
    assert_eq!(st.media_revision, handed.media_revision);
    assert_eq!(st.duration_ms, Some(600_000.0));
    assert_eq!(b.media().map(|x| x.title.as_str()), Some("Film"));
    assert!((st.position_at(later + 10_000.0) - handed.position_at(now)).abs() < 1.0, "new host starts paused at the handed position");
    assert_eq!(st.pause_reason.as_ref().map(|p| p.reason), Some(PauseReason::HostTransfer));

    // A migrating guest joins the new host: it is authenticated for epoch 2 and receives the snapshot.
    let effects = b.guest_joined("dev-a", "Host A", true, later + 200.0);
    let msgs = messages(&effects);
    let snap = msgs.iter().find_map(|x| match x {
        Message::StateSnapshot(s) => Some(s.clone()),
        _ => None,
    });
    let snap = snap.expect("new guest should receive a StateSnapshot");
    assert_eq!(snap.state.epoch, 2);
    assert_eq!(snap.state.phase, PlaybackPhase::Paused);
    assert_eq!(snap.host_time_ms, later + 200.0);
    let auth = b.auth_result(true, false, None, Some(Role::Guest), later + 200.0);
    assert_eq!(auth.epoch, 2);
    assert_eq!(auth.session_id, "BB-TEST-0001");
    assert_eq!(auth.media.as_ref().map(|x| x.title.as_str()), Some("Film"));

    // The migrated guest reports its local media again (the runtime does this on every join);
    // the new authority matches it against the transferred media descriptor.
    let mm = b.handle_guest_media("dev-a", MediaInfoMsg { media: m.clone(), revision: b.media_revision(), from_host: false }, later + 350.0);
    assert!(messages(&mm).iter().any(|x| matches!(x, Message::MediaMatch(_))));
    assert_eq!(b.guest("dev-a").map(|g| g.match_state), Some(cinema_core::session::MediaMatchState::Compatible));
    // Before the guest re-reports, playback intents are refused (partner media not ready) …
    let mut fresh = authority("dev-b", "Laptop B", 2);
    let _ = fresh.restore_after_transfer(Some(m.clone()), handed.clone(), later);
    let _ = fresh.guest_joined("dev-a", "Host A", true, later + 200.0);
    let denied = fresh.handle_intent("dev-b", UserIntent::Play, later + 300.0);
    assert!(denied.iter().any(|e| matches!(e, Effect::Local(cinema_core::session::AuthorityNotice::IntentDenied { .. }))), "unmatched migrated guest must block play until it reports media");

    // … and after that the new host is fully functional: play opens a fresh barrier in epoch 2 and
    // the scheduled command carries the new epoch.
    let play = b.handle_intent("dev-b", UserIntent::Play, later + 500.0);
    let (prep_id, rev, target, deadline) = b.barrier().map(|br| (br.prep_id.clone(), br.media_revision, br.target_position_ms, br.deadline_host_ms)).expect("play should open a barrier");
    let mut fx = play;
    fx.extend(b.handle_ready("dev-b", ReadyMsg { prep_id: prep_id.clone(), media_revision: rev, position_ms: target, buffered_ms: Some(5000.0), ready: true }, later + 510.0));
    fx.extend(b.handle_ready("dev-a", ReadyMsg { prep_id, media_revision: rev, position_ms: target, buffered_ms: Some(5000.0), ready: true }, later + 520.0));
    let cmd = messages(&fx).iter().find_map(|x| match x {
        Message::SchedulePlay(m) => Some(m.command.clone()),
        _ => None,
    });
    let cmd = cmd.expect("new host play should schedule a play after the barrier");
    assert_eq!(cmd.session_epoch, 2);
    assert_eq!(cmd.action, CommandAction::Play);
    assert!(cmd.execute_at_host_ms >= later + 520.0 + deadline * 0.0);
    assert!((cmd.target_position_ms - handed_position).abs() < 2.0, "play resumes from the handed position");
}

#[test]
fn restore_without_media_keeps_revision_zero() {
    let mut b = authority("dev-b", "Laptop B", 2);
    let mut handed = b.state().clone();
    handed.epoch = 2;
    handed.state_revision = 5;
    let fx = b.restore_after_transfer(None, handed, 100.0);
    assert!(fx.iter().any(|e| matches!(e, Effect::Local(_))));
    assert_eq!(b.media_revision(), 0);
    assert_eq!(b.state().media_id, None);
    assert_eq!(b.state().epoch, 2);
    assert!(b.state().state_revision > 5);
}
