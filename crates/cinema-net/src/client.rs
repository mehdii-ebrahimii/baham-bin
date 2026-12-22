//! WebSocket sync client with automatic reconnect (exponential backoff + full jitter),
//! HELLO/JOIN/AUTH handshake, per-connection sequence numbers, heartbeats and dead-link
//! detection. It only carries protocol messages; all sync logic lives in `cinema-core`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use cinema_core::protocol::*;
use cinema_core::sync::backoff_delay_ms;

use crate::NetError;

#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// `ws://host:port/ws` (Tailscale encrypts the transport; LAN uses token pairing).
    pub ws_url: String,
    pub session_id: String,
    pub epoch: u64,
    pub token: String,
    pub device_id: String,
    pub device_name: String,
    pub reconnect: bool,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub connect_timeout_ms: u64,
    pub heartbeat_interval_ms: u64,
    /// Reconnect when nothing was received from the host for this long.
    pub idle_timeout_ms: u64,
}

impl ClientConfig {
    pub fn new(ws_url: impl Into<String>, session_id: impl Into<String>, token: impl Into<String>, device_id: impl Into<String>, device_name: impl Into<String>) -> Self {
        Self {
            ws_url: ws_url.into(),
            session_id: session_id.into(),
            epoch: 1,
            token: token.into(),
            device_id: device_id.into(),
            device_name: device_name.into(),
            reconnect: true,
            base_backoff_ms: 500,
            max_backoff_ms: 15_000,
            connect_timeout_ms: 6_000,
            heartbeat_interval_ms: 2_000,
            idle_timeout_ms: 9_000,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ClientEvent {
    Connected { reconnect: bool },
    Disconnected { reason: String, retrying: bool },
    Reconnecting { attempt: u32, delay_ms: u64 },
    Message(Envelope),
    ProtocolError(String),
    Closed,
}

enum ClientCmd {
    Send(Message),
    Close,
}

/// Cloneable control handle for sending messages (safe to store in app state).
#[derive(Clone)]
pub struct ClientCtl {
    cmd_tx: mpsc::UnboundedSender<ClientCmd>,
    seq: Arc<AtomicU64>,
}

impl ClientCtl {
    /// Queue a protocol message. Sequence numbers are assigned in send order by the task.
    pub fn send(&self, payload: Message) -> bool {
        self.cmd_tx.send(ClientCmd::Send(payload)).is_ok()
    }

    pub fn close(&self) {
        let _ = self.cmd_tx.send(ClientCmd::Close);
    }

    pub fn last_seq(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }
}

pub struct ClientHandle {
    pub events: mpsc::UnboundedReceiver<ClientEvent>,
    pub ctl: ClientCtl,
}

impl ClientHandle {
    pub fn send(&self, payload: Message) -> bool {
        self.ctl.send(payload)
    }
    pub fn close(&self) {
        self.ctl.close();
    }
    pub fn last_seq(&self) -> u64 {
        self.ctl.last_seq()
    }
}

/// Build a `ws://` / `wss://` URL with a correctly bracketed IPv6 host.
pub fn build_ws_url(host: &str, port: u16, tls: bool) -> String {
    let h = host.trim();
    let host_part = if h.contains(':') && !h.starts_with('[') { format!("[{h}]") } else { h.to_string() };
    format!("{}://{}:{}{}", if tls { "wss" } else { "ws" }, host_part, port, WS_PATH)
}

/// Validate a WebSocket URL (only ws/wss, no credentials, valid host syntax).
pub fn validate_ws_url(url: &str) -> Result<(), NetError> {
    let trimmed = url.trim();
    let http_form = if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else {
        return Err(NetError::InvalidUrl("only ws:// and wss:// URLs are supported".into()));
    };
    cinema_core::security::validate_media_url(&http_form, cinema_core::security::UrlPolicy::LocalUser).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
    Ok(())
}

pub fn spawn_client(cfg: ClientConfig) -> Result<ClientHandle, NetError> {
    validate_ws_url(&cfg.ws_url)?;
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let seq = Arc::new(AtomicU64::new(0));
    let seq2 = seq.clone();
    tokio::spawn(client_task(cfg, cmd_rx, events_tx, seq2));
    Ok(ClientHandle { events: events_rx, ctl: ClientCtl { cmd_tx, seq } })
}

fn now_wall_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

async fn client_task(cfg: ClientConfig, mut cmd_rx: mpsc::UnboundedReceiver<ClientCmd>, events: mpsc::UnboundedSender<ClientEvent>, seq: Arc<AtomicU64>) {
    let mut attempt: u32 = 0;
    let mut first_connect = true;
    // A HELLO is sent on every connection; JOIN on the first one, AUTH afterwards.
    let emit = |e: ClientEvent| {
        let _ = events.send(e);
    };

    loop {
        let mut close_requested = false;
        let connect = tokio::time::timeout(Duration::from_millis(cfg.connect_timeout_ms), connect_async(&cfg.ws_url)).await;
        let ws = match connect {
            Ok(Ok((ws, _))) => Some(ws),
            Ok(Err(e)) => {
                emit(ClientEvent::Disconnected { reason: format!("connect_failed: {e}"), retrying: cfg.reconnect });
                None
            }
            Err(_) => {
                emit(ClientEvent::Disconnected { reason: "connect_timeout".into(), retrying: cfg.reconnect });
                None
            }
        };

        if let Some(ws) = ws {
            attempt = 0;
            emit(ClientEvent::Connected { reconnect: !first_connect });
            let (mut sink, mut stream) = ws.split();
            let hello = Envelope::new(Message::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                device_id: cfg.device_id.clone(),
                device_name: cfg.device_name.clone(),
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                capabilities: vec!["clock-sync".into(), "strict-buffering".into(), "adaptive-drift".into()],
            }));
            let auth = if first_connect {
                Envelope::new(Message::Join(JoinRequest {
                    session_id: cfg.session_id.clone(),
                    token: cfg.token.clone(),
                    device_id: cfg.device_id.clone(),
                    device_name: cfg.device_name.clone(),
                }))
            } else {
                Envelope::new(Message::Auth(AuthRequest {
                    session_id: cfg.session_id.clone(),
                    token: cfg.token.clone(),
                    device_id: cfg.device_id.clone(),
                    last_state_revision: None,
                }))
            };
            first_connect = false;
            let mut handshake_ok = true;
            for env in [hello, auth] {
                match env.encode() {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        if sink.send(WsMessage::Text(text.into())).await.is_err() {
                            handshake_ok = false;
                            break;
                        }
                    }
                    Err(_) => handshake_ok = false,
                }
            }

            let mut last_rx = Instant::now();
            let mut hb = tokio::time::interval(Duration::from_millis(cfg.heartbeat_interval_ms.max(200)));
            hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            hb.tick().await; // consume immediate first tick
            let mut disconnect_reason = "connection_lost".to_string();
            if handshake_ok {
                loop {
                    tokio::select! {
                        cmd = cmd_rx.recv() => {
                            match cmd {
                                None | Some(ClientCmd::Close) => {
                                    let _ = sink.send(WsMessage::Close(None)).await;
                                    close_requested = true;
                                    break;
                                }
                                Some(ClientCmd::Send(msg)) => {
                                    let s = seq.fetch_add(1, Ordering::SeqCst) + 1;
                                    let env = Envelope::new(msg).with_session(&cfg.session_id, cfg.epoch).with_seq(s);
                                    if let Ok(bytes) = env.encode() {
                                        let text = String::from_utf8_lossy(&bytes).into_owned();
                                        if sink.send(WsMessage::Text(text.into())).await.is_err() {
                                            disconnect_reason = "send_failed".into();
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        incoming = stream.next() => {
                            match incoming {
                                None => { disconnect_reason = "peer_closed".into(); break; }
                                Some(Err(e)) => { disconnect_reason = format!("transport_error: {e}"); break; }
                                Some(Ok(WsMessage::Close(frame))) => {
                                    disconnect_reason = frame.map(|f| format!("closed: {}", f.reason)).unwrap_or_else(|| "closed_by_host".into());
                                    break;
                                }
                                Some(Ok(WsMessage::Text(text))) => {
                                    last_rx = Instant::now();
                                    match Envelope::decode(text.as_bytes()) {
                                        Ok(env) => {
                                            // A fatal protocol error (e.g. unsupported version) ends this connection.
                                            if let Message::Error(e) = &env.payload {
                                                if e.fatal {
                                                    emit(ClientEvent::ProtocolError(format!("{}: {}", e.code, e.message)));
                                                    disconnect_reason = format!("fatal_error: {}", e.code);
                                                    break;
                                                }
                                            }
                                            emit(ClientEvent::Message(env));
                                        }
                                        Err(e) => emit(ClientEvent::ProtocolError(e.to_string())),
                                    }
                                }
                                Some(Ok(WsMessage::Ping(p))) => { let _ = sink.send(WsMessage::Pong(p)).await; }
                                Some(Ok(_)) => {}
                            }
                        }
                        _ = hb.tick() => {
                            if last_rx.elapsed() > Duration::from_millis(cfg.idle_timeout_ms) {
                                disconnect_reason = "idle_timeout".into();
                                break;
                            }
                            let s = seq.fetch_add(1, Ordering::SeqCst) + 1;
                            let env = Envelope::new(Message::Heartbeat(HeartbeatMsg { sent_at_ms: now_wall_ms() }))
                                .with_session(&cfg.session_id, cfg.epoch)
                                .with_seq(s);
                            if let Ok(bytes) = env.encode() {
                                let text = String::from_utf8_lossy(&bytes).into_owned();
                                let _ = sink.send(WsMessage::Text(text.into())).await;
                            }
                        }
                    }
                }
            }
            if close_requested {
                emit(ClientEvent::Closed);
                return;
            }
            if !cfg.reconnect {
                emit(ClientEvent::Disconnected { reason: disconnect_reason, retrying: false });
                emit(ClientEvent::Closed);
                return;
            }
            emit(ClientEvent::Disconnected { reason: disconnect_reason, retrying: true });
        }

        if !cfg.reconnect {
            emit(ClientEvent::Closed);
            return;
        }
        // Exponential backoff with full jitter; outgoing commands are drained and dropped while
        // offline (the runtime resynchronises from the next state snapshot after reconnecting).
        attempt = attempt.saturating_add(1);
        let delay = backoff_delay_ms(attempt - 1, cfg.base_backoff_ms, cfg.max_backoff_ms, rand::random::<f64>()).max(50);
        emit(ClientEvent::Reconnecting { attempt, delay_ms: delay });
        let sleep_until = tokio::time::Instant::now() + Duration::from_millis(delay);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(sleep_until) => break,
                cmd = cmd_rx.recv() => {
                    match cmd {
                        None | Some(ClientCmd::Close) => {
                            emit(ClientEvent::Closed);
                            return;
                        }
                        Some(ClientCmd::Send(_)) => { /* dropped while offline */ }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_urls_are_built_and_validated() {
        assert_eq!(build_ws_url("100.101.102.103", 47821, false), "ws://100.101.102.103:47821/ws");
        assert_eq!(build_ws_url("sara-pc.tail1234.ts.net", 47821, false), "ws://sara-pc.tail1234.ts.net:47821/ws");
        assert_eq!(build_ws_url("fd7a:115c:a1e0::1", 9000, true), "wss://[fd7a:115c:a1e0::1]:9000/ws");
        assert!(validate_ws_url("ws://192.168.1.4:47821/ws").is_ok());
        assert!(validate_ws_url("wss://example.com/ws").is_ok());
        assert!(validate_ws_url("http://example.com/ws").is_err());
        assert!(validate_ws_url("ws://user:pw@example.com/ws").is_err());
        assert!(validate_ws_url("javascript:alert(1)").is_err());
    }
}
