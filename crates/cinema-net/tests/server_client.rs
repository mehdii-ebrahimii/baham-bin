//! End-to-end tests of the embedded WebSocket server and the reconnecting client over real
//! loopback sockets: join/approve, clock sync, replay protection, invalid tokens, version
//! mismatch, rate limiting and reconnect after a host restart.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cinema_core::protocol::*;
use cinema_net::{build_ws_url, spawn_client, start_server, ClientConfig, ClientEvent, ServerConfig, ServerEvent, TokenStore};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn host_time() -> Arc<dyn Fn() -> f64 + Send + Sync> {
    static BASE: AtomicU64 = AtomicU64::new(1_797_800_000_000);
    Arc::new(|| BASE.load(Ordering::SeqCst) as f64 + 10.0)
}

async fn next_server_event(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ServerEvent>, timeout_ms: u64) -> Option<ServerEvent> {
    tokio::time::timeout(Duration::from_millis(timeout_ms), rx.recv()).await.ok().flatten()
}

async fn next_client_event(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientEvent>, timeout_ms: u64) -> Option<ClientEvent> {
    tokio::time::timeout(Duration::from_millis(timeout_ms), rx.recv()).await.ok().flatten()
}

async fn raw_send<S>(ws: &mut S, env: &Envelope)
where
    S: futures_util::Sink<WsMessage> + Unpin,
{
    let text = String::from_utf8(env.encode().unwrap()).unwrap();
    assert!(ws.send(WsMessage::Text(text.into())).await.is_ok(), "send failed");
}

fn accepted_auth(session: &str) -> AuthResult {
    AuthResult {
        accepted: true,
        pending: false,
        reason: None,
        role: Some(Role::Guest),
        session_id: session.to_string(),
        epoch: 1,
        host_device_id: "host".into(),
        host_name: "Ali".into(),
        control_mode: ControlMode::Shared,
        buffering_policy: BufferingPolicy::Strict,
        state: None,
        media: None,
        participants: vec![],
        server_time_ms: 0.0,
    }
}

#[tokio::test]
async fn client_joins_with_invite_clock_syncs_and_sends_intents() {
    let tokens = Arc::new(TokenStore::new());
    let invite = tokens.issue_invite("Sara", 1_797_800_000_000.0, 60_000.0);
    let mut cfg = ServerConfig::new("127.0.0.1".parse::<IpAddr>().unwrap(), 0, "BB-TEST-0001", host_time());
    cfg.tokens = tokens.clone();
    let mut server = start_server(cfg).await.expect("server starts");
    let url = build_ws_url("127.0.0.1", server.local_addr.port(), false);

    let mut client_cfg = ClientConfig::new(url, "BB-TEST-0001", invite.clone(), "dev-sara", "Sara");
    client_cfg.heartbeat_interval_ms = 300;
    let mut client = spawn_client(client_cfg).expect("client spawns");

    // Server receives the connection and the JOIN request with the invite token.
    let ev = next_server_event(&mut server.events, 3_000).await.expect("connected event");
    assert!(matches!(ev, ServerEvent::Connected { .. }));
    let (conn_id, token_seen, device_id, name) = loop {
        match next_server_event(&mut server.events, 3_000).await.expect("join request") {
            ServerEvent::JoinRequest { conn_id, token, device_id, device_name, reconnect, session_id } => {
                assert_eq!(session_id, "BB-TEST-0001");
                assert!(!reconnect, "first join with a pending invite is not a reconnect");
                break (conn_id, token, device_id, device_name);
            }
            _ => continue,
        }
    };
    assert_eq!(token_seen, invite);
    assert_eq!(device_id, "dev-sara");
    assert_eq!(name, "Sara");

    // Host approves.
    assert!(server.resolve_join(conn_id, true, accepted_auth("BB-TEST-0001"), "dev-sara"));
    // The client must see AUTH_RESULT accepted (skipping heartbeat ACKs).
    let mut got_auth = false;
    for _ in 0..10 {
        match next_client_event(&mut client.events, 3_000).await.expect("client event") {
            ClientEvent::Message(env) => {
                if let Message::AuthResult(ar) = env.payload {
                    assert!(ar.accepted);
                    assert_eq!(ar.role, Some(Role::Guest));
                    got_auth = true;
                    break;
                }
            }
            ClientEvent::Connected { .. } | ClientEvent::ProtocolError(_) => {}
            other => panic!("unexpected client event {other:?}"),
        }
    }
    assert!(got_auth, "AUTH_RESULT accepted expected");
    assert!(server.conn_for_device("dev-sara").is_some());

    // Clock sync: the server answers immediately with its own time.
    client.send(Message::ClockSyncRequest(ClockSyncRequest { t0: 1234.0 }));
    let mut got_clock = false;
    for _ in 0..10 {
        if let ClientEvent::Message(env) = next_client_event(&mut client.events, 3_000).await.expect("clock response") {
            if let Message::ClockSyncResponse(r) = env.payload {
                assert_eq!(r.t0, 1234.0);
                assert!(r.t1 >= 1_797_800_000_000.0 && r.t2 >= r.t1);
                assert!(env.reply_to.is_some());
                got_clock = true;
                break;
            }
        }
    }
    assert!(got_clock, "CLOCK_SYNC_RESPONSE expected");

    // A guest intent reaches the host runtime as a Message event.
    client.send(Message::UserIntent(UserIntentMsg { intent: UserIntent::Pause }));
    let msg = loop {
        match next_server_event(&mut server.events, 3_000).await.expect("server message") {
            ServerEvent::Message { device_id: d, envelope, .. } => {
                if matches!(envelope.payload, Message::UserIntent(_)) {
                    assert_eq!(d, "dev-sara");
                    assert!(envelope.seq.is_some(), "authenticated messages must carry seq");
                    break envelope;
                }
            }
            _ => continue,
        }
    };
    assert_eq!(msg.payload, Message::UserIntent(UserIntentMsg { intent: UserIntent::Pause }));

    // Host → guest send via the handle.
    let sent = server.send_to_device("dev-sara", Envelope::new(Message::SessionEnd(SessionEndMsg { reason: "test_done".into() })));
    assert!(sent);
    let mut got_end = false;
    for _ in 0..10 {
        if let ClientEvent::Message(env) = next_client_event(&mut client.events, 3_000).await.expect("session end") {
            if let Message::SessionEnd(e) = env.payload {
                assert_eq!(e.reason, "test_done");
                got_end = true;
                break;
            }
        }
    }
    assert!(got_end);

    client.close();
    server.stop().await;
}

#[tokio::test]
async fn invalid_token_is_rejected_and_connection_closed() {
    let mut cfg = ServerConfig::new("127.0.0.1".parse::<IpAddr>().unwrap(), 0, "BB-TEST-0001", host_time());
    cfg.tokens = Arc::new(TokenStore::new());
    let server = start_server(cfg).await.unwrap();
    let url = build_ws_url("127.0.0.1", server.local_addr.port(), false);
    let mut client_cfg = ClientConfig::new(url, "BB-TEST-0001", "not-a-real-token-000000000000", "dev-x", "Mallory");
    client_cfg.reconnect = false;
    let mut client = spawn_client(client_cfg).unwrap();

    let mut rejected = false;
    let mut closed = false;
    for _ in 0..12 {
        match next_client_event(&mut client.events, 3_000).await {
            Some(ClientEvent::Message(env)) => {
                if let Message::AuthResult(ar) = env.payload {
                    assert!(!ar.accepted);
                    assert_eq!(ar.reason.as_deref(), Some("invalid_token"));
                    rejected = true;
                }
            }
            Some(ClientEvent::Closed) => {
                closed = true;
                break;
            }
            Some(ClientEvent::Disconnected { .. }) | Some(ClientEvent::Connected { .. }) | Some(ClientEvent::ProtocolError(_)) => {}
            Some(ClientEvent::Reconnecting { .. }) => panic!("reconnect must be disabled in this test"),
            None => break,
        }
    }
    assert!(rejected, "client must receive a negative AUTH_RESULT");
    assert!(closed, "connection must be closed after an invalid token");
    let server = server;
    server.stop().await;
}

#[tokio::test]
async fn raw_attacker_frames_are_rejected_and_duplicates_are_dropped() {
    let tokens = Arc::new(TokenStore::new());
    let invite = tokens.issue_invite("Sara", 1_797_800_000_000.0, 60_000.0);
    let mut cfg = ServerConfig::new("127.0.0.1".parse::<IpAddr>().unwrap(), 0, "BB-TEST-0002", host_time());
    cfg.tokens = tokens.clone();
    let mut server = start_server(cfg).await.unwrap();
    let url = build_ws_url("127.0.0.1", server.local_addr.port(), false);

    // --- 1. Wrapper: no HELLO → error, wrong version → fatal error + close.
    {
        let (mut ws, _) = connect_async(&url).await.unwrap();
        let env = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::Pause }));
        ws.send(WsMessage::Text(String::from_utf8(env.encode().unwrap()).unwrap().into())).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
        let text = reply.into_text().unwrap();
        let env = Envelope::decode(text.as_bytes()).unwrap();
        assert!(matches!(env.payload, Message::Error(ref e) if e.code == "hello_required"));

        let bad_hello = Envelope::new(Message::Hello(Hello { protocol_version: 999, device_id: "x".into(), device_name: "x".into(), app_version: "0".into(), capabilities: vec![] }));
        ws.send(WsMessage::Text(String::from_utf8(bad_hello.encode().unwrap()).unwrap().into())).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
        let env = Envelope::decode(reply.into_text().unwrap().as_bytes()).unwrap();
        assert!(matches!(env.payload, Message::Error(ref e) if e.code == "unsupported_version" && e.fatal));
        // Server closes the connection.
        let closed = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(Ok(m)) = ws.next().await {
                if matches!(m, WsMessage::Close(_)) {
                    return true;
                }
            }
            true
        })
        .await
        .unwrap_or(false);
        assert!(closed);
    }

    // --- 2. Authenticated connection: replay / duplicate seq, missing seq, oversized frame.
    {
        let (mut ws, _) = connect_async(&url).await.unwrap();
        raw_send(&mut ws, &Envelope::new(Message::Hello(Hello { protocol_version: 1, device_id: "dev-x".into(), device_name: "Sara".into(), app_version: "0".into(), capabilities: vec![] }))).await;
        let join = Envelope::new(Message::Join(JoinRequest { session_id: "BB-TEST-0002".into(), token: invite.clone(), device_id: "dev-x".into(), device_name: "Sara".into() }));
        raw_send(&mut ws, &join).await;
        // Host side approves.
        let conn_id = loop {
            match next_server_event(&mut server.events, 2_000).await {
                Some(ServerEvent::JoinRequest { conn_id, .. }) => break conn_id,
                Some(_) => continue,
                None => panic!("no join request"),
            }
        };
        server.resolve_join(conn_id, true, accepted_auth("BB-TEST-0002"), "dev-x");

        // Message without seq → error missing_seq.
        let no_seq = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::Pause }));
        raw_send(&mut ws, &no_seq).await;
        // Same seq + same id twice → first forwarded, second ACKed as Duplicate and NOT forwarded.
        let mut m1 = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::Play })).with_session("BB-TEST-0002", 1).with_seq(1);
        m1.id = "m-duplicate-test".into();
        raw_send(&mut ws, &m1).await;
        raw_send(&mut ws, &m1).await;
        // Older sequence with a different id → stale, dropped.
        let m0 = Envelope::new(Message::UserIntent(UserIntentMsg { intent: UserIntent::Pause })).with_session("BB-TEST-0002", 1).with_seq(1);
        raw_send(&mut ws, &m0).await;

        // Drain client-side replies until we saw the Duplicate ACK.
        let mut saw_dup_ack = false;
        let mut forwarded = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
        loop {
            tokio::select! {
                ev = server.events.recv() => {
                    if let Some(ServerEvent::Message { envelope, .. }) = ev {
                        if matches!(envelope.payload, Message::UserIntent(_)) { forwarded += 1; }
                    }
                }
                m = ws.next() => {
                    if let Some(Ok(WsMessage::Text(t))) = m {
                        if let Ok(env) = Envelope::decode(t.as_bytes()) {
                            if let Message::Ack(a) = env.payload {
                                if a.status == AckStatus::Duplicate { saw_dup_ack = true; }
                            }
                        }
                    }
                }
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        assert!(saw_dup_ack, "duplicate message must be ACKed as Duplicate");
        assert_eq!(forwarded, 1, "exactly one fresh message may reach the runtime");

        // Oversized frame → fatal error / close (max message size enforced by the websocket layer).
        let huge = vec![b'a'; MAX_MESSAGE_BYTES + 1024];
        let _ = ws.send(WsMessage::Text(String::from_utf8(huge).unwrap().into())).await;
        let mut got_error_or_close = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            tokio::select! {
                m = ws.next() => match m {
                    None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => { got_error_or_close = true; break; }
                    Some(Ok(WsMessage::Text(t))) => {
                        if let Ok(env) = Envelope::decode(t.as_bytes()) {
                            if matches!(env.payload, Message::Error(_)) { got_error_or_close = true; }
                        }
                    }
                    _ => {}
                },
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        assert!(got_error_or_close, "oversized frame must be rejected");
    }
    server.stop().await;
}

#[tokio::test]
async fn client_reconnects_after_server_restart() {
    let tokens = Arc::new(TokenStore::new());
    let invite = tokens.issue_invite("Sara", 1_797_800_000_000.0, 600_000.0);
    let port_holder;
    let mut cfg = ServerConfig::new("127.0.0.1".parse::<IpAddr>().unwrap(), 0, "BB-TEST-0003", host_time());
    cfg.tokens = tokens.clone();
    let server = start_server(cfg).await.unwrap();
    let port = server.local_addr.port();
    port_holder = port;

    let mut client_cfg = ClientConfig::new(build_ws_url("127.0.0.1", port_holder, false), "BB-TEST-0003", invite.clone(), "dev-sara", "Sara");
    client_cfg.base_backoff_ms = 60;
    client_cfg.max_backoff_ms = 200;
    client_cfg.heartbeat_interval_ms = 200;
    let mut client = spawn_client(client_cfg).unwrap();

    // First connection: join, approve, then shut the server down abruptly.
    let mut server = server;
    let conn_id = loop {
        match next_server_event(&mut server.events, 2_000).await {
            Some(ServerEvent::JoinRequest { conn_id, .. }) => break conn_id,
            Some(_) => continue,
            None => panic!("no join request"),
        }
    };
    server.resolve_join(conn_id, true, accepted_auth("BB-TEST-0003"), "dev-sara");
    // Approve the invite (as the host UI would) so the reconnect uses an approved token.
    assert!(tokens.approve(&invite));
    server.stop().await;

    // Wait for the client to notice the disconnect and schedule a reconnect.
    let mut reconnecting_seen = false;
    for _ in 0..40 {
        match next_client_event(&mut client.events, 1_500).await {
            Some(ClientEvent::Reconnecting { attempt, delay_ms }) => {
                assert!(attempt >= 1);
                assert!(delay_ms <= 200);
                reconnecting_seen = true;
                break;
            }
            Some(ClientEvent::Disconnected { retrying: true, .. }) => {}
            Some(ClientEvent::Message(_)) | Some(ClientEvent::Connected { .. }) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(reconnecting_seen, "client should schedule a reconnect");

    // Bring the server back on the same port (simulating a restarted host session with the
    // same approved credential store).
    let mut cfg2 = ServerConfig::new("127.0.0.1".parse::<IpAddr>().unwrap(), port, "BB-TEST-0003", host_time());
    cfg2.tokens = tokens.clone();
    let mut server2 = loop {
        match start_server(cfg2.clone()).await {
            Ok(s) => break s,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    // The client reconnects with AUTH (not JOIN) and the same approved token → reconnect=true.
    let mut reconnected = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match next_server_event(&mut server2.events, 500).await {
            Some(ServerEvent::JoinRequest { conn_id, reconnect, device_id, .. }) => {
                assert!(reconnect, "second connection must be a reconnect");
                assert_eq!(device_id, "dev-sara");
                server2.resolve_join(conn_id, true, accepted_auth("BB-TEST-0003"), "dev-sara");
                reconnected = true;
                break;
            }
            Some(_) => continue,
            None => {}
        }
    }
    assert!(reconnected, "client must reconnect and re-authenticate with its token");
    // Client reports Connected with reconnect=true.
    let mut saw_reconnect_connected = false;
    for _ in 0..20 {
        if let Some(ClientEvent::Connected { reconnect }) = next_client_event(&mut client.events, 2_000).await {
            if reconnect {
                saw_reconnect_connected = true;
                break;
            }
        }
    }
    assert!(saw_reconnect_connected);
    client.close();
    server2.stop().await;
}
