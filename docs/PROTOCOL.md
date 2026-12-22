# Baham Bin — Sync Protocol Specification

Status: describes the code as implemented (protocol version `1`, `crates/cinema-core/src/protocol.rs`).
Everything here was read from the source; where the implementation is narrower than the
project's other documents imply, that is stated explicitly (see
[§14 Not implemented / simplified](#14-not-implemented--simplified)).

Primary sources:

| Area | File |
|---|---|
| Envelope, messages, validation, replay guards | `crates/cinema-core/src/protocol.rs` |
| Authoritative playback state / timeline | `crates/cinema-core/src/state.rs` |
| Host authority (intents → effects) | `crates/cinema-core/src/session.rs` |
| Ready barrier | `crates/cinema-core/src/sync/barrier.rs` |
| Command queue / dedup | `crates/cinema-core/src/sync/scheduler.rs` |
| Follower (state → player commands) | `crates/cinema-core/src/sync/engine.rs` |
| Drift controller | `crates/cinema-core/src/sync/drift.rs` |
| Clock sync estimator | `crates/cinema-core/src/sync/clock_sync.rs` |
| Lead time, backoff | `crates/cinema-core/src/sync/mod.rs` |
| WebSocket server + token store | `crates/cinema-net/src/server.rs` |
| WebSocket client | `crates/cinema-net/src/client.rs` |
| Bind-address policy | `crates/cinema-net/src/lan.rs` |
| Host runtime | `src-tauri/src/runtime/host.rs` |
| Guest runtime | `src-tauri/src/runtime/guest.rs` |
| Manual sync runtime + invite codec | `src-tauri/src/runtime/manual.rs`, `src-tauri/src/types.rs` |

---

## 1. Scope

Baham Bin is serverless: one desktop app is the **host** (it runs an embedded WebSocket server
inside its own process and owns the authoritative `PlaybackState`); every other app is a
**guest** that connects to the host. No media bytes, file paths, URLs or tokens are ever sent
over the sync channel. Devices only exchange timeline coordinates, readiness, telemetry and
control intents. Each device plays its own local copy (or its own stream).

There is exactly one authority per session: the host. Guests never send authoritative state.
Host transfer (advanced, enabled) lets the host hand authority to one approved guest through the
two-party `HOST_TRANSFER` exchange and a new epoch; there is never more than one authority (see §5.12).

---

## 2. Transport

### 2.1 WebSocket / JSON

- One endpoint: `GET /ws` (`WS_PATH`, `protocol.rs:26`) on the host's embedded server
  (`crates/cinema-net/src/server.rs`, axum 0.8 `ws`).
- Every WebSocket **text** frame is exactly one JSON-serialised `Envelope`.
- Binary frames are rejected with a non-fatal `ERROR` (`code: "binary_not_allowed"`) and are not
  counted as failures (`server.rs:517-520`).
- WebSocket `Ping` is answered with `Pong` by the client (`client.rs:262`); the server ignores
  Ping/Pong frames (`server.rs:516`).
- URL form: `ws://<host>:<port>/ws` (`build_ws_url`, `client.rs:111-115`; IPv6 hosts are
  bracketed). Default port `47821` (`DEFAULT_PORT`, `server.rs:32`).
- The server accepts `ws://` only. There is **no TLS listener** on the server side. The client
  code can build `wss://` URLs (`build_ws_url(..., tls = true)`, `validate_ws_url` accepts
  `wss://`), but the guest UI defaults `tls` to `false` (`guest.rs:60`), so in practice every
  connection is plain WebSocket. Confidentiality relies on the transport network:
  - **Tailscale**: traffic runs inside the WireGuard tunnel, between tailnet members only.
  - **LAN**: opt-in; the server binds only to a private LAN address and connections still need
    an invite token plus (by default) host approval. Traffic is not encrypted.
- The server binds to **one concrete IP** chosen by the host (Tailscale IP, RFC1918/ULA LAN IP,
  or loopback); `is_allowed_bind_ip` (`lan.rs:82-87`) refuses `0.0.0.0`, `::` and public
  addresses, and `start_server` re-checks it (`server.rs:390-392`). `choose_bind`
  (`host.rs:63-123`) resolves `auto` → Tailscale → LAN → loopback.

### 2.2 Frame and message size limits

| Limit | Value | Where |
|---|---|---|
| Max encoded envelope (bytes) | 16 KiB (`16 * 1024`) | `MAX_MESSAGE_BYTES`, `protocol.rs:19`; checked on `encode` and `decode` (`protocol.rs:554-569`) |
| WebSocket max frame / max message | 16 KiB | `server.rs:426-427` (`ws.max_message_size` / `max_frame_size`) |
| Client inbound | `Envelope::decode` rejects > 16 KiB with `ProtocolViolation::TooLarge`; the client reports it as a `ProtocolError` event, it does not close the socket | `client.rs:247-260` |
| Server inbound text frame > limit | sends fatal `ERROR` `too_large`, closes connection (`reason = "message_too_large"`) | `server.rs:528-532` |

### 2.3 Rate limiting

- Per TCP/WebSocket connection token bucket: `RateLimiter` (`crates/cinema-core/src/security.rs:303-329`),
  configured with `rate_per_sec = 60.0`, `burst = 120.0` (`ServerConfig::new`, `server.rs:227-228`).
- Every incoming text frame consumes one token **before** decoding, i.e. also before HELLO
  (`server.rs:522-526`). On exhaustion the server replies with a non-fatal
  `ERROR` (`code: "rate_limited"`) and drops the frame; the connection stays open.
- Client outgoing rate is not limited; the client sends one heartbeat every 2 s plus whatever
  the runtime queues (`client.rs:50`, `client.rs:266-279`).

### 2.4 Timeouts and failure counters (server, per connection)

| Setting | Default | Host runtime override | Where |
|---|---|---|---|
| HELLO must arrive within | 5 000 ms | – | `ServerConfig::new`, `server.rs:225`; enforced at `server.rs:650` |
| JOIN/AUTH must arrive within | 10 000 ms | 180 000 ms | `server.rs:226`; overridden in `host.rs:155-158`; timer starts after HELLO (`server.rs:552`) and is paused/restarted while a join is pending approval (`server.rs:491-495`, condition at `server.rs:651`) |
| Invalid frames tolerated | 10 (`invalid_message`) | – | `server.rs:536-539` |
| Non-join/auth pre-auth messages tolerated | 5 (`auth_required`) | – | `server.rs:602-606` |

---

## 3. Envelope

```rust
// crates/cinema-core/src/protocol.rs:502-516
pub struct Envelope {
    pub v: u32,                          // "v"
    pub id: String,                      // "id"
    pub session_id: Option<String>,      // "sessionId"   (omitted when None)
    pub epoch: Option<u64>,              // "epoch"       (omitted when None)
    pub seq: Option<u64>,                // "seq"         (omitted when None)
    pub reply_to: Option<String>,        // "replyTo"     (omitted when None)
    pub payload: Message,                // "payload"
}
```

| Field | Type | Meaning | Rules |
|---|---|---|---|
| `v` | u32 | Protocol version | Must equal `PROTOCOL_VERSION = 1` (`protocol.rs:17`, checked `protocol.rs:573-575` and again for HELLO's `protocolVersion` at `server.rs:546-550`). |
| `id` | string | Unique message id | `m-` + base64url(9 random bytes) (`ids.rs:53-55`). Validated: 1–96 bytes, only `[A-Za-z0-9-_.:]` (`check_id`, `protocol.rs:725-731`). |
| `sessionId` | string? | Session this message belongs to | 1–96 chars, no control characters. |
| `epoch` | u64? | Session epoch (authority generation) | A session starts at `epoch = 1`. The only way it increases is a host transfer (`COMMIT` carries `epoch + 1` inside its handed state; the new host activates at that epoch). Guest runtimes drop state whose epoch is older than the one they adopted (§6.3). |
| `seq` | u64? | Per-connection, per-sender sequence number | **Required on every guest→server message after authentication** (`server.rs:612-624`). Host→guest envelopes are sent **without** `seq`. |
| `replyTo` | string? | `id` of the request being answered | Set on server-generated replies (`reply()`, `server.rs:440-446`; clock-sync response `server.rs:630-635`). The guest currently ignores it (it correlates clock probes by `t0`, §7.4). |
| `payload` | `Message` | Typed message | Internally tagged: `{"type": "<SCREAMING_SNAKE_CASE>", ...fields}` (`protocol.rs:429-462`). |

**Who stamps what**

| Sender | `sessionId` | `epoch` | `seq` | `replyTo` |
|---|---|---|---|---|
| Guest client task (`client.rs`) | always set (`with_session`) | `cfg.epoch = 1` | assigned per message (`fetch_add(1) + 1`, never reset across reconnects) — for runtime sends and heartbeats (`client.rs:225-226, 271-274`) | never |
| Guest handshake frames HELLO / JOIN / AUTH | **absent** (`client.rs:172-192`) | absent | absent | absent |
| Server synchronous replies (JOIN/auth rejection, pre-auth heartbeat ACK, authenticated heartbeat ACK, clock-sync response) | copied from request (`reply()`), so absent when the request was the guest's handshake frame; clock-sync response copies `env.session_id`/`env.epoch` | copied from request | absent | request `id` |
| Server `AuthDecision` (accepted / pending / rejected-without-close) | set: envelope rebuilt with `with_session(&sid, epoch)` (`server.rs:494-499`) | set | set | absent |
| Server `error_envelope` (protocol errors) | absent (`server.rs:448-450`) | absent | absent | absent |
| Host runtime effects (`process_host_effects`, `host.rs:704-714`) | set | set | **absent** | absent |

> Note: `AuthDecision` envelopes are re-scoped with the connection's session id and epoch so the
guest runtime accepts its own `AUTH_RESULT`; server `error_envelope` replies still copy the
request's `sessionId` (absent for pre-auth frames).

**Validation** (`Envelope::validate`, `protocol.rs:572-722`) runs on every decoded message before
any state change and checks: version; id charset/length; per-message string lengths with no
control characters; numeric ranges (`position_ms` ∈ [0, 3 600 000 000] = 1000 h; `rate` ∈
[0.25, 4.0]; timestamps finite and |t| ≤ 4 102 444 800 000 (year 2100); `countdown_ms` ≤ 60 000;
`buffered_ms` ≥ 0; `suggested_offset_ms` ≤ 86 400 000); list sizes (capabilities ≤ 16,
participants ≤ 32, video tracks ≤ 16, audio ≤ 32, match reasons/warnings ≤ 16); token charset
(`[A-Za-z0-9_-]`, 16–256 chars, `check_secret`, `protocol.rs:752-758`); `AuthResult` without
`accepted`/`pending` must have empty `hostDeviceId`/`hostName` (`protocol.rs:610-616`); and
media descriptor field limits (`validate_media`, `protocol.rs:812-841`).

A violation produces `ProtocolViolation::{TooLarge, Malformed, UnsupportedVersion, InvalidField}`
(`protocol.rs:518-528`). On the server the frame is answered with non-fatal
`ERROR code:"invalid_message"` and counted toward the 10-failure limit.

**Example** (guest → host, authenticated):

```json
{
  "v": 1,
  "id": "m-kQ2v9c1Xy0a",
  "sessionId": "BB-7K3M-9QXA",
  "epoch": 1,
  "seq": 42,
  "payload": { "type": "USER_INTENT", "intent": { "intent": "seek", "position_ms": 5000.0 } }
}
```

---

## 4. Connection lifecycle & handshake

```mermaid
sequenceDiagram
    autonumber
    participant G as Guest (client.rs + guest.rs)
    participant S as Host server task (server.rs)
    participant H as Host runtime (host.rs / SessionAuthority)

    G->>S: WS connect  (ws://host:47821/ws)
    S-->>S: ServerEvent::Connected (conn_id)
    G->>S: HELLO {protocolVersion, deviceId, deviceName, appVersion, capabilities}
    Note over S: first frame must be HELLO (5 s timeout)<br/>arms 10 s (host: 180 s) auth timer
    alt first connection
        G->>S: JOIN {sessionId, token, deviceId, deviceName}
    else reconnect
        G->>S: AUTH {sessionId, token, deviceId, lastStateRevision: null}
    end
    S->>S: session_id match? TokenStore::bind_device(token, deviceId)
    alt token unknown / revoked / expired / device mismatch
        S-->>G: AUTH_RESULT {accepted:false, pending:false, reason:"<code>"}
        S-->>G: WS Close (reason recorded server-side: "rejected:<code>")
    else token valid
        S->>H: ServerEvent::JoinRequest {conn_id, token, device_id, device_name, reconnect}
        alt auto-approve enabled or token status Approved
            H->>H: Authority::guest_joined(...)
            H->>S: resolve_join(conn_id, accepted=true, AuthResult)
        else pending invite, manual approval
            H->>S: resolve_join(conn_id, accepted=false, AuthResult{pending:true})
            S-->>G: AUTH_RESULT {accepted:false, pending:true}
            Note over S: auth timer paused while join_pending
            H->>S: (later) resolve_join(conn_id, accepted=true|false, ...)
        end
        S-->>G: AUTH_RESULT (Envelope::new → no sessionId, no replyTo)
        Note over S: on accepted: conn bound to deviceId, fresh SeqGuard
        H-->>G: MEDIA_INFO (if session has media), STATE_SNAPSHOT, PREPARE (if open barrier requires this device), SESSION_INFO
    end
    loop every 2 s
        G->>S: HEARTBEAT {sentAtMs: local wall ms} (with seq)
        S-->>G: ACK {ackId, seqAcked, status:"ok"}
    end
```

Notes:

- **HELLO before anything else.** Until a valid HELLO is seen, any other message gets
  `ERROR code:"hello_required"` and is not counted as a failure (`server.rs:542-559`).
  HELLO carries `protocolVersion` again; a mismatch is a fatal `ERROR unsupported_version` and
  the connection is closed.
- **Pre-auth messages.** Only `JOIN`, `AUTH` and `HEARTBEAT` are accepted before authentication
  (`server.rs:561-608`). A pre-auth `HEARTBEAT` is answered with `ACK {detail: "pre_auth"}` and
  never counts as a failure — the guest client sends heartbeats every 2 s while the host is
  deciding on approval, which is what keeps the connection and the idle detector alive.
- **Guest client handshake framing.** On every (re)connect the client sends `HELLO` then `JOIN`
  (first connection) or `AUTH` (all later connections) back-to-back (`client.rs:168-207`).
  `AUTH.lastStateRevision` is always `None`; state recovery is done by snapshot, not by diff.
- **Server-side token outcome** (`handle_join`, `server.rs:670-694`): session mismatch →
  `session_not_found`; `TokenCheck::{Unknown, Revoked, Expired, DeviceMismatch}` → `invalid_token`,
  `token_revoked`, `token_expired`, `device_mismatch`. All of these `Reject { close: true }`:
  the server sends an `AUTH_RESULT {accepted:false}`, emits `ServerEvent::Rejected`, then closes
  the socket.
- **Host runtime decision** (`host.rs:511-555`): valid `PendingApproval` token → auto-approve if
  `auto_approve` is set, otherwise queue `PendingGuestUi`, send `AUTH_RESULT {accepted:false, pending:true, reason:"pending_approval"}`. Valid `Approved` token → reconnect, accepted silently
  (with a device-id binding check). A token whose status is `Revoked` (race with revocation), or
  a `TokenCheck` error, is rejected with the matching code.
- **AuthResult** (`AuthResult`, `protocol.rs:98-116`) carries `accepted`, `pending`, `reason`,
  `role`, `sessionId`, `epoch`, `hostDeviceId`, `hostName`, `controlMode`, `bufferingPolicy`,
  `state: PlaybackState`, `media`, `participants`, `serverTimeMs` (host's monotonic-derived host
  time). On acceptance the guest runtime resets its clock estimator and follower, starts a
  12-probe clock burst and sets phase `CLOCK_CALIBRATION` (`guest.rs:337-386`).
- **Reconnect/re-auth** uses the same per-guest token. The server creates a **new**
  `SeqGuard` per connection (`server.rs:489`); the client keeps counting `seq` upward from its
  previous value, which the fresh guard accepts as fresh.
- **Idle detection (client).** If no text frame has been received for `idle_timeout_ms`
  (9 000 ms, `client.rs:51`) the client drops the connection and reconnects (`client.rs:266-270`).
  Server replies (heartbeat ACKs, snapshots) reset the timer.
- **Leave.** The guest sends `LEAVE {reason}` then closes; the host closes the connection and
  calls `SessionAuthority::guest_left` (`host.rs:622-633`).

---

## 5. Message catalog

`Message` (`protocol.rs:429-462`) has 30 variants. Wire tag = `type` in SCREAMING_SNAKE_CASE.
"Dir." column: G→H = guest to host (sent with `seq`), H→G = host runtime to guest.

### 5.1 Enumerations used in payloads

| Enum | Wire values | Where |
|---|---|---|
| `Role` | `host`, `guest` | `protocol.rs:28-33` |
| `ControlMode` | `host_only`, `shared`, `request_control`, `guest_view_only` (default `shared`) | `protocol.rs:35-61` |
| `BufferingPolicy` | `strict` (default), `independent` | `protocol.rs:48-67` |
| `PrepareAction` | `start_playback`, `resume`, `seek`, `rate_change`, `hold` | `protocol.rs:173-181` |
| `AckStatus` | `ok`, `duplicate`, `stale`, `rejected`, `unauthorized` (only `ok` and `duplicate` are produced by the server) | `protocol.rs:293-301` |
| `HostTransferPhase` | `propose`, `accept`, `commit`, `abort` | `protocol.rs:348-355` |
| `CommandAction` | `play`, `resume`, `pause`, `seek`, `set_rate`, `load_media` | `state.rs:56-68` |
| `PlaybackPhase` | `idle`, `preparing`, `playing`, `paused`, `buffering`, `ended` | `state.rs:20-29` |
| `PauseReason` | `user`, `partner_request`, `buffering`, `barrier_failed`, `intermission`, `media_loading`, `session_paused`, `host_transfer`, `sync_lost` (`host_transfer` is produced by a host-transfer proposal and by the commit/restore of the handed state, §5.12; `partner_request`, `session_paused`, `sync_lost` are not produced by the authority code) | `state.rs:103-115` |
| `PlayerPhase` | `empty`, `loading`, `ready`, `playing`, `paused`, `buffering`, `seeking`, `ended`, `error` (snake_case) | `statemachine.rs:137-149` |
| `MatchStatus` | `exact`, `equivalent`, `probable`, `offset_required`, `different_cut`, `mismatch`, `unverified` | `media.rs:73-90` |

### 5.2 Variant table

| Tag | Dir. | Payload struct | Purpose / handling |
|---|---|---|---|
| `HELLO` | G→H | `Hello` | First frame. `protocolVersion`, `deviceId`, `deviceName`, `appVersion`, `capabilities` (≤16 strings; client sends `["clock-sync","strict-buffering","adaptive-drift"]`). |
| `JOIN` | G→H | `JoinRequest` | First-connection auth: `sessionId`, `token`, `deviceId`, `deviceName`. |
| `AUTH` | G→H | `AuthRequest` | Re-auth after reconnect: `sessionId`, `token`, `deviceId`, `lastStateRevision: Option<u64>` (always `null` from this client). No device name (see §14). |
| `AUTH_RESULT` | H→G (and S→G for rejections) | `AuthResult` | See §4. |
| `LEAVE` | G→H | `LeaveNotice { reason? }` | Voluntary leave. |
| `SESSION_INFO` | H→G | `SessionInfo` | Full participant list, control mode, buffering policy, media, state. Broadcast on join/leave/control changes/ready. Guest updates its `participants`, `controlMode`, `bufferingPolicy`, `controlGranted`, `hostMedia` and feeds `state` into the state-adoption path. |
| `MEDIA_INFO` | H→G and G→H | `MediaInfoMsg { media: MediaDescriptor, revision, fromHost }` | Host: session media for `revision` (`fromHost:true`). Guest: its own local descriptor for that revision (`fromHost:false`); host ignores `fromHost:true` or wrong revision. Re-sent (same revision) when the background full BLAKE3 hash finishes (`update_media_metadata`, `session.rs:340-350`). |
| `MEDIA_MATCH` | H→G (unicast) | `MediaMatchMsg { revision, result: MediaMatchResult }` | Host's evaluation of the guest's media, or manual confirmation with `suggestedOffsetMs` as the constant offset. Guest applies offset to the follower only when `timelineCompatible` is true (`guest.rs:548-549`); a host-confirmed `OffsetRequired`/`Unverified` arrives with `timelineCompatible: true`. |
| `CLOCK_SYNC_REQUEST` | G→H | `ClockSyncRequest { t0 }` | Answered by the **server task** directly (no runtime hop): `t1` and `t2` are read from the host clock function back-to-back. |
| `CLOCK_SYNC_RESPONSE` | S→G | `ClockSyncResponse { t0, t1, t2, requestIdLen }` | Echo of `t0`, host receive/send times. `requestIdLen` is always `0` (vestigial; correlation is by `t0`, see §7.4). |
| `USER_INTENT` | G→H | `UserIntentMsg { intent: UserIntent }` | Guest request. Host validates against control mode and media, then feeds `SessionAuthority::handle_intent`. |
| `PREPARE` | H→G | `PrepareMsg { prep: PrepareRequest }` | Barrier preparation request (also drives the host's own local player). |
| `READY` | G→H | `ReadyMsg { prepId, mediaRevision, positionMs, bufferedMs?, ready }` | Device reports ready (or declines with `ready:false`). |
| `NOT_READY` | G→H | `NotReadyMsg { prepId, mediaRevision, reason }` | Device explicitly declines; aborts the barrier. |
| `SCHEDULE_PLAY` | H→G | `ScheduledCommandMsg { command }` | Scheduled `Play`/`Resume` (also used for `LoadMedia`, which the authority never schedules). |
| `SCHEDULE_PAUSE` | H→G | `ScheduledCommandMsg` | Usually `executeAtHostMs == now`, `countdownMs == 0` (immediate pause). |
| `SEEK` | H→G | `ScheduledCommandMsg` | Scheduled seek. |
| `RATE_CHANGE` | H→G | `ScheduledCommandMsg` | Scheduled rate change. |
| `BUFFERING_STARTED` | G→H | `BufferingNotice { mediaRevision, positionMs, bufferedMs?, seq, ready:false }` | Guest stalled. `seq` (inside the notice) is always sent as `0` by the runtime; the envelope `seq` is the real sequence. |
| `BUFFERING_ENDED` | G→H | `BufferingNotice { …, ready }` | Guest recovered (or re-stalled with `ready:false`). |
| `STATE_SNAPSHOT` | H→G | `StateSnapshot { state, hostTimeMs, ackedCommandId? }` | Authoritative `PlaybackState` plus host time at send and the last issued command id. Sent on every authoritative change and every 1 s as a heartbeat (`tick`, `session.rs:1414-1419`). |
| `TELEMETRY` | G→H | `TelemetryMsg` | 1 Hz guest status: position, rate, `sentAtHostMs` (guest's clock-converted host time at production), buffered, buffering, dropped frames, hwdec, `playerState`, `mediaRevision`, `lastCommandId`, `lastSeq`. Host converts to `PartnerTelemetry` by adding `receivedHostMs`. |
| `HEARTBEAT` | G→H | `HeartbeatMsg { sentAtMs }` | Keep-alive; server answers with `ACK`. `sentAtMs` is the guest's system wall clock and is not used for sync. |
| `ACK` | S→G | `AckMsg { ackId, seqAcked?, status, detail? }` | `ackId` = the acknowledged envelope's `id`. Sent for duplicate messages (`status: duplicate`) and heartbeats (`status: ok`). |
| `CANCEL` | H→G (broadcast) | `CancelMsg { targetCommandId?, prepId?, reason }` | Cancels a pending scheduled command and/or an open barrier. Either or both ids may be set. |
| `RESYNC_REQUEST` | G→H | `ResyncRequest { mediaRevision, currentPositionMs, reason }` | Guest asks to be pulled back onto the timeline. |
| `ERROR` | S→G or H→G | `ProtocolError { code, message, fatal }` | Fatal errors close the client connection (`client.rs:250-256`). |
| `SESSION_END` | H→G / S→G | `SessionEndMsg { reason }` | Host ended session (`reason` e.g. `kicked`, `host_closed`, or the host's end reason). Server `shutdown()` sends `host_closed` to every connection. |
| `HOST_TRANSFER` | H→G and G→H | `HostTransferMsg { phase, newEpoch, newHostDeviceId, state?, handoff?, reason? }` | Authority hand-off between the host and one chosen guest: phases `propose`, `accept`, `commit`, `abort`; see §5.12. |
| `REACTION` | H→G (broadcast) | `ReactionMsg { kind, positionMs, fromName? }` | Emoji reaction broadcast by the authority; the guest UI shows it. Guest-sent `USER_INTENT::Reaction` is converted by the host into `Reaction` (see §5.5). |
| `CHAT` | H→G (broadcast) | `ChatMsg { text, fromName?, fromDeviceId? }` | Plain-text chat relayed by the authority (1–500 chars, control/bidi chars rejected, cleaned with `clean_chat_text`, per-device rate limit 400 ms / 5 per 5 s). Identity is always filled by the authority from the authenticated connection; never persisted or logged. Guest-sent `USER_INTENT::Chat { text }` is converted by the host into `Chat` (see §5.5). |

### 5.3 `PlaybackState` (inside `STATE_SNAPSHOT`, `AUTH_RESULT`, `SESSION_INFO`)

`state.rs:143-168` (camelCase):

| Field | Meaning |
|---|---|
| `sessionId`, `epoch` | identity of the authority generation |
| `mediaId` | `"{sessionId}-r{mediaRevision}"` after `set_media` (`session.rs:415`) |
| `mediaRevision` | incremented whenever the host loads/changes the session media (`set_media`, `session.rs:404`) |
| `stateRevision` | incremented on every **authoritative change** (`bump()`, `commit_scheduled`, …); the follower adopts a state only if `stateRevision` increases (or media changes) |
| `sequence` | broadcast counter; incremented on every authoritative change **and** on every periodic 1 s broadcast (`session.rs:1415-1419`) |
| `phase` | `PlaybackPhase` of the target timeline (in effect at/after `current.startHostMs`) |
| `current` | `TimelineSegment { startHostMs, positionMs, rate, playing }` — the post-command (or current) timeline |
| `previous` | timeline in effect before a pending scheduled transition |
| `interimPhase` | phase reported while a scheduled transition is still pending (`phase_at` before `current.startHostMs`) |
| `baseRate` | user-selected rate, never includes drift correction |
| `scheduled` | `Option<ScheduledCommand>` pending command (see §5.4) |
| `buffering` | `BufferingInfo { startedHostMs, deviceId, deviceName?, positionMs, bufferedMs?, waitingFor[] }` while in Strict buffering wait |
| `pauseReason` | `PauseInfo { reason, byDeviceId?, byName? }` |
| `durationMs` | media duration if known (positions are clamped to it) |
| `updatedBy` | reserved (not set by current authority code) |
| `controlMode`, `bufferingPolicy` | mirrored session settings |

Timeline evaluation (`PlaybackState`, `state.rs:201-258`):

- `is_pending_at(t)` = `scheduled.is_some() && t < current.startHostMs`.
- `position_at(t)`: while pending, evaluate `previous` (or a frozen fallback at the target); otherwise `current`. `playing` segment: `position + (t - start) * rate`; paused: `position`. Result clamped to `[0, durationMs]`.
- `phase_at(t)`: while pending → `interimPhase` (default `paused`); otherwise `phase`, with `Buffering` resolving to `Playing` once `current.playing && t >= startHostMs`, and `Playing` resolving to `Paused` if `!current.playing`.

### 5.4 `ScheduledCommand`

`state.rs:83-101`. Every device executes the command at the same **host-time** instant.

| Field | Meaning |
|---|---|
| `commandId` | `cmd-` + base64url(9 bytes); the execution-dedup key |
| `sequence` | host command sequence (1, 2, 3 … per session, `SessionAuthority::next_sequence`); strictly increasing |
| `sessionEpoch` | must equal the follower's adopted epoch or the command is rejected as stale |
| `mediaRevision` | media revision the command applies to |
| `stateRevision` | the `stateRevision` the command produces |
| `action` | `play`, `resume`, `pause`, `seek`, `set_rate`, `load_media` |
| `targetPositionMs` | target position (session coordinates) |
| `playbackRate` | base rate in effect after execution |
| `executeAtHostMs` | host-time instant (ms) at which every device executes |
| `countdownMs` | cinematic countdown shown before execution (0 = none, e.g. pause/seek/rate) |
| `issuedBy`, `issuedByName`, `reason` | attribution and reason strings (`"pause"`, `"intermission"`, `"buffering"`, `"ended"`, `"resume_after_buffering"`, …) |

`Resume` is only produced internally; on the wire it is carried by `SCHEDULE_PLAY`
(`command_message`, `session.rs:1443-1450`). `LoadMedia` is defined but never scheduled.

### 5.5 `UserIntent` (inside `USER_INTENT`)

`protocol.rs:375-405`, tagged by `intent` in snake_case:

| Intent | `affects_playback()` | Host handling (`SessionAuthority::handle_intent`, `session.rs:724-807`) |
|---|---|---|
| `play` | yes | barrier (`start_playback`, or `resume` if phase is Buffering) when guests connected; immediate `PLAY` (commit + `local_lead_ms`) with no guests |
| `pause` | yes | immediate `SCHEDULE_PAUSE` (`countdownMs:0`), `pauseReason: user`; cancels barrier/pending |
| `toggle_play` | yes | `pause` if `phase_at(now) == playing`, else `play` |
| `seek { position_ms }` | yes | rejected with `PositionOutOfRange` if outside `[0, 3_600_000_000]`; clamps to duration; barrier `seek` if guests are connected and playback was running (or Preparing), else immediate `SEEK` (exec at `now + lead`) |
| `seek_by { delta_ms }` | yes | `seek` to `position_at(now) + delta_ms` |
| `set_rate { rate }` | yes | rejected `RateOutOfRange` outside `[0.25, 4.0]`; barrier `rate_change` if guests connected and currently playing and no barrier open, else immediate `RATE_CHANGE` |
| `request_control` | no | host-only: ignored; guest: local notice (`ControlRequested`) → host UI |
| `release_control` | no | guest: clears `controlGranted` and broadcasts `SESSION_INFO` |
| `reaction { kind }` | no | kind is filtered to alphanumerics, ≤16 chars; authority broadcasts `REACTION` with current position and sender name. No permission check. |
| `ready_to_resume` | no | host-only: produces a local notice; no protocol effect |
| `intermission` | yes | handled exactly as `pause` with `pauseReason: intermission` and command `reason: "intermission"`. **There is no dedicated wire message.** |

Permission check for guests (`can_guest_playback`, `session.rs:680-703`):

- `host_only` → playback-affecting intents denied (`NotPermitted`).
- `shared` → allowed.
- `request_control` → playback-affecting intents denied unless the guest has `control_granted` (`ControlNotGranted`).
- `guest_view_only` → playback-affecting intents denied (`ViewOnly`); others allowed.

A denied or malicious message never produces a wire message back to the guest; the host
runtime only raises a local notice/UI panel entry. The guest UI enforces the same rules
client-side before sending (`intents.rs:177-191`).

Additional authority rules (`intent_play`, `session.rs:844-893`):

- Playback-affecting intents need session media (`NoMedia` otherwise).
- `play` while a Play/Resume is already pending is a no-op. A pending `Seek` or `SetRate` is folded into the new Play target.
- `play` while `Ended` → local notice `ended`; while `Idle` → no-op; while already `Playing` → refresh snapshot broadcast.
- With connected guests, `play` is refused if `media_mismatch_blocks_play` (default `true`) and any connected guest's match state is not `Compatible`/`Confirmed`: `MediaIncompatible` for `Incompatible`, `PartnerMediaNotReady` otherwise (`check_partner_media`, `session.rs:705-718`).
- With no connected guests, the host uses immediate commands with `local_lead_ms = 80`.

### 5.6 Message direction rules enforced by the host runtime

`host.rs:556-666` — for `ServerEvent::Message` from an authenticated guest:

| Guest message | Host action |
|---|---|
| `TELEMETRY` | OWD estimate + `authority.handle_telemetry` |
| `READY`, `NOT_READY` | `authority.handle_ready` / `handle_not_ready` |
| `BUFFERING_STARTED`, `BUFFERING_ENDED` | `authority.handle_buffering_started` / `_ended` |
| `USER_INTENT` | `authority.handle_intent` |
| `RESYNC_REQUEST` | `authority.handle_resync_request` |
| `LEAVE` | close conn + `authority.handle_leave` |
| `REACTION` | converted to `handle_intent(UserIntent::Reaction { kind })` |
| `MEDIA_INFO` | only if `fromHost == false`, session has media, and `revision == authority.mediaRevision()` |
| `HOST_TRANSFER` | `handle_guest_transfer_message` (`host.rs`): only the chosen target device may answer (`accept` / `abort`); unsolicited or foreign answers get a non-fatal `ERROR` (§5.12). User intents received while a transfer is in flight are answered with `ERROR transfer_in_progress` (non-fatal) and ignored. |
| `HEARTBEAT` | never reaches the runtime (server answers it) |
| anything else (e.g. `STATE_SNAPSHOT`, `SCHEDULE_PLAY`, `AUTH_RESULT` from a guest) | silently ignored (`_ => {}`) |

Guest runtime handling of host messages (`guest.rs:268-331`): `AUTH_RESULT`, `SESSION_INFO`,
`MEDIA_INFO` (only `fromHost:true`), `MEDIA_MATCH`, `STATE_SNAPSHOT`, `PREPARE`, the four
scheduled-command messages (only when `auth_accepted && clock calibrated`), `CANCEL`,
`CLOCK_SYNC_RESPONSE`, `SESSION_END`, `REACTION`, `ERROR` (shown as notice), and ignores
`HEARTBEAT`/`ACK` and anything else.

### 5.7 `TelemetryMsg` / `PartnerTelemetry`

`protocol.rs:238-283`. Guest→host `TelemetryMsg` has `positionMs` (offset-adjusted back to
session coordinates: `local_position - offset`), `playbackRate`, `sentAtHostMs`,
`bufferedMs?`, `buffering`, `droppedFrames`, `hwdec`, `playerState`, `mediaRevision`,
`lastCommandId?`, `lastSeq`. The host stores it as `PartnerTelemetry` adding
`receivedHostMs` and surfaces `estimated_position(host_now)` = `positionMs + clamp(host_now −
sentAtHostMs, −1000, 5000) * rate` when `playerState == Playing && rate > 0`, else `positionMs`.
Used for the partner-position indicator and for OWD statistics.

### 5.8 `PrepareRequest` / `ReadyMsg` / `NotReadyMsg`

`protocol.rs:183-218`.

- `PrepareRequest { prepId, mediaRevision, action, targetPositionMs, baseRate, deadlineHostMs }`
  — `prepId` = `prep-` + base64url(9 bytes); `deadlineHostMs = now + prep_timeout_ms` (8 000 ms default, `session.rs:49`).
- `ReadyMsg { prepId, mediaRevision, positionMs, bufferedMs?, ready }` — `ready:false` is treated as `NotReadyMsg { reason: "declined" }` (`session.rs:1017-1019`).
- `NotReadyMsg { prepId, mediaRevision, reason }` — reasons produced by the runtimes: `load_failed`, `media_not_loaded`, `live_source_not_supported`, `media_revision_mismatch`, `not_ready`, `declined`.

### 5.9 `ClockSyncResponse`

`protocol.rs:160-171` — see §7. `requestIdLen: u8` is documented in the code as "Id of the
request message being answered (for correlation)" but is hard-coded to `0` (`server.rs:634`) and
never read. The request is correlated via `replyTo` (envelope) and, on the guest runtime, via
`t0` (§7.4).

### 5.10 `CancelMsg`

`protocol.rs:318-324`. Sent broadcast by the host with `targetCommandId` (cancel one pending
command), `prepId` (cancel an open barrier) or both. Reasons produced: `paused`, `ended`,
`media_changed`, `superseded`, `superseded_by_seek`, `buffering`, `timeout`,
`not_ready: <reason>`, `declined`, or the end-session reason. On receipt:
- Host: `follower.cancel_all()` when the authority emits any `Cancel` effect (`host.rs:715-721`).
- Guest: `cancel_command(targetCommandId)` if set, otherwise `cancel_all()`; clears `pending_prep` (`guest.rs:290-306`).

### 5.11 `ProtocolError` codes produced by the server/host

`binary_not_allowed` (non-fatal), `rate_limited` (non-fatal), `too_large` (fatal), `invalid_message`,
`unsupported_version` (fatal), `hello_required`, `missing_seq`, `auth_required`,
`transfer_in_progress`, `no_transfer_in_flight`, `transfer_not_allowed`, `transfer_invalid`
(host runtime during a host transfer, all non-fatal). Any `ERROR` with `fatal: true` makes the
client close and (if `reconnect` is enabled) reconnect.

### 5.12 Host transfer (`HOST_TRANSFER`)

Advanced feature: the host (A) hands authority to one approved, connected guest (B). The old
authority is frozen from the proposal until the commit and the new authority is created only
when B receives the `COMMIT`, so the session never has two authorities.

Payload (`protocol.rs`, camelCase): `HostTransferMsg { phase: "propose" | "accept" | "commit" |
"abort", newEpoch, newHostDeviceId, state?, handoff?, reason? }`. `handoff` is
`HostHandoff { inviteCode, hostName }`. Decode-time validation: `newEpoch` in `1..=1_000_000`,
`handoff.inviteCode` 1–2048 chars, `hostName` ≤ `MAX_NAME_LEN`, `reason` ≤ `MAX_TEXT_LEN`,
`state.currentPositionMs` / rate finite. Core checks: `validate_host_transfer` (a guest checking a
`propose`: target is the receiving device, target ≠ current host, `newEpoch == current + 1`,
optional preview `state.epoch == current`) and `validate_host_transfer_accept` (the host checking
an `accept`: phase, `newHostDeviceId == target`, `newEpoch == current + 1`, non-empty
`handoff.inviteCode`).

1. **Propose (A → B, envelope scoped to the current epoch).** `propose_transfer` (`host.rs`,
   Tauri `host_transfer_propose`): requires no transfer in flight, a live session, B a connected
   guest, and no open barrier. A pauses its own timeline through the normal intent path
   (`UserIntent::Pause` → authoritative `SCHEDULE_PAUSE` with `PauseReason::HostTransfer` to every
   guest) and sends `propose` with `newEpoch = epoch + 1` and a preview of the state. While the
   transfer is in flight the authority is frozen: `USER_INTENT` from any guest is answered with
   non-fatal `ERROR transfer_in_progress` and ignored (`host.rs`).
2. **Answer (B → A).** B validates the `propose` (`validate_host_transfer`) and shows the prompt
   (`TransferUi.phase = "incoming"`, 12 s countdown). `guest_transfer_respond(false)` (or a
   timeout) sends `abort` with reason `declined` / `timeout`. `guest_transfer_respond(true)` lets
   B prepare its own embedded server off the runtime loop (`prepare_transfer_host_async`):
   Tailscale detection, `choose_bind("auto")` (Tailscale → LAN → loopback; never a wildcard or
   public address), ephemeral port, fresh `ServerCtl`, and an invite token issued with
   `issue_invite("مهاجرت میزبان", now, HOST_TRANSFER_MIGRATION_WINDOW_MS + 12 h)` encoded in a
   `BBINV1…` invite code for the same session id. If the server cannot start or is not ready
   within 12 s, B sends `abort` with reason `prepare_failed`. On success B sends `accept` with
   `handoff { inviteCode, hostName }` and `newEpoch` in an envelope of the old epoch.
3. **Commit (A → every guest).** On `accept` A checks the sender is the target, validates with
   `validate_host_transfer_accept`, parses the handoff invite (its session id must equal A's) and
   the epoch. `commit_transfer` then calls `SessionAuthority::commit_transfer_state(now)`: pending
   commands and an open barrier are cancelled (`host_transfer`), the state is frozen at `now` as
   `Paused` with `PauseReason::HostTransfer`, the epoch is bumped (state and authority), revision
   and sequence advance monotonically, and `scheduled` / `interimPhase` / `previous` / `buffering`
   are cleared. A broadcasts `HOST_TRANSFER { phase: "commit", newEpoch, newHostDeviceId: B,
   state: handedState, handoff }` in an envelope still scoped to the *old* epoch (recipients
   advance their epoch guard from the handed state's epoch). Immediately afterwards the old
   authority is destroyed: all guest credentials are revoked, the session record is finished
   (`host_transferred`), the host runtime is dropped. 350 ms later A stops its listener with
   `ServerCtl::shutdown_quiet()` (no `SESSION_END` — guests are migrating, not being dropped);
   250 ms after that A joins B through the handoff invite with the normal guest join path.
4. **Activation (B).** B's server is already listening; connections that arrive before the
   `COMMIT` are buffered (`PendingHostActivation.buffered_joins`). On `commit` addressed to B,
   `activate_transferred_host` silently drops B's old guest client and creates a fresh
   `SessionAuthority` for `(sessionId, newEpoch, B)`, then `restore_after_transfer(media, handed,
   now)` adopts the handed state at the new epoch: the timeline restarts as `Paused` at the
   handed position (`PauseReason::HostTransfer`), the guests' `mediaRevision` is kept (they already
   have that media loaded), and B re-reports its own local media so barriers/scheduling work.
   B records `MigrationState { token, expected: previous guests except B, joined, expiresAt =
   now + 60 s }` and processes the buffered joins. If no `COMMIT` arrives within 20 s of the
   prepared server, the runtime closes it (`transfer_timeout`).
5. **Migration (A and every other guest).** On `commit` without `newHostDeviceId == self`, the
   recipient checks the invite's session id and `newEpoch == current + 1`, parses the handoff
   invite, stores a migration ticket (`TransferUi.phase = "migrating"`), ignores further events
   from the old connection, and ~450 ms later closes it, resets to solo and rejoins with
   `join_async(invite)`. The `JOIN` presents the migration token. The new host admits a `JOIN`
   through that token only while the migration window is open **and** the `device_id` is one of
   the `expected` devices; such a guest is accepted at once without an approval prompt
   (`guest_migrated`) and added to `joined`. When every expected device has joined — or after
   60 s — the token is converted to an ordinary approved token (`tokens.approve`) so migrated
   guests can reconnect with it later. Any other device presenting the token during the window
   goes through the normal join path (pending approval). An `accept`/`commit` whose sender or
   target is not the chosen device is rejected with non-fatal `ERROR transfer_not_allowed` /
   `transfer_invalid`; a guest that cannot validate a `commit` for itself does not activate
   (`transfer_commit_invalid`).
6. **Abort.** `phase: "abort"` with `reason`: `declined` (B refused), `cancelled` (A used
   `host_transfer_cancel` / `cancel_transfer` before B answered), `timeout` (12 s without an
   answer, sent by A), `prepare_failed` (B could not prepare its server), or validation errors
   (`transfer_invalid`, `transfer_invalid_handoff`, `transfer_invalid_epoch` on A). A clears the
   transfer and remains the single host (the timeline stays paused; the host resumes when ready).
   B discards any prepared server. On an abort after preparation, B's pending server is shut down.
7. **Invariants.**
   - At most one authority exists at any instant: A's authority is dropped before A contacts B,
     and B's authority is created only on `COMMIT`. A's pre-started server on B never emits
     protocol events before activation; it only accepts connections (buffered) and answers the
     server-level clock-sync probe.
   - The handed state carries exactly one new epoch (`old + 1`) and the new authority's
     revision/sequence numbers continue strictly above the handed ones.
   - The new host never binds a public or wildcard address: it uses the same `choose_bind`
     policy as a normal host start.
8. **UI surface.** `SessionUi.transfer: TransferUi { phase, newHostDeviceId, newHostName,
   newEpoch, remainingMs, canCancel }`. Host phases: `proposed`, `committing`; guest phases:
   `incoming`, `preparing`, `migrating`. Tauri commands: `host_transfer_propose(deviceId)`,
   `host_transfer_cancel()`, `guest_transfer_respond(accept)`. Notices: `transfer_proposed`,
   `transfer_cancelled`, `transfer_aborted`, `transfer_timeout`, `transfer_invalid_handoff`,
   `transfer_invalid_epoch`, `host_transferred`, `transfer_offer`, `transfer_declined`,
   `transfer_preparing`, `transfer_prepare_failed`, `transfer_migrating`, `transfer_bad_invite`,
   `transfer_commit_invalid`, `transfer_join_failed`, `transfer_completed`, `guest_migrated`,
   `host_transfer_in`.

---

## 6. Ordering, idempotency, replay and stale protection

### 6.1 Envelope `seq` — per connection, per sender (guest → server)

- The client assigns `seq = atomic.fetch_add(1) + 1`, starting at 1, to every runtime-sent
  message and every heartbeat (`client.rs:225, 271`). The counter is shared across
  reconnects and never reset.
- The server keeps one `SeqGuard` per authenticated connection (`server.rs:611-624`;
  `protocol.rs:848-890`): `last_seq` plus a ring of the last 128 `(seq, id)` pairs.
  - `classify(seq, id)` → **Duplicate** if `(seq, id)` is in the ring → server replies
    `ACK {status: duplicate}` and does **not** re-execute.
  - **Stale** if `seq <= last_seq` and not in the ring → frame is silently dropped (no reply).
  - **Fresh** if `seq > last_seq` (or first message) → `commit(seq, id)` and process.
- Messages must carry `seq` after authentication; a missing `seq` yields `ERROR missing_seq`
  and is dropped (`server.rs:612-615`) — it does not advance the guard.
- The guard is committed **before** payload handling, so a fresh frame that is later ignored by
  the runtime still consumes its sequence number.

### 6.2 Host → guest messages

Host-originated envelopes have no `seq` and the guest runtime does not perform sequence checks
on them. Ordering is whatever the per-connection unbounded channel delivers
(`ConnCmd::Send`). Correctness does not depend on delivery order because every snapshot is
self-contained and commands are idempotent by `commandId`.

### 6.3 `stateRevision` / `epoch` (state adoption)

- `PlaybackFollower::on_state` (`engine.rs:172-209`):
  - `state.epoch < follower.epoch` → ignored.
  - `state.epoch > follower.epoch` → scheduler cleared, drift hard-reset, `lastStateRevision = 0`, new epoch adopted.
  - `state.stateRevision < lastStateRevision` → ignored.
  - `state.stateRevision == lastStateRevision && mediaRevision unchanged` → ignored (periodic snapshots with the same revision are not re-adopted).
  - media revision change → `scheduler.cancel_all()`, `drift.reset()`.
  - Otherwise the state is adopted; only the command currently listed in `state.scheduled` is kept in the scheduler (`retain_only`), and it is queued with `schedule()`.
- Guest runtime (`on_state`, `guest.rs:403-460`) applies the same epoch / revision checks
  before handing the state to the follower, and **only adopts while the shared clock is
  calibrated**; before calibration snapshots are stored in `GuestRuntime.state` and adopted
  later by `tick_guest` once calibrated.
- `on_command` (guest) rejects commands whose `sessionEpoch` differs from the adopted epoch.
- `PlaybackState::stateRevision` is bumped by the authority on every change (and only then);
  `sequence` is bumped on changes and on the 1 s periodic snapshot so that a duplicate
  suppression scheme could exist — currently the guest does not use `sequence` for dedup.

### 6.4 Command execution — exactly once, in order

`CommandScheduler` (`scheduler.rs:20-143`) and `CommandDedup` (`protocol.rs:894-930`, capacity 64
recent ids):

| Operation | Behaviour |
|---|---|
| `schedule(cmd, now)` | `Duplicate` if the id is pending or already applied; `StaleSequence` if `last_sequence > 0 && cmd.sequence <= last_sequence`; if `executeAtHostMs <= now` → records id as applied and returns `DueNow` (caller applies immediately); else stores and returns `Scheduled`. `last_sequence` is updated to `cmd.sequence`. |
| `due(now)` | Removes and returns all pending commands with `executeAtHostMs <= now`, recording each id (a command already applied is skipped), sorted by `executeAtHostMs` then `sequence`. |
| `next_deadline()` | Minimum `executeAtHostMs` of pending commands; the runtime sleeps exactly until then (`runtime/mod.rs:71-83`, 1 ms floor). |
| `cancel(id)` | Removes pending command and records the id as applied so a late duplicate can never execute. |
| `retain_only(keep)` | Cancels (and records) every pending command except `keep`. Used when a newer snapshot names a different pending command. |
| `clear()` | Full reset (new epoch/session/media change): pending, applied ids and `last_sequence`. |

The follower executes due commands and returns `PlayerCommand`s; drift correction and
reconciliation are skipped for the poll in which a command executed (`engine.rs:280-295`).

### 6.5 Ready barrier — stale/duplicate protection

`ReadyBarrier` (`barrier.rs:39-152`), keyed by `prepId` + `mediaRevision`:

| `mark_ready` verdict | Condition |
|---|---|
| `Closed` | barrier cancelled/closed, or `now > deadline` |
| `Stale("prep_id_mismatch")` | report `prepId` ≠ barrier `prepId` |
| `Stale("media_revision_mismatch")` | report `mediaRevision` ≠ barrier revision |
| `UnknownDevice` | device not in `required` |
| `Duplicate` | device already reported for this barrier |
| `Recorded` | stored; more devices missing |
| `Complete` | stored; `ready.len() == required.len()` → barrier closed |

`mark_declined` checks `cancelled/closed`, `prepId`, `mediaRevision`, `required`; on success it
sets `cancelled` and returns `Declined`. A guest that leaves is removed from `required` and
`ready`; the barrier completes if that empties the missing set (`remove_device`).
`required` = host + all currently connected guests at barrier start (`required_devices`,
`session.rs:817-821`). A guest that joins while a barrier is open is **not** added to it; if it is
already in `required` it receives the `PREPARE` on join (`session.rs:579-593`).

---

## 7. Clock synchronization

### 7.1 Four-timestamp exchange (NTP-like)

Guest → host `CLOCK_SYNC_REQUEST { t0 }`; the server task reads host time twice and replies
`CLOCK_SYNC_RESPONSE { t0, t1, t2, requestIdLen: 0 }`. The guest stamps `t3` on receipt. All
guest timestamps are **local monotonic ms** (`inner.mono_ms()`); `t1`/`t2` are host time
(`stable_wall_ms()` of the host's `ClockManager`, i.e. monotonic-derived host time that never
jumps with the system clock, `host.rs:153-154`, `clock.rs:92-94`).

```text
t0 = guest send (local mono)        t1 = host receive (host time)
t2 = host send    (host time)       t3 = guest receive (local mono)

RTT        = max(0, (t3 - t0) - (t2 - t1))
offset     = ((t1 - t0) + (t2 - t3)) / 2        // host_time - local_time
host(t)    = t + offset                         // SharedClock::host_now
local(h)   = h - offset                         // SharedClock::local_from_host
```

Source: `ClockSample::{rtt_ms, offset_ms}` (`clock_sync.rs:32-40`). `t2 - t1` is effectively
zero in the server implementation (two back-to-back clock reads).

### 7.2 Sample acceptance and filtering (`SharedClock::add_sample`, `clock_sync.rs:183-250`)

1. **Sanity** (`is_sane`, `clock_sync.rs:42-52`): all finite, `t3 >= t0`, `t2 >= t1`, `RTT ≤ 10 000 ms`, `|offset| ≤ 4 102 444 800 000`. Otherwise `Rejected("insane_sample")`.
2. **Outlier filter**: if the window is non-empty and `rtt > best_rtt_in_window * 2.5 + 5.0` → `Outlier("rtt_outlier")` (not stored, jitter not updated). Thresholds: `outlier_rtt_factor = 2.5`, `outlier_rtt_slack_ms = 5.0` (`clock_sync.rs:89-90`).
3. **Jitter** (RFC 3550 style EWMA over consecutive accepted RTTs): `jitter += (|rtt - prev_rtt| - jitter) / 16` (`clock_sync.rs:195-199`).
4. Sample appended to a sliding window of `max_samples = 24` (`DEFAULT_MAX_SAMPLES`, `clock_sync.rs:18`).
5. **Reference sample** = lowest-RTT sample in the window (ties pick the newest) (`clock_sync.rs:206-213`).
6. `min_rtt` = minimum of the reference RTT and the historical `min_rtt` (so it only ever decreases for the lifetime of the estimator; `reset()` clears it).
7. **Dispersion** = `(max − min) / 2` of `offset` over samples with `rtt <= min_rtt * 1.5 + 2.0` (`clock_sync.rs:217-226`).
8. **Offset update**:
   - Not yet calibrated: `offset = reference.offset`; becomes `Calibrated` when `accepted_count >= init_samples = 10` (`DEFAULT_INIT_SAMPLES`, `clock_sync.rs:17`).
   - Calibrated: `delta = reference.offset − offset`; if `|delta| > reseed_threshold_ms = 250` → immediate re-seed (`Reseeded`) and `reseed_count += 1`; otherwise `offset += clamp(delta, −10, +10)` ms per accepted sample (`max_step_per_sample_ms = 10.0`) (`clock_sync.rs:239-249`).

Config defaults: `clock_sync.rs:84-95`.

### 7.3 Uncertainty

`SharedClock::uncertainty_ms` (`clock_sync.rs:157-163`):

```text
if no samples:            1000.0 ms
else:  max(min_rtt / 2 + jitter / 2 + dispersion, 3.0) ms
```

`rtt_ms()` returns the historical `min_rtt` (0 if none). `uncertainty_ms()` is part of the
`NetworkQuality` the host feeds into lead-time computation (§8.1) and is shown to the guest
("clock calibrated, ±N ms", `guest.rs:619-626`).

### 7.4 Probe schedule and correlation (guest runtime, `guest.rs:596-633`, `482-506`)

- The guest sends probes only when `connected && auth_accepted` (`tick_guest` guard).
- After an accepted `AUTH_RESULT` (or epoch change) it sends a **burst of 12 probes**, one every 120 ms, then one probe every **20 000 ms** thereafter (`clock_burst_remaining = 12`, `next_clock_probe_ms`). While uncalibrated it restarts another 12-probe burst 200 ms after the previous one is exhausted. At most 24 probes may be outstanding; unanswered probes older than 15 000 ms are purged.
- Correlation: the guest stores probes in `HashMap<String, f64>` keyed by `t0.to_bits().to_string()`. On `CLOCK_SYNC_RESPONSE` it looks up `r.t0.to_bits()`; unknown/stale responses are ignored (`guest.rs:483-491`). The envelope `replyTo` is not checked.
- Accepted samples are recorded in diagnostics as RTT samples (`diag.record_rtt`).
- `SharedClock::reset()` is called on every accepted `AUTH_RESULT` (`guest.rs:373`) and on an epoch change in `on_state` (`guest.rs:446-448`); queued probes are cleared on disconnect (`guest.rs:222`) and on a new epoch (`guest.rs:426`).
- Host side: the host does not run a clock estimator for itself; its `hostTimeMs` in snapshots is its own `stable_wall_ms()`. Host `clockOffsetMs` in the UI is reported as `0`.

### 7.5 Host-side network quality (used for lead time)

`tick_host` (`host.rs:900-911`) runs every 1 s:
`rtt = 2 * owd_ewma_ms`, `jitter = 2 * owd_jitter_ms`, `uncertainty = max(owd_ewma_ms + 10, 10)`,
where OWD is derived from guest `TELEMETRY.sentAtHostMs`:
`owd = clamp(host_now - sentAtHostMs, 0, 10_000)`; EWMA with α = 1/8, OWD jitter EWMA with α = 1/8
(`host.rs:559-575`). With no guest telemetry these are 0, and `uncertainty_ms = 10.0`
(`NetworkQuality::default`, `session.rs:66-70`).

---

## 8. Scheduling, lead time and the Ready barrier

### 8.1 Lead time

`compute_lead_ms(rtt, jitter, uncertainty, cfg)` (`sync/mod.rs:37-45`):

```text
raw     = base_margin_ms + per_rtt*rtt + per_jitter*jitter + per_uncertainty*uncertainty
rounded = ceil(raw / step_ms) * step_ms
lead    = clamp(rounded, min_ms, max_ms)
```

`LeadConfig::default` (`sync/mod.rs:31`): `base_margin_ms = 250`, `per_rtt = 1.0`,
`per_jitter = 3.0`, `per_uncertainty = 2.0`, `step_ms = 50`, `min_ms = 100`, `max_ms = 5000`.
All terms are clamped at ≥ 0. `Preferences::lead_config()` currently returns the defaults
unchanged (`types.rs:141-143`).

When no guest is connected the host uses `local_lead_ms = 80` instead (`session.rs:48`,
`306-311`).

### 8.2 When is a barrier used, and the execution instant

| Trigger | Guests connected | No guests |
|---|---|---|
| `play` | barrier `start_playback` (or `resume` if phase is Buffering) | immediate `play`/`resume`, exec `now + 80 ms` |
| `seek` while playing/preparing | barrier `seek` | immediate `seek`, exec `now + 80 ms` |
| `seek` while paused | immediate `seek`, exec `now + lead` | same |
| `set_rate` while playing and no barrier open | barrier `rate_change` | immediate `set_rate` |
| `set_rate` otherwise (paused, or a barrier is already open) | immediate `set_rate`, exec `now + lead` | |
| `pause` / `intermission` | immediate `SCHEDULE_PAUSE`, exec `now`, `countdownMs: 0` | same |
| buffering resume (Strict) | barrier `resume` (`after_buffering`) | immediate `resume`, exec `now + 80 ms` |
| resync request while playing, no barrier/pending | barrier `seek` to `position_at(now)` | – (ignored with no guests) |
| host playback ended | immediate `SCHEDULE_PAUSE` at `now`, phase `Ended`, reason `ended` | same |

Barrier completion (`finish_barrier`, `session.rs:1082-1126`):

| Barrier action | Wire message | `countdownMs` | `executeAtHostMs` |
|---|---|---|---|
| `start_playback`, `resume` | `SCHEDULE_PLAY` (`CommandAction::Play`) | `network_countdown_ms` (default 3 000, or the preference) — `barrier_resume_countdown_ms` (3 000) when `after_buffering` | `now + compute_lead_ms + countdownMs` |
| `seek` | `SEEK` | 0 | `now + lead` |
| `rate_change`, `hold` | `RATE_CHANGE` | 0 | `now + lead` |

`command_from_barrier` (`barrier.rs:156-192`) builds the command; the authority then overwrites
`action` to `CommandAction::Play` for start/resume (`session.rs:1110`).

After committing, the authority sends the command message, then `STATE_SNAPSHOT` (with
`scheduled` set), and emits `LocalCommand` so the host's own player executes the same command at
the same instant.

### 8.3 Barrier lifecycle

1. `start_barrier` (`session.rs:966-1010`): cancels any open barrier/pending command
   (`Cancel` with reason `superseded`), freezes the timeline at the target
   (`phase = Preparing`, `current = {now, target, base_rate, playing:false}`), bumps revision,
   broadcasts `PREPARE`, `STATE_SNAPSHOT`, and notifies the host runtime (`LocalPrepare`,
   `BarrierStarted`).
2. Each required device prepares locally (guest: pause + exact seek to `target + offset` unless
   `hold`, `guest.rs:562-584`; host: same, `host.rs:769-785`) and reports `READY` or `NOT_READY`
   once its player is settled (`Paused|Ready|Playing`, not loading/buffering/seeking, and within
   400 ms of target for guests / 350 ms for the host, or the source is not seekable).
3. `SessionAuthority::handle_ready` (`session.rs:1013-1050`): `Complete` → `finish_barrier`;
   `Declined` (explicit `ready:false` or `NOT_READY` matching the prep) → `fail_barrier`
   (broadcast `Cancel {prepId, reason}`, revert to `Paused` at the target with
   `pauseReason: BarrierFailed`, bump revision, snapshot). `Duplicate`, `Stale`, `Closed`,
   `UnknownDevice` are ignored.
4. `tick` checks expiry every tick (`session.rs:1380-1384`): `now > deadline` → `fail_barrier`
   with reason `timeout` and the missing device ids. The guest stops waiting for a prep whose
   deadline passed by more than 1.5 s (`guest.rs:679-684`).
5. A guest leaving removes it from the barrier; if that completes the barrier, it finishes
   immediately (`session.rs:610-620`).

`PrepareAction::Hold` exists and is accepted by both runtimes (a device without local media can
satisfy `hold`), but the authority never issues it.

### 8.4 Resulting timelines (`resulting_segment`, `session.rs:1129-1143`)

| Action | Resulting segment at `exec = executeAtHostMs` |
|---|---|
| `Play`/`Resume` | `{exec, target, rate, playing:true}` |
| `Seek` | `{exec, target, rate, playing: was_playing}` |
| `SetRate` | `{exec, position_at(exec), rate, playing: was_playing}` (continuous timeline) |
| `Pause` | `{exec, target, rate, playing:false}` |
| `LoadMedia` | `{exec, target, rate, playing:false}` (unused) |

`commit_scheduled` (`state.rs:281-297`) snapshots what is in effect at `now` into `previous`,
stores `interimPhase`, installs the new `current`, sets `base_rate`, increments `state_revision`
and `sequence`. `settle(now)` drops `previous`/`interimPhase`/`scheduled` once `now >= executeAt`.
`settle_to_pre_command(now)` (used when a not-yet-executed command is cancelled) re-anchors the
previous timeline at `now`. `freeze_paused` commits an immediate pause, clearing any pending
command.

### 8.5 Periodic broadcast

`SessionAuthority::tick` (`session.rs:1373-1421`) should run at least every ~250 ms; the host
runtime calls it on each 40 ms tick. Every `state_broadcast_interval_ms = 1000` ms it bumps
`state.sequence` and broadcasts `STATE_SNAPSHOT`. The same tick performs barrier timeout,
command settling, degraded detection and the stuck-buffering notice.

---

## 9. Drift correction

Implemented by `DriftController` (`crates/cinema-core/src/sync/drift.rs`) and driven by
`PlaybackFollower::poll` (`engine.rs:332-370`) with `drift_ms = local_position − target_position`
(positive = local playback is ahead).

### 9.1 Parameters

Defaults in `DriftConfig::default`, `crates/cinema-core/src/sync/drift.rs:30-42`:

| Parameter | Default | Line | Meaning |
|---|---|---|---|
| `deadband_ms` | 100.0 | `drift.rs:33` | Enter soft correction when `|drift| > deadband_ms` |
| `exit_deadband_ms` | 60.0 | `drift.rs:34` | Leave soft correction when `|drift| < exit_deadband_ms` (hysteresis) |
| `soft_max_ms` | 700.0 | `drift.rs:35` | Drift at which soft correction reaches the maximum rate change |
| `hard_threshold_ms` | 1_200.0 | `drift.rs:36` | Hard resync threshold (only if the source is seekable) |
| `hard_sustain_ms` | 800.0 | `drift.rs:37` | Drift must stay ≥ hard threshold this long before seeking |
| `max_rate_correction` | 0.03 | `drift.rs:38` | Max relative rate change (±3 %) |
| `resync_cooldown_ms` | 4_000.0 | `drift.rs:39` | No corrections at all for this long after a hard resync |

User-overridable subset (`Preferences` in `src-tauri/src/types.rs`): `deadbandMs` (default 100),
`softMaxMs` (700), `hardResyncMs` (1 200), `maxRateCorrection` (0.03) (`types.rs:97-100`).
`Preferences::sanitize` clamps: `deadbandMs` ∈ [30, 400]; `softMaxMs` ∈ [deadband+100, 2000];
`hardResyncMs` ∈ [softMax+100, 5000]; `maxRateCorrection` ∈ [0, 0.08] (`types.rs:117-120`).
`Preferences::drift_config()` (`types.rs:129-139`) maps them onto `DriftConfig`, deriving
`exit_deadband_ms = clamp(deadband * 0.6, 10, deadband − 10)` and keeping `hard_sustain_ms` and
`resync_cooldown_ms` at the crate defaults. It is applied when `CoreState` is created
(`state.rs:352`, `367`) and on every `set_prefs` (`commands.rs:478-480`).

### 9.2 Algorithm (`DriftController::update`, `drift.rs:164-246`)

1. **Not in steady playback** (`!playing || buffering || seeking || !ready` or non-finite drift):
   mode → `Normal`, hard timer cleared, return `hold(base_rate)` (correction 0; emits `SetRate(base_rate)` only if the last emitted rate differs by > 1e-4).
2. **Cooldown**: if `now < cooldown_until`, `hold(base_rate)`.
3. **Hard resync**: if `|drift| ≥ hard_threshold_ms && source_seekable`, start/keep a timer; if the condition has held for `hard_sustain_ms`, reset mode/correction, set `cooldown_until = now + resync_cooldown_ms`, increment `hard_resyncs`, and return `HardResync { target_position_ms }` (the follower turns it into `PlayerCommand::Seek`). If `|drift|` drops below the threshold or the source is not seekable, the timer resets. A non-seekable source never hard-resyncs (it only soft-corrects).
4. **Hysteresis**: `Normal → Soft` when `|drift| > deadband_ms`; `Soft → Normal` when `|drift| < exit_deadband_ms`.
5. **Soft correction shape** (`drift.rs:228-235`): in `Soft` mode,
   `norm = clamp((|drift| − exit_deadband)/(soft_max − exit_deadband), 0, 1)`;
   `shape = norm² (3 − 2·norm)` (smoothstep); `correction = −sign(drift) · max_rate_correction · shape`.
   `rate = clamp(base_rate · (1 + correction), 0.25, 4.0)`. A `SetRate` command is emitted only
   when the new rate differs from the last emitted rate by more than 2e-4 (`drift.rs:238-244`).
   Correction is always relative to the user's base rate and is never written back to `base_rate`.
6. `reset()` clears mode, active correction, hard timer and **cooldown** (called on a due
   command, `on_prepare`, offset change, media change, buffering resume). `hard_reset()` also
   resets the last emitted rate (used on epoch change / follower reset).

### 9.3 Follower reconciliation thresholds

`crates/cinema-core/src/sync/engine.rs`:

| Constant / threshold | Value | Line | Use |
|---|---|---|---|
| `PAUSE_ALIGN_THRESHOLD_MS` | 120 ms | `engine.rs:17` | Paused local + paused target: seek if further away |
| `PLAY_ALIGN_THRESHOLD_MS` | 150 ms | `engine.rs:19` | Resume a paused/ready local: combine `Play` with `seek_to` if further away; also threshold for `Play`/`Resume` command application |
| `SEEK_EPSILON_MS` | 15 ms | `engine.rs:21` | Minimum difference before a `Seek` command issues a seek |
| Pause command alignment | 250 ms | `engine.rs:262` | `Pause` command followed by `Seek` when seekable and off by > 250 ms |
| Target becomes paused while local playing | 250 ms | `engine.rs:376` | `Pause` + `Seek` |
| Hard resync | `DriftConfig::hard_threshold_ms` | `drift.rs:36` | See §9.2 |

While a scheduled transition is pending or any command is pending in the scheduler, the
follower does not reconcile or drift-correct (`engine.rs:316-321`).

---

## 10. Buffering

`BufferingPolicy` (`protocol.rs:48-67`) is a host session setting (`BUFFERING_STARTED` /
`BUFFERING_ENDED` from guests, host runtime also reports its own stalls, `runtime/mod.rs:360-435`).

- **Strict** (default): when a device reports `BUFFERING_STARTED` for the current media revision,
  the authority freezes the whole session at `position_at(now)` (`phase: Buffering`,
  `pauseReason: Buffering`, `buffering.waitingFor: [device]`), cancels any barrier/pending
  command, bumps revision and broadcasts `SCHEDULE_PAUSE` (exec `now`, reason `"buffering"`) and
  `STATE_SNAPSHOT`. Additional stalled devices are appended to `waitingFor`
  (`session.rs:1216-1224`). When a `BUFFERING_ENDED` arrives with `ready:true` while phase is
  `Buffering`, the authority calls `start_resume_after_buffering`, which starts a `resume`
  barrier with `after_buffering = true`; the state keeps showing `interimPhase: Buffering`
  while devices prepare (`session.rs:1298-1313`), and the resulting command uses
  `barrier_resume_countdown_ms`. If the stalled device leaves, the wait ends and the resume
  barrier starts (`session.rs:622-630`). A wait longer than `buffer_wait_notice_ms = 30 000`
  raises a local "stuck" notice (`session.rs:52`, `1405-1412`).
- **Independent**: `BUFFERING_STARTED` only raises a local notice (`partner_buffering`);
  `BUFFERING_ENDED` is ignored; other devices keep playing and the stalled device catches up via
  the follower.

> Implementation note: `handle_buffering_ended` does not consult `buffering.waiting_for`; the
> first device that reports `ready:true` starts the resume barrier even if other listed devices
> are still stalled, and `guest_left` does not remove a departing device from `waitingFor` when
> other devices remain.

---

## 11. Reconnect and snapshot recovery

### 11.1 Backoff

`backoff_delay_ms(attempt, base_ms, cap_ms, rng)` (`sync/mod.rs:48-52`):

```text
exp   = min(base_ms * 2^min(attempt, 20), cap_ms)
delay = floor(exp * rng)            // rng uniform in [0, 1): "full jitter"
```

Client call (`client.rs:301-303`): `attempt` starts at 1 (incremented before use), so the first
retry uses exponent 0; `base_backoff_ms = 500`, `max_backoff_ms = 15_000`
(`ClientConfig::new`, `client.rs:47-48`), and the result is floored at 50 ms. There is no
attempt cap — the client retries indefinitely while `reconnect = true` (the guest runtime
always sets it, `guest.rs:72`). Each failed connect attempt also emits `Disconnected`; connect
attempts have `connect_timeout_ms = 6 000` (`client.rs:49`).

### 11.2 What happens on disconnect / reconnect

- **Any disconnect with `reconnect = true`** (`guest.rs:210-236`): follower reset; `connected =
  false`, `auth_accepted = false`, `pending_approval = false`, `pending_prep` cleared, clock
  probes cleared; session phase → `Reconnecting`. Commands queued for send while offline are
  drained and dropped by the client task (`client.rs:308-315`); the runtime resynchronises from
  the next snapshot.
- **Reconnect**: client dials again with the same `token` and `device_id`, sends `HELLO` +
  `AUTH` (`lastStateRevision: null`). The server runs `bind_device` (token must be Approved or
  the host must approve it again if still pending / auto-approve is on) and emits
  `JoinRequest { reconnect: true }`. The host accepts approved tokens without a UI prompt.
- **After acceptance**, the host sends the reconnecting guest (in order): `AUTH_RESULT`, then
  `MEDIA_INFO` (if the session has media), `STATE_SNAPSHOT`, `PREPARE` if a barrier is open and
  the device is in its required set, and a broadcast `SESSION_INFO` (`host.rs:382-401`,
  `session.rs:575-596`).
- **Guest recovery** (`guest.rs:337-386`, `403-460`, `635-647`): resets `SharedClock` and the
  follower, clears `last_state_revision`, adopts the `AuthResult.state`, starts a 12-probe clock
  burst, then adopts the latest stored snapshot once the clock is calibrated. The follower
  then reconciles the local player to the authoritative timeline (seek/play/pause as needed)
  without any state diff.
- **Media recovery**: if the guest already has the right local file loaded it re-sends
  `MEDIA_INFO {fromHost:false}` after `AUTH_RESULT`/`MEDIA_INFO` (`guest.rs:376-378`,
  `media.rs:428-448`); the host re-evaluates the match.
- **Host side**: a disconnected guest is marked `connected:false`, `ready:false`,
  `control_granted:false`; removed from any open barrier (possibly completing it) and from a
  Strict buffering wait if it was the only one waited for; `SESSION_INFO` is broadcast
  (`session.rs:600-634`).
- **Degraded**:
  - Host: any connected guest silent (no telemetry/heartbeat/ready/… activity updating
    `last_seen_host_ms`) for more than `degraded_after_ms = 6 000` sets `degraded = true` and
    emits `SessionDegraded` (`session.rs:51`, `1393-1402`).
  - Guest: a snapshot older than 6 000 ms (host time) makes the derived session phase `Degraded`
    (`guest.rs:780-783`). There is no automatic disconnect on stale snapshots beyond the client's
    9 s idle timeout.

### 11.3 Recovery invariants

- A follower never goes backwards in `stateRevision` within an epoch, and resets cleanly on a
  higher epoch.
- A command is executed at most once per (`commandId`) per follower lifetime (64-id memory);
  after `reset()`/epoch change the memory is cleared, but the next snapshot's `stateRevision`
  governs whether old commands can resurface (they cannot: a command appears in `scheduled` only
  while pending).
- `CANCEL` records the cancelled id as applied on the receiver so a late copy cannot execute.

---

## 12. Invite tokens, credentials and sessions

### 12.1 Token and credential model (`crates/cinema-net/src/server.rs:38-196`)

- Tokens are 256-bit random values: 32 bytes base64url-no-pad (43 chars) from `OsRng`
  (`ids.rs:36-39`). Session ids are `BB-XXXX-XXXX` (8 chars from a 32-symbol alphabet, ≈ 40
  bits; `ids.rs:30-34`). Device ids are `dev-` + 10 lowercase symbols (`ids.rs:41-43`).
- `TokenStore` is **in-memory only** (never persisted, never logged; `server.rs:64-68`):
  `HashMap<token, Credential>`. `Credential { deviceId?, name, status, createdMs, expiresAtMs,
  isHost }`. `is_host` is never set to `true` by any constructor (no host token exists).
- Status: `PendingApproval` (fresh invite), `Approved` (accepted by host or auto-approve),
  `Revoked`.
- Operations: `issue_invite(nameHint, now, ttl)` → PendingApproval, `deviceId: None`;
  `issue_approved(deviceId, name, now, ttl)` → Approved (exists for tests/reconnects; the app
  does not call it); `approve(token)`; `revoke(token)`; `revoke_device(deviceId)`;
  `revoke_pending_invites()` (only status PendingApproval); `revoke_all_guests()`;
  `check(token, now)` → `Valid {status, deviceId} | Unknown | Revoked | Expired | DeviceMismatch`;
  `bind_device(token, deviceId, now)` binds `deviceId` on first use and requires later uses to
  present the same id (`DeviceMismatch` otherwise) — checked **before** expiry (revoked first,
  then expired). TTL is clamped to a minimum of 1 000 ms on issue.

### 12.2 Lifecycle in the host runtime (`host.rs`)

| Phase | Behaviour |
|---|---|
| Session start | One pending invite is issued with `INVITE_TTL_MS = 2 h` (`host.rs:23`, `247-248`). |
| Join with pending invite | Auto-approve if `auto_approve` is enabled, otherwise the guest appears in `pending_guests` and the host UI accepts or rejects (`host.rs:520-541`, `resolve_pending`, `404-428`). Accept → `tokens.approve(token)` + `accept_guest`; reject → `tokens.revoke(token)` + `reject_join("declined")`. |
| Join with approved token | Accepted automatically if the bound device id matches (`host.rs:542-549`). |
| New invite (`host_new_invite` → `new_invite`) | Revokes all **unused pending** invites, issues a new one with a fresh 2 h TTL (`host.rs:332-341`). Already-approved guests keep their tokens. |
| Revoke invites (`host_revoke_invites`) | Revokes pending invites; `invite = None` (`host.rs:343-350`). |
| Automatic rotation | `maybe_reissue_invite` (`host.rs:352-365`): if the current invite has < 10 min left and 5 min have passed since the last reissue, a new invite is issued (which revokes the old unused one). If there is no invite and 60 s passed since the last reissue, one is issued. |
| Kick (`host_kick`) | `tokens.revoke_device(device_id)`, removes pending/control-request entries, authority `kick_guest` (sends `SESSION_END {reason:"kicked"}` + `guest_left`), closes the connection (`host.rs:430-448`). |
| Session stop / server shutdown | `tokens.revoke_all_guests()`, authority `end_session` broadcasts `SESSION_END`, `ServerCtl::shutdown()` sends `SESSION_END {reason:"host_closed"}` to every open connection and stops the listener (`host.rs:287-307`, `server.rs:335-343`). |
| Expiry check | Server `bind_device` and host `tokens.check` compare against the host clock at each JOIN/AUTH. Expired invite → `token_expired` rejection. An approved guest whose token later expires must be re-invited (approved tokens keep the `expiresAtMs` set when issued, i.e. 2 h). |

### 12.3 Invite codec (`src-tauri/src/types.rs:579-678`)

The invite is self-contained: `BBINV1.<base64url(json)>.<checksum8>`, JSON
`{v:1, s: sessionId, h: host, p: port, t: token}`. Checksum = first 8 hex chars of BLAKE3 over
`"BBINV1.<b64>"`. The code is **not encrypted and not a signature** — it transports the bearer
token in clear text (it is meant to be shared over a private channel). `parse_invite` also
accepts the human-readable `BAHAM BIN INVITE v1` text (Session/Host/Port/Token lines). Field
validation: session id `[A-Za-z0-9-]{1,64}`; host `[A-Za-z0-9.:\-\[\]]{1,253}`; port ≠ 0; token
16–256 chars of `[A-Za-z0-9_-]`.

The manual-sync code `BBMS1` (`crates/cinema-core/src/manual.rs`) is a different, offline-only
artifact and carries no token.

---

## 13. Limits summary

| Limit | Value | Source |
|---|---|---|
| Protocol version | 1 | `protocol.rs:17` |
| Max envelope | 16 KiB | `protocol.rs:19` |
| `id`, `sessionId`, `deviceId`, `prepId`, `commandId`, `newHostDeviceId` | 1–96 bytes | `protocol.rs:20, 583-604, 654-714` |
| Token | 16–256 chars `[A-Za-z0-9_-]` | `protocol.rs:752-758` |
| Device name | 1–64 bytes | `protocol.rs:22, 586` |
| App version / capability | 1–32 bytes | `protocol.rs:587, 592` |
| Free-text (`reason`, `detail`, `error.message`) | ≤ 512 bytes | `protocol.rs:23, 608, 693, 710` |
| `Error.code` | 1–48 bytes | `protocol.rs:709` |
| `Reaction.kind` / `UserIntent::Reaction.kind` | 1–32 (wire validation); host keeps ≤ 16 alphanumerics | `protocol.rs:717, 806`; `session.rs:743` |
| Participants | ≤ 32 | `protocol.rs:617, 627` |
| Position | 0 – 3 600 000 000 ms | `protocol.rs:768-774` |
| `SeekBy.delta` | `|delta| ≤ 3 600 000 000` | `protocol.rs:800-804` |
| Rate | 0.25 – 4.0 | `protocol.rs:776-781` |
| `countdownMs` | ≤ 60 000 | `protocol.rs:791-793` |
| Timestamps | finite, `|t| ≤ 4 102 444 800 000` | `protocol.rs:760-766` |
| Media: title ≤ 200, fileName ≤ 255, container ≤ 48, hash/fingerprint ≤ 96, tracks 16 video / 32 audio, dimension ≤ 16 384, duration ≤ 3.6e9 ms, size ≤ 2^50 bytes | | `protocol.rs:812-841` |
| Server rate limit | 60 msg/s, burst 120 per connection | `server.rs:227-228` |
| Server failure counters | 10 invalid frames; 5 pre-auth non-auth frames | `server.rs:538, 605` |
| Invite TTL | 2 h | `host.rs:23` |
| Reconnect backoff | base 500 ms, cap 15 000 ms, full jitter, min 50 ms | `client.rs:47-48`, `client.rs:302` |
| Heartbeat / idle | 2 000 ms / 9 000 ms | `client.rs:50-51` |
| Connect timeout | 6 000 ms | `client.rs:49` |

---

## 14. Not implemented / simplified

These items appear in the project's roadmap or in the task vocabulary but do **not** exist in
the code:

- **No TLS listener.** The server is `ws://` only; `wss://` is accepted by the client URL
  validator for future use but never produced by the app.
- **No separate `AUTH_DECISION` message.** The host's decision is carried by `AUTH_RESULT`
  (`accepted` / `pending`). `AuthDecision` is only an internal server command enum.
- **No `KICK` message** — kicking sends `SESSION_END {reason:"kicked"}` and closes the socket.
- **No `SCHEDULE_CANCEL` message** — cancellation is `CANCEL {targetCommandId?, prepId?, reason}`.
- **No `REQUEST_PAUSE` / `REQUEST_RESUME` messages** — guests use `USER_INTENT {intent:"pause"}`
  and `"play"` / `"ready_to_resume"`.
- **No `SHARED_BOOKMARK` message.** Bookmarks are local-only (SQLite `bookmarks` table).
- **No `PLAYER_EVENT` / `STATE_REPORT` messages** — `TELEMETRY` (1 Hz) and `STATE_SNAPSHOT` are
  the mechanisms.
- **No `INTERMISSION` message** — it is a `UserIntent` variant handled as a pause with
  `PauseReason::Intermission`.
- **Host transfer is two-party only** — one target guest at a time, chosen by the host; there is
  no voting, no automatic failover when the host disappears (guests fall back to Hybrid Sync), and
  the new host must be able to bind a private address (enforced by `choose_bind`). The migration
  token is a bearer credential carried inside the handoff invite; it is only honoured for the
  expected device ids during the 60 s window and is limited to the session that issued it (§5.12,
  THREAT_MODEL.md).
- **Epoch handling** is exercised only by host transfer: the session starts at epoch 1 and a
  committed transfer activates the new host and its guests at epoch 2 (§5.12).
- **`ClockSyncResponse.requestIdLen`** is dead (always 0); correlation uses `t0` on the guest.
- **`ReadyMsg.request_id`, delayed `Ready` retries, message compression or binary encoding** are
  not present.
- **No application-level acknowledgement of `USER_INTENT`** to the guest; the requester learns
  the result only from the subsequent `STATE_SNAPSHOT` / `SESSION_INFO`. `ACK` is only used for
  heartbeat and duplicate-seq replies by the server.

### 14.1 Known code-level defects affecting the protocol path

- **Reconnect overwrites the guest's display name with the default.** On reconnect the client
  sends `AUTH` (no `deviceName`, `client.rs:187-192`); the server substitutes the default
  `"مهمان"` (`server.rs:677`) and emits it in `JoinRequest`; the host calls
  `guest_joined(device_id, device_name, …)` which overwrites `Participant.name`
  (`session.rs:545`).
- **Strict buffering resume ignores `waitingFor`** (see §10).
