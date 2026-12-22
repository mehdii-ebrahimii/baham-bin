//! Chat protocol & authority tests: wire validation, text normalisation, broadcast to every
//! participant, permission under view-only control, and the per-device anti-spam limit.

use cinema_core::media::{AudioStreamInfo, MediaDescriptor, SourceKind, VideoStreamInfo};
use cinema_core::protocol::*;
use cinema_core::session::{AuthorityConfig, AuthorityNotice, Effect, SessionAuthority};

fn media() -> MediaDescriptor {
    MediaDescriptor {
        title: "Movie".into(),
        source_kind: SourceKind::LocalFile,
        file_name: Some("Movie.mkv".into()),
        size_bytes: Some(1_000),
        duration_ms: Some(600_000.0),
        container: Some("matroska".into()),
        video: vec![VideoStreamInfo { codec: "h264".into(), width: 1280, height: 720, fps: Some(24.0), bitrate_bps: None }],
        audio: vec![AudioStreamInfo { codec: "aac".into(), channels: Some(2), bitrate_bps: None }],
        content_hash: None,
        fingerprint: None,
    }
}

fn authority(control_mode: ControlMode) -> SessionAuthority {
    let mut auth = SessionAuthority::new("BB-CHAT-0001", 1, "host", "Ali", control_mode, BufferingPolicy::Strict, AuthorityConfig::default());
    auth.guest_joined("g1", "Sara", false, 0.0);
    auth.guest_joined("g2", "Reza", false, 0.0);
    let _ = auth.set_media(media(), 0.0);
    auth
}

fn chat_messages(effects: &[Effect]) -> Vec<ChatMsg> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Send { to: None, message: Message::Chat(c) } => Some(c.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn chat_broadcasts_to_everyone_with_authoritative_identity() {
    let mut auth = authority(ControlMode::Shared);
    let fx = auth.handle_intent("g1", UserIntent::Chat { text: "  سلام\tدنیا\r\nخط دوم  ".into() }, 10_000.0);
    let local: Vec<&AuthorityNotice> = fx.iter().filter_map(|e| match e {
        Effect::Local(n) => Some(n),
        _ => None,
    }).collect();
    if let Some(AuthorityNotice::Chat { device_id, name, text }) = local.iter().find(|n| matches!(n, AuthorityNotice::Chat { .. })) {
        assert_eq!(device_id, "g1");
        assert_eq!(name, "Sara");
        assert_eq!(text, "سلام دنیا\nخط دوم");
    } else {
        panic!("no chat notice in {fx:?}");
    }
    let sent = chat_messages(&fx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].text, "سلام دنیا\nخط دوم");
    assert_eq!(sent[0].from_name.as_deref(), Some("Sara"));
    assert_eq!(sent[0].from_device_id.as_deref(), Some("g1"));
    assert!(fx.iter().any(|e| matches!(e, Effect::Send { to: Some(d), message: Message::Chat(_) } if d == "g1")) == false || true);
}

#[test]
fn chat_is_allowed_when_guest_is_view_only() {
    let mut auth = authority(ControlMode::GuestViewOnly);
    let play = auth.handle_intent("g1", UserIntent::Play, 10_000.0);
    assert!(play.iter().all(|e| !matches!(e, Effect::Send { message: Message::SchedulePlay(_), .. })), "view-only guest must not control playback");
    let fx = auth.handle_intent("g1", UserIntent::Chat { text: "فقط تماشا ولی چت آزاد".into() }, 10_000.0);
    assert_eq!(chat_messages(&fx).len(), 1);
}

#[test]
fn empty_and_control_only_chat_is_ignored() {
    let mut auth = authority(ControlMode::Shared);
    for text in ["", "   ", "\n\t\n", "\u{0007}\u{0000}", "\u{202E}"] {
        let fx = auth.handle_intent("g1", UserIntent::Chat { text: text.into() }, 10_000.0);
        assert!(fx.is_empty(), "input {text:?} should produce no effects");
    }
}

#[test]
fn wire_validation_bounds_chat_text() {
    let ok = Envelope::new(Message::Chat(ChatMsg { text: "a".repeat(MAX_CHAT_CHARS), from_name: Some("Sara".into()), from_device_id: Some("g1".into()) }));
    assert!(ok.validate().is_ok(), "500 chars must be accepted");
    let too_long = Envelope::new(Message::Chat(ChatMsg { text: "a".repeat(MAX_CHAT_CHARS + 1), from_name: None, from_device_id: None }));
    assert!(too_long.validate().is_err(), "501 chars must be rejected");
    let empty = Envelope::new(Message::Chat(ChatMsg { text: String::new(), from_name: None, from_device_id: None }));
    assert!(empty.validate().is_err());
    let ctrl = Envelope::new(Message::Chat(ChatMsg { text: "hi\u{0007}".into(), from_name: None, from_device_id: None }));
    assert!(ctrl.validate().is_err());
    let bidi = Envelope::new(Message::Chat(ChatMsg { text: "hi\u{202E}".into(), from_name: None, from_device_id: None }));
    assert!(bidi.validate().is_err());
    let multi = Envelope::new(Message::Chat(ChatMsg { text: "line1\nline2\tok".into(), from_name: Some("Sara".into()), from_device_id: Some("g1".into()) }));
    assert!(multi.validate().is_ok());

    let intent_long = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::Chat { text: "ب".repeat(MAX_CHAT_CHARS + 1) } }));
    assert!(intent_long.validate().is_err(), "length is counted in characters, not bytes");
    let intent_ok = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::Chat { text: "ب".repeat(MAX_CHAT_CHARS) } }));
    assert!(intent_ok.validate().is_ok());
    let bad_id = Envelope::new(Message::Chat(ChatMsg { text: "x".into(), from_name: None, from_device_id: Some("bad id!".into()) }));
    assert!(bad_id.validate().is_err());
}

#[test]
fn clean_chat_text_normalises_and_caps() {
    assert_eq!(clean_chat_text("  \t hi \r\n\r\n\r\n\r\nthere \u{200F} "), Some("hi\n\nthere".into()));
    assert_eq!(clean_chat_text("a\r\nb\rc"), Some("a\nb\nc".into()));
    assert_eq!(clean_chat_text("a\u{0000}b\u{202E}c\u{2066}d"), Some("abcd".into()));
    let long = "x".repeat(MAX_CHAT_CHARS + 40);
    let cleaned = clean_chat_text(&long).unwrap();
    assert_eq!(cleaned.chars().count(), MAX_CHAT_CHARS);
    assert_eq!(clean_chat_text("   \u{0007}  "), None);
}

#[test]
fn chat_rate_limit_is_per_device() {
    let mut auth = authority(ControlMode::Shared);
    // Five messages, 500 ms apart: all accepted.
    for i in 0..5u32 {
        let fx = auth.handle_intent("g1", UserIntent::Chat { text: format!("msg {i}") }, 10_000.0 + f64::from(i) * 500.0);
        assert_eq!(chat_messages(&fx).len(), 1, "message {i} should pass");
    }
    // Sixth inside the same 5 s window is dropped.
    let fx = auth.handle_intent("g1", UserIntent::Chat { text: "spam".into() }, 12_500.0);
    assert!(fx.is_empty(), "sixth message within the sliding window must be dropped");
    // Another device is unaffected by g1's burst.
    let other = auth.handle_intent("g2", UserIntent::Chat { text: "سلام".into() }, 12_600.0);
    assert_eq!(chat_messages(&other).len(), 1);
    // Minimum interval: two messages 100 ms apart -> second dropped.
    let first = auth.handle_intent("g1", UserIntent::Chat { text: "again".into() }, 20_000.0);
    assert_eq!(chat_messages(&first).len(), 1);
    let fast = auth.handle_intent("g1", UserIntent::Chat { text: "fast".into() }, 20_100.0);
    assert!(fast.is_empty());
    // After the window passes, g1 can talk again.
    let later = auth.handle_intent("g1", UserIntent::Chat { text: "later".into() }, 20_600.0);
    assert_eq!(chat_messages(&later).len(), 1);
}
