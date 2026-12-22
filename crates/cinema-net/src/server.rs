//! Embedded WebSocket sync server (axum, async, no database).
//!
//! Security enforced in this layer (independently of the runtime):
//! - binds to one concrete address chosen by the host (Tailscale IP or LAN IP), never 0.0.0.0
//! - token authentication with per-credential expiry/revocation
//! - max frame size + envelope size limit, per-connection rate limiting
//! - HELLO/protocol-version check, mandatory HELLO before anything else
//! - strict per-connection sequence guard after authentication (replay / duplicate / stale)
//! - CLOCK_SYNC and HEARTBEAT answered directly here (lowest latency, no runtime round-trip)

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use cinema_core::protocol::*;
use cinema_core::security::RateLimiter;

use crate::lan::is_allowed_bind_ip;
use crate::NetError;

pub const DEFAULT_PORT: u16 = 47_821;

// ---------------------------------------------------------------------------------------------
// Credentials / tokens
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialStatus {
    PendingApproval,
    Approved,
    Revoked,
}

#[derive(Clone, Debug)]
pub struct Credential {
    pub device_id: Option<String>,
    pub name: String,
    pub status: CredentialStatus,
    pub created_ms: f64,
    pub expires_at_ms: f64,
    pub is_host: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenCheck {
    Valid { status: CredentialStatus, device_id: Option<String> },
    Unknown,
    Revoked,
    Expired,
    DeviceMismatch,
}

/// In-memory token store (never persisted, never logged).
#[derive(Clone, Default)]
pub struct TokenStore {
    inner: Arc<Mutex<HashMap<String, Credential>>>,
}

impl TokenStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issue a single-use invite token that creates a *pending* guest until the host approves.
    pub fn issue_invite(&self, name_hint: &str, now_ms: f64, ttl_ms: f64) -> String {
        let token = cinema_core::ids::generate_session_token();
        let cred = Credential {
            device_id: None,
            name: cinema_core::security::sanitize_display_name(name_hint),
            status: CredentialStatus::PendingApproval,
            created_ms: now_ms,
            expires_at_ms: now_ms + ttl_ms.max(1_000.0),
            is_host: false,
        };
        self.inner.lock().unwrap().insert(token.clone(), cred);
        token
    }

    /// Issue a pre-approved token bound to a device (used for reconnects and tests).
    pub fn issue_approved(&self, device_id: &str, name: &str, now_ms: f64, ttl_ms: f64) -> String {
        let token = cinema_core::ids::generate_session_token();
        let cred = Credential {
            device_id: Some(device_id.to_string()),
            name: cinema_core::security::sanitize_display_name(name),
            status: CredentialStatus::Approved,
            created_ms: now_ms,
            expires_at_ms: now_ms + ttl_ms.max(1_000.0),
            is_host: false,
        };
        self.inner.lock().unwrap().insert(token.clone(), cred);
        token
    }

    pub fn approve(&self, token: &str) -> bool {
        let mut map = self.inner.lock().unwrap();
        if let Some(c) = map.get_mut(token) {
            if c.status == CredentialStatus::PendingApproval {
                c.status = CredentialStatus::Approved;
                return true;
            }
        }
        false
    }

    pub fn revoke(&self, token: &str) -> bool {
        let mut map = self.inner.lock().unwrap();
        if let Some(c) = map.get_mut(token) {
            c.status = CredentialStatus::Revoked;
            return true;
        }
        false
    }

    pub fn revoke_device(&self, device_id: &str) -> usize {
        let mut n = 0;
        for c in self.inner.lock().unwrap().values_mut() {
            if c.device_id.as_deref() == Some(device_id) && c.status != CredentialStatus::Revoked {
                c.status = CredentialStatus::Revoked;
                n += 1;
            }
        }
        n
    }

    /// Revoke only unused invite tokens (guests who already joined stay approved).
    pub fn revoke_pending_invites(&self) -> usize {
        let mut n = 0;
        for c in self.inner.lock().unwrap().values_mut() {
            if !c.is_host && c.status == CredentialStatus::PendingApproval {
                c.status = CredentialStatus::Revoked;
                n += 1;
            }
        }
        n
    }

    pub fn revoke_all_guests(&self) {
        for c in self.inner.lock().unwrap().values_mut() {
            if !c.is_host && c.status != CredentialStatus::Revoked {
                c.status = CredentialStatus::Revoked;
            }
        }
    }

    pub fn check(&self, token: &str, now_ms: f64) -> TokenCheck {
        let map = self.inner.lock().unwrap();
        let Some(c) = map.get(token) else { return TokenCheck::Unknown };
        if c.status == CredentialStatus::Revoked {
            return TokenCheck::Revoked;
        }
        if now_ms > c.expires_at_ms {
            return TokenCheck::Expired;
        }
        TokenCheck::Valid { status: c.status, device_id: c.device_id.clone() }
    }

    /// Bind a device id to a token the first time it is used; later uses must match.
    pub fn bind_device(&self, token: &str, device_id: &str, now_ms: f64) -> TokenCheck {
        let mut map = self.inner.lock().unwrap();
        let Some(c) = map.get_mut(token) else { return TokenCheck::Unknown };
        if c.status == CredentialStatus::Revoked {
            return TokenCheck::Revoked;
        }
        if now_ms > c.expires_at_ms {
            return TokenCheck::Expired;
        }
        match &c.device_id {
            None => {
                c.device_id = Some(device_id.to_string());
                TokenCheck::Valid { status: c.status, device_id: c.device_id.clone() }
            }
            Some(bound) if bound == device_id => TokenCheck::Valid { status: c.status, device_id: c.device_id.clone() },
            Some(_) => TokenCheck::DeviceMismatch,
        }
    }

    pub fn active_invites(&self, now_ms: f64) -> usize {
        self.inner
            .lock()
            .unwrap()
            .values()
            .filter(|c| !c.is_host && c.status != CredentialStatus::Revoked && now_ms <= c.expires_at_ms)
            .count()
    }
}

// ---------------------------------------------------------------------------------------------
// Server types
// ---------------------------------------------------------------------------------------------

pub type HostTimeFn = Arc<dyn Fn() -> f64 + Send + Sync>;

#[derive(Clone)]
pub struct ServerConfig {
    pub bind_ip: IpAddr,
    pub port: u16,
    pub session_id: String,
    pub host_time: HostTimeFn,
    pub tokens: Arc<TokenStore>,
    pub hello_timeout_ms: u64,
    pub auth_timeout_ms: u64,
    pub rate_per_sec: f64,
    pub burst: f64,
}

impl ServerConfig {
    pub fn new(bind_ip: IpAddr, port: u16, session_id: impl Into<String>, host_time: HostTimeFn) -> Self {
        Self {
            bind_ip,
            port,
            session_id: session_id.into(),
            host_time,
            tokens: Arc::new(TokenStore::new()),
            hello_timeout_ms: 5_000,
            auth_timeout_ms: 10_000,
            rate_per_sec: 60.0,
            burst: 120.0,
        }
    }
}

#[derive(Debug)]
pub enum ServerEvent {
    Connected { conn_id: u64, peer: SocketAddr },
    /// A guest presented a token (JOIN or reconnect AUTH). The runtime must answer with
    /// `ServerHandle::resolve_join`.
    JoinRequest { conn_id: u64, session_id: String, token: String, device_id: String, device_name: String, reconnect: bool },
    Message { conn_id: u64, device_id: String, envelope: Envelope },
    Disconnected { conn_id: u64, device_id: Option<String>, reason: String },
    Rejected { conn_id: u64, reason: String },
}

enum ConnCmd {
    Send(Envelope),
    AuthDecision { accepted: bool, result: Box<AuthResult>, device_id: String },
    Close { message: Option<Message> },
}

struct ConnInfo {
    tx: mpsc::UnboundedSender<ConnCmd>,
    device_id: Option<String>,
}

struct Shared {
    session_id: String,
    host_time: HostTimeFn,
    tokens: Arc<TokenStore>,
    conns: Mutex<HashMap<u64, ConnInfo>>,
    next_conn: AtomicU64,
    events: mpsc::UnboundedSender<ServerEvent>,
    hello_timeout: Duration,
    auth_timeout: Duration,
    rate_per_sec: f64,
    burst: f64,
}

/// Cloneable control handle for sending to connections (safe to store in app state).
#[derive(Clone)]
pub struct ServerCtl {
    shared: Arc<Shared>,
    pub local_addr: SocketAddr,
    pub tokens: Arc<TokenStore>,
    shutdown_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl ServerCtl {
    /// Send to one connection. Returns false when the connection is gone.
    pub fn send(&self, conn_id: u64, envelope: Envelope) -> bool {
        let map = self.shared.conns.lock().unwrap();
        map.get(&conn_id).map(|c| c.tx.send(ConnCmd::Send(envelope)).is_ok()).unwrap_or(false)
    }

    /// Send to the connection authenticated as `device_id`.
    pub fn send_to_device(&self, device_id: &str, envelope: Envelope) -> bool {
        let map = self.shared.conns.lock().unwrap();
        let target = map.values().find(|c| c.device_id.as_deref() == Some(device_id));
        target.map(|c| c.tx.send(ConnCmd::Send(envelope)).is_ok()).unwrap_or(false)
    }

    /// Broadcast to every authenticated guest. Returns the number of connections reached.
    pub fn broadcast(&self, envelope: &Envelope) -> usize {
        let map = self.shared.conns.lock().unwrap();
        let mut n = 0;
        for c in map.values() {
            if c.device_id.is_some() && c.tx.send(ConnCmd::Send(envelope.clone())).is_ok() {
                n += 1;
            }
        }
        n
    }

    pub fn connected_guests(&self) -> Vec<(u64, String)> {
        let map = self.shared.conns.lock().unwrap();
        map.iter().filter_map(|(id, c)| c.device_id.as_ref().map(|d| (*id, d.clone()))).collect()
    }

    pub fn conn_for_device(&self, device_id: &str) -> Option<u64> {
        let map = self.shared.conns.lock().unwrap();
        map.iter().find(|(_, c)| c.device_id.as_deref() == Some(device_id)).map(|(id, _)| *id)
    }

    /// Answer a JoinRequest. When accepted the connection becomes authenticated as `device_id`.
    pub fn resolve_join(&self, conn_id: u64, accepted: bool, result: AuthResult, device_id: &str) -> bool {
        let map = self.shared.conns.lock().unwrap();
        map.get(&conn_id)
            .map(|c| c.tx.send(ConnCmd::AuthDecision { accepted, result: Box::new(result), device_id: device_id.to_string() }).is_ok())
            .unwrap_or(false)
    }

    /// Close a connection, optionally delivering a final protocol message (e.g. SESSION_END).
    pub fn close_conn(&self, conn_id: u64, message: Option<Message>) {
        let map = self.shared.conns.lock().unwrap();
        if let Some(c) = map.get(&conn_id) {
            let _ = c.tx.send(ConnCmd::Close { message });
        }
    }

    /// Unauthenticated connections waiting for HELLO/JOIN (for diagnostics / cleanup).
    pub fn connection_count(&self) -> usize {
        self.shared.conns.lock().unwrap().len()
    }

    /// Stop the listener and close every connection (idempotent). Safe to call from any task.
    /// Every peer receives `SESSION_END(host_closed)` before the socket is closed.
    pub fn shutdown(&self) {
        self.shutdown_impl(true);
    }

    /// Stop the listener and close every connection *without* a `SESSION_END` message.
    /// Used after a host transfer: the commit/hand-off message was already queued to every
    /// connection and a trailing "host closed" would only be noise (and could race the migration).
    pub fn shutdown_quiet(&self) {
        self.shutdown_impl(false);
    }

    fn shutdown_impl(&self, send_session_end: bool) {
        let ids: Vec<u64> = self.shared.conns.lock().unwrap().keys().copied().collect();
        for id in ids {
            let msg = if send_session_end { Some(Message::SessionEnd(SessionEndMsg { reason: "host_closed".into() })) } else { None };
            self.close_conn(id, msg);
        }
        if let Some(tx) = self.shutdown_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
    }
}

pub struct ServerHandle {
    pub events: mpsc::UnboundedReceiver<ServerEvent>,
    pub ctl: ServerCtl,
    pub local_addr: SocketAddr,
    task: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn tokens(&self) -> Arc<TokenStore> {
        self.ctl.tokens.clone()
    }
    pub fn send(&self, conn_id: u64, envelope: Envelope) -> bool {
        self.ctl.send(conn_id, envelope)
    }
    pub fn send_to_device(&self, device_id: &str, envelope: Envelope) -> bool {
        self.ctl.send_to_device(device_id, envelope)
    }
    pub fn broadcast(&self, envelope: &Envelope) -> usize {
        self.ctl.broadcast(envelope)
    }
    pub fn connected_guests(&self) -> Vec<(u64, String)> {
        self.ctl.connected_guests()
    }
    pub fn conn_for_device(&self, device_id: &str) -> Option<u64> {
        self.ctl.conn_for_device(device_id)
    }
    pub fn resolve_join(&self, conn_id: u64, accepted: bool, result: AuthResult, device_id: &str) -> bool {
        self.ctl.resolve_join(conn_id, accepted, result, device_id)
    }
    pub fn close_conn(&self, conn_id: u64, message: Option<Message>) {
        self.ctl.close_conn(conn_id, message)
    }

    /// Stop the listener and close every connection.
    pub async fn stop(mut self) {
        self.ctl.shutdown();
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
    }
}

/// Bind and start the embedded server on a concrete, allowed address.
pub async fn start_server(cfg: ServerConfig) -> Result<ServerHandle, NetError> {
    if !is_allowed_bind_ip(cfg.bind_ip) {
        return Err(NetError::BindRefused(format!("refusing to bind to {}", cfg.bind_ip)));
    }
    let addr = SocketAddr::new(cfg.bind_ip, cfg.port);
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| NetError::Bind(format!("{addr}: {e}")))?;
    let local_addr = listener.local_addr().map_err(|e| NetError::Bind(e.to_string()))?;
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        session_id: cfg.session_id.clone(),
        host_time: cfg.host_time.clone(),
        tokens: cfg.tokens.clone(),
        conns: Mutex::new(HashMap::new()),
        next_conn: AtomicU64::new(1),
        events: events_tx,
        hello_timeout: Duration::from_millis(cfg.hello_timeout_ms),
        auth_timeout: Duration::from_millis(cfg.auth_timeout_ms),
        rate_per_sec: cfg.rate_per_sec,
        burst: cfg.burst,
    });
    let app = Router::new().route(WS_PATH, get(ws_handler)).with_state(shared.clone());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let shutdown_slot = Arc::new(Mutex::new(Some(shutdown_tx)));
    let task = tokio::spawn(async move {
        let svc = app.into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, svc)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    let ctl = ServerCtl { shared, local_addr, tokens: cfg.tokens.clone(), shutdown_tx: shutdown_slot };
    Ok(ServerHandle { events: events_rx, ctl, local_addr, task: Some(task) })
}

async fn ws_handler(ws: WebSocketUpgrade, State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<SocketAddr>) -> Response {
    let conn_id = shared.next_conn.fetch_add(1, Ordering::SeqCst);
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| connection_task(socket, shared, conn_id, peer))
}

async fn send_envelope<S>(sink: &mut S, env: &Envelope) -> Result<(), ()>
where
    S: futures_util::Sink<WsMessage> + Unpin,
{
    let bytes = env.encode().map_err(|_| ())?;
    let text = String::from_utf8(bytes).map_err(|_| ())?;
    sink.send(WsMessage::Text(text.into())).await.map_err(|_| ())
}

fn reply(payload: Message, request: &Envelope) -> Envelope {
    let mut env = Envelope::new(payload);
    env.session_id = request.session_id.clone();
    env.epoch = request.epoch;
    env.reply_to = Some(request.id.clone());
    env
}

fn error_envelope(code: &str, message: &str, fatal: bool) -> Envelope {
    Envelope::new(Message::Error(ProtocolError { code: code.to_string(), message: message.to_string(), fatal }))
}

async fn connection_task(socket: WebSocket, shared: Arc<Shared>, conn_id: u64, peer: SocketAddr) {
    let (mut sink, mut stream) = socket.split();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ConnCmd>();
    shared.conns.lock().unwrap().insert(conn_id, ConnInfo { tx: cmd_tx, device_id: None });
    let _ = shared.events.send(ServerEvent::Connected { conn_id, peer });

    let mut reason = "closed".to_string();
    let mut auth: Option<AuthState> = None;
    let mut hello_seen = false;
    let mut join_pending = false;
    let mut failures = 0u32;
    let mut limiter = RateLimiter::new(shared.rate_per_sec, shared.burst);

    let hello_deadline = tokio::time::sleep(shared.hello_timeout);
    tokio::pin!(hello_deadline);
    let auth_sleep = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(auth_sleep);
    let mut auth_timer_armed = false;

    'conn: loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    None => { reason = "runtime_closed".into(); break 'conn; }
                    Some(ConnCmd::Send(env)) => {
                        if send_envelope(&mut sink, &env).await.is_err() { reason = "send_failed".into(); break 'conn; }
                    }
                    Some(ConnCmd::AuthDecision { accepted, result, device_id }) => {
                        join_pending = false;
                        let pending = result.pending;
                        // The envelope must carry the session id/epoch: clients scope every
                        // incoming message by session, so an unscoped AUTH_RESULT would be dropped.
                        let sid = result.session_id.clone();
                        let epoch = result.epoch;
                        let env = Envelope::new(Message::AuthResult(*result)).with_session(&sid, epoch);
                        if send_envelope(&mut sink, &env).await.is_err() {
                            reason = "send_failed".into(); break 'conn;
                        }
                        if accepted {
                            if let Some(info) = shared.conns.lock().unwrap().get_mut(&conn_id) {
                                info.device_id = Some(device_id.clone());
                            }
                            auth = Some(AuthState { device_id, guard: SeqGuard::new() });
                            auth_timer_armed = false;
                        } else if pending {
                            // Waiting for a human decision on the host: keep the connection open
                            // (still unauthenticated) and restart the auth timeout window.
                            auth_sleep.as_mut().reset(tokio::time::Instant::now() + shared.auth_timeout);
                        } else {
                            reason = "join_rejected".into();
                            let _ = sink.send(WsMessage::Close(None)).await;
                            break 'conn;
                        }
                    }
                    Some(ConnCmd::Close { message }) => {
                        if let Some(m) = message {
                            let _ = send_envelope(&mut sink, &Envelope::new(m)).await;
                        }
                        reason = "closed_by_host".into();
                        let _ = sink.send(WsMessage::Close(None)).await;
                        break 'conn;
                    }
                }
            }
            msg = stream.next() => {
                match msg {
                    None => { reason = "peer_closed".into(); break 'conn; }
                    Some(Err(e)) => { reason = format!("transport_error: {e}"); break 'conn; }
                    Some(Ok(WsMessage::Close(_))) => { reason = "peer_closed".into(); break 'conn; }
                    Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Pong(_))) => {}
                    Some(Ok(WsMessage::Binary(_))) => {
                        let _ = send_envelope(&mut sink, &error_envelope("binary_not_allowed", "only JSON text frames are accepted", false)).await;
                        continue;
                    }
                    Some(Ok(WsMessage::Text(text))) => {
                        let now = (shared.host_time)();
                        if !limiter.allow(now) {
                            let _ = send_envelope(&mut sink, &error_envelope("rate_limited", "too many messages", false)).await;
                            continue;
                        }
                        let bytes = text.as_bytes();
                        if bytes.len() > MAX_MESSAGE_BYTES {
                            let _ = send_envelope(&mut sink, &error_envelope("too_large", "message too large", true)).await;
                            reason = "message_too_large".into();
                            break 'conn;
                        }
                        let env = match Envelope::decode(bytes) {
                            Ok(e) => e,
                            Err(v) => {
                                failures += 1;
                                let _ = send_envelope(&mut sink, &error_envelope("invalid_message", &v.to_string(), false)).await;
                                if failures >= 10 { reason = "too_many_invalid_messages".into(); break 'conn; }
                                continue;
                            }
                        };
                        // 1. HELLO must be the first message.
                        if !hello_seen {
                            match &env.payload {
                                Message::Hello(h) => {
                                    if h.protocol_version != PROTOCOL_VERSION {
                                        let _ = send_envelope(&mut sink, &error_envelope("unsupported_version", "protocol version mismatch", true)).await;
                                        reason = "protocol_version".into();
                                        break 'conn;
                                    }
                                    hello_seen = true;
                                    if !auth_timer_armed { auth_sleep.as_mut().reset(tokio::time::Instant::now() + shared.auth_timeout); auth_timer_armed = true; }
                                }
                                _ => {
                                    let _ = send_envelope(&mut sink, &error_envelope("hello_required", "HELLO must be the first message", false)).await;
                                }
                            }
                            continue;
                        }
                        // 2. Pre-auth: JOIN / AUTH only.
                        if auth.is_none() {
                            match &env.payload {
                                Message::Join(j) => {
                                    let outcome = handle_join(&shared, conn_id, &j.session_id, &j.token, &j.device_id, &j.device_name, false, now);
                                    match outcome {
                                        JoinOutcome::Requested => { join_pending = true; }
                                        JoinOutcome::Reject { code, close } => {
                                            let result = AuthResult {
                                                accepted: false, pending: false, reason: Some(code.to_string()), role: None,
                                                session_id: shared.session_id.clone(), epoch: 1, host_device_id: String::new(), host_name: String::new(),
                                                control_mode: ControlMode::default(), buffering_policy: BufferingPolicy::default(),
                                                state: None, media: None, participants: vec![], server_time_ms: now,
                                            };
                                            let _ = send_envelope(&mut sink, &reply(Message::AuthResult(result), &env)).await;
                                            let _ = shared.events.send(ServerEvent::Rejected { conn_id, reason: code.to_string() });
                                            if close { reason = format!("rejected:{code}"); let _ = sink.send(WsMessage::Close(None)).await; break 'conn; }
                                        }
                                    }
                                }
                                Message::Auth(a) => {
                                    let outcome = handle_join(&shared, conn_id, &a.session_id, &a.token, &a.device_id, "", true, now);
                                    match outcome {
                                        JoinOutcome::Requested => { join_pending = true; }
                                        JoinOutcome::Reject { code, close } => {
                                            let result = AuthResult {
                                                accepted: false, pending: false, reason: Some(code.to_string()), role: None,
                                                session_id: shared.session_id.clone(), epoch: 1, host_device_id: String::new(), host_name: String::new(),
                                                control_mode: ControlMode::default(), buffering_policy: BufferingPolicy::default(),
                                                state: None, media: None, participants: vec![], server_time_ms: now,
                                            };
                                            let _ = send_envelope(&mut sink, &reply(Message::AuthResult(result), &env)).await;
                                            let _ = shared.events.send(ServerEvent::Rejected { conn_id, reason: code.to_string() });
                                            if close { reason = format!("rejected:{code}"); let _ = sink.send(WsMessage::Close(None)).await; break 'conn; }
                                        }
                                    }
                                }
                                Message::Heartbeat(_) => {
                                    // Keep-alive while the host is deciding: answered, never counted as a failure.
                                    let ack = Message::Ack(AckMsg { ack_id: env.id.clone(), seq_acked: env.seq, status: AckStatus::Ok, detail: Some("pre_auth".into()) });
                                    let _ = send_envelope(&mut sink, &reply(ack, &env)).await;
                                }
                                _ => {
                                    let _ = send_envelope(&mut sink, &error_envelope("auth_required", "JOIN or AUTH required", false)).await;
                                    failures += 1;
                                    if failures >= 5 { reason = "auth_failures".into(); break 'conn; }
                                }
                            }
                            continue;
                        }
                        // 3. Authenticated: require and validate the per-connection sequence guard.
                        let state = auth.as_mut().unwrap();
                        let Some(seq) = env.seq else {
                            let _ = send_envelope(&mut sink, &error_envelope("missing_seq", "authenticated messages require seq", false)).await;
                            continue;
                        };
                        match state.guard.classify(seq, &env.id) {
                            SeqVerdict::Duplicate => {
                                let ack = Message::Ack(AckMsg { ack_id: env.id.clone(), seq_acked: Some(seq), status: AckStatus::Duplicate, detail: None });
                                let _ = send_envelope(&mut sink, &reply(ack, &env)).await;
                                continue;
                            }
                            SeqVerdict::Stale => continue,
                            SeqVerdict::Fresh => state.guard.commit(seq, &env.id),
                        }
                        // 4. Server-handled messages (low latency, no runtime involvement).
                        match &env.payload {
                            Message::ClockSyncRequest(req) => {
                                let t1 = (shared.host_time)();
                                let t2 = (shared.host_time)();
                                let resp = Envelope {
                                    reply_to: Some(env.id.clone()),
                                    session_id: env.session_id.clone(),
                                    epoch: env.epoch,
                                    ..Envelope::new(Message::ClockSyncResponse(ClockSyncResponse { t0: req.t0, t1, t2, request_id_len: 0 }))
                                };
                                let _ = send_envelope(&mut sink, &resp).await;
                            }
                            Message::Heartbeat(_) => {
                                let ack = Message::Ack(AckMsg { ack_id: env.id.clone(), seq_acked: Some(seq), status: AckStatus::Ok, detail: None });
                                let _ = send_envelope(&mut sink, &reply(ack, &env)).await;
                            }
                            _ => {
                                let device_id = state.device_id.clone();
                                let _ = shared.events.send(ServerEvent::Message { conn_id, device_id, envelope: env });
                            }
                        }
                    }
                }
            }
            _ = &mut hello_deadline, if !hello_seen => { reason = "hello_timeout".into(); break 'conn; }
            _ = &mut auth_sleep, if hello_seen && auth.is_none() && auth_timer_armed && !join_pending => { reason = "auth_timeout".into(); break 'conn; }
        }
    }

    let device_id = shared.conns.lock().unwrap().remove(&conn_id).and_then(|c| c.device_id);
    let _ = shared.events.send(ServerEvent::Disconnected { conn_id, device_id, reason });
}

struct AuthState {
    device_id: String,
    guard: SeqGuard,
}

enum JoinOutcome {
    Requested,
    Reject { code: &'static str, close: bool },
}

#[allow(clippy::too_many_arguments)]
fn handle_join(shared: &Arc<Shared>, conn_id: u64, session_id: &str, token: &str, device_id: &str, device_name: &str, reconnect: bool, now: f64) -> JoinOutcome {
    if session_id != shared.session_id {
        return JoinOutcome::Reject { code: "session_not_found", close: true };
    }
    match shared.tokens.bind_device(token, device_id, now) {
        TokenCheck::Valid { status, .. } => {
            // Approved tokens reconnect silently; new invites always go through the host UI.
            let name = if device_name.is_empty() { "مهمان".to_string() } else { device_name.to_string() };
            let _ = shared.events.send(ServerEvent::JoinRequest {
                conn_id,
                session_id: session_id.to_string(),
                token: token.to_string(),
                device_id: device_id.to_string(),
                device_name: name,
                reconnect: reconnect || status == CredentialStatus::Approved,
            });
            let _ = status;
            JoinOutcome::Requested
        }
        TokenCheck::Unknown => JoinOutcome::Reject { code: "invalid_token", close: true },
        TokenCheck::Revoked => JoinOutcome::Reject { code: "token_revoked", close: true },
        TokenCheck::Expired => JoinOutcome::Reject { code: "token_expired", close: true },
        TokenCheck::DeviceMismatch => JoinOutcome::Reject { code: "device_mismatch", close: true },
    }
}
