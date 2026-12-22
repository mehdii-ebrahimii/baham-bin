# Security Threat Model — Baham Bin (هم‌بین)

Scope: the desktop application as built in this repository (Tauri 2 shell, `crates/*`, `src/`).
It describes what the code actually enforces. Where an enforcement is partial, unused, or missing,
it is called out under **Residual risk / gap**. Citations are `file:line`.

## 1. System in one paragraph

Each device runs one native process. In **Host** mode the process embeds an Axum WebSocket server
(`crates/cinema-net/src/server.rs:389`) bound to a single IP literal that must be loopback, a
Tailscale address, or an RFC 1918 / ULA LAN address (`crates/cinema-net/src/lan.rs:82-87`). Guests
connect with an invite token over `ws://` (no TLS in the app; see §5), pass a HELLO/JOIN handshake,
and normally wait for a human approval on the host UI. Once approved, the guest exchanges small JSON
control messages (playback state, clock probes, telemetry, "prepare/ready"). No media, no files,
no URLs and no shell commands cross the connection. Both sides play their own local copy of the
film.

## 2. Assets

| Asset | Where it lives | Why it matters |
|---|---|---|
| Local filesystem (user files) | OS | The player can open any file the user picks; the network must never cause a file read or open. |
| Tailnet identity and private network reachability | Tailscale (external) | A host bound to a `100.64.0.0/10` address is reachable by every device on the tailnet. |
| Invite tokens / session authority | In-memory `TokenStore` in the host process (`server.rs:64-68`) | Anyone holding a valid token can request to join; an approved token allows silent reconnect. |
| Session integrity (who controls playback) | Host `SessionAuthority` (`crates/cinema-core/src/session.rs`) | A guest must not be able to seize control outside the configured control mode. |
| Local SQLite database | OS app-data dir `baham-bin.db` (`src-tauri/src/lib.rs:136-145`) | History, playlists, favorites, bookmarks, session records, preferences, device id/name. |
| Webview / Tauri IPC surface | `src/` + `src-tauri/src/commands.rs` | The webview can call every registered command with local-user privileges. |
| Tailscale CLI and tailnet configuration | Installed `tailscale` binary | The network layer shells out to it read-only; it must never mutate tailnet state. Two user-initiated flows go further: the optional in-app installer installs the official signed package as root (via `pkexec`) and the login flow runs `tailscale up` and `tailscale set --operator=<user>`; see T-PROC. |
| System packages (root) | apt / dpkg, only through the in-app installer's fixed root script (`tailscale_install.rs`) | Must install nothing but the verified Tailscale `.deb` from Tailscale's signed repository, and must never take commands from network data. |
| Diagnostics output | `diag_export` (`commands.rs:595-614`) | Shared in bug reports; must not leak tokens or URL secrets. |

## 3. Trust boundaries

```
                 untrusted network (LAN broadcast domain / tailnet)
   ┌─────────────────────────────────────────────────────────────────────────┐
   │  B1: WebSocket listener  ws://<bind_ip>:<port>/ws   (plain TCP, no TLS)│
   │      axum route only at WS_PATH "/ws" (server.rs:409)                   │
   └───────────────┬─────────────────────────────────────────────────────────┘
                   │  JSON Envelope, ≤ 16 KiB, validated (protocol.rs:572-722)
                   ▼
   ┌─────────────────────────────────────────────────────────────────────────┐
   │  B2: Server layer (cinema-net::server)                                  │
   │      HELLO timeout → JOIN/AUTH → TokenStore → runtime approval decision │
   │      per-connection rate limit, seq guard, size limits (server.rs:452)  │
   └───────────────┬─────────────────────────────────────────────────────────┘
                   │  ServerEvent::Message { device_id, envelope } (server.rs:239)
                   ▼
   ┌─────────────────────────────────────────────────────────────────────────┐
   │  B3: Runtime loop + SessionAuthority (src-tauri/src/runtime, cinema-core)│
   │      permission checks, media matching, state machine, effects → wire   │
   └───────────────┬─────────────────────────────────────────────────────────┘
                   │  commands only (play/pause/seek/rate, OSD text)
                   ▼
   ┌──────────────────────────────┐   ┌──────────────────────────────────────┐
   │  B4: libmpv (in-process)     │   │  B5: Media sources                   │
   │  decode/render via FFmpeg    │◀──│  local file / http(s) URL chosen by  │
   │  (dlopen, no sandbox)        │   │  the local user (source.rs:67-91)    │
   └──────────────────────────────┘   └──────────────────────────────────────┘

   ┌─────────────────────────────────────────────────────────────────────────┐
   │  B6: Webview (Svelte) ⇄ Tauri IPC (commands.rs) ⇄ Rust state             │
   │      trusted local UI; CSP + minimal capabilities (tauri.conf.json:29)   │
   └─────────────────────────────────────────────────────────────────────────┘
```

- **B1 is the only boundary exposed to other machines.** Everything behind it assumes an
  authenticated, approved device identity (`device_id`) produced by the server layer after token
  check and host decision.
- **B4/B5 are an in-process boundary against untrusted *content*** (a malicious media file or a
  hostile server the user chose to stream from). There is no sandbox there; see T-MEDIA.
- **B6** is trusted as "the local user". The design keeps it trusted by never loading remote
  content into the webview.

## 4. Attacker profiles

### 4.1 LAN peer (not on the tailnet, no invite token)

Can reach `host_ip:port` on the local subnet when the host chose **LAN** binding (or **Auto** when
Tailscale is not running and a private LAN interface exists — `runtime/host.rs:86-94`).

Capabilities: connect to the port, send arbitrary TCP/WebSocket frames, try to guess invite tokens,
open many connections, attempt DoS, try to exploit parsers.

### 4.2 Tailnet guest (a device on the same tailnet)

Can reach the host's Tailscale IP. **Possession of a valid, approved invite token is still required**
— the tailnet membership is not treated as authentication (`server.rs:670-694`, `runtime/host.rs:511-555`).
Can do everything a LAN peer can, and can observe/modify nothing on the WireGuard link without
tailnet node keys.

### 4.3 Malicious media file or URL

A crafted video/subtitle/playlist/manifest (HLS/DASH) or a hostile streaming server the local user
opens. Data flows into libmpv/FFmpeg and into the minimal HLS/DASH parsers, and remote metadata
(title, track names) flows into the UI and the `MediaDescriptor` shared with the peer.

### 4.4 Local user (and local malware) — out of scope for network defences

The app runs with the user's privileges. Anyone who can run code as the user, read the app-data
directory, or set environment variables (`CINEMA_LIBMPV_PATH`, `CINEMA_TAILSCALE_BIN`,
`CINEMA_MPV_VO`, `CINEMA_MPV_AO`, `CINEMA_MPV_HWDEC`) controls the process completely. The webview
is also assumed trusted: XSS in the webview is not expected because no remote content is rendered,
but a compromised webview has the same privileges as the user through IPC.

## 5. Transport encryption: `ws://` only — read this first

The embedded server and client speak **plain `ws://`**. There is no TLS termination in the app:
`client.rs:111-115` builds `ws://` unless `tls=true` is passed (`runtime/guest.rs:60`), the server
is a plain Axum listener (`server.rs:389-422`), and nothing in the codebase implements TLS.

- **Tailnet mode.** Traffic stays inside the Tailscale WireGuard tunnel, which provides
  confidentiality, integrity and device authentication at the network layer. The invite token and
  all control messages rely on that encryption; a host bound to a `100.64.0.0/10` or `fd7a:115c:a1e0::/48`
  address is not reachable from outside the tailnet unless the user exposes it themselves.
- **LAN mode.** There is **no transport encryption**. The only secrets are the 256-bit invite token
  (which authenticates join) and the data itself. Anyone on the same L2 network who can sniff the
  traffic can read control messages and, if they capture the invite token before it is consumed or
  approved, can attempt a join (subject to host approval and device binding). The code labels LAN
  mode as explicit opt-in; the user chooses LAN (`runtime/host.rs:99-102`) or accepts it via
  **Auto** fallback when Tailscale is not ready.

**Residual risk / gap.** LAN sessions are only as private as the local network. Treat LAN mode as
"trusted home network only". `JoinOptions.tls` exists (`src-tauri/src/types.rs:191`) but the server
cannot speak TLS, so setting it just produces a `wss://` URL that fails to connect.

## 6. Threats, mitigations and residual risk

### T-NET-1 — Unauthenticated access from the network

| Mitigation | Where |
|---|---|
| Only one route (`/ws`) is mounted; other HTTP paths return 404. | `server.rs:409` |
| The first frame must be `HELLO` with the exact `PROTOCOL_VERSION`; otherwise error and (for version mismatch) close. | `server.rs:543-559`, `protocol.rs:17`, `573-575` |
| Pre-auth the connection accepts only `JOIN`, `AUTH`, or `HEARTBEAT`; anything else counts toward a 5-strike limit. | `server.rs:561-609` |
| `HELLO` timeout 5 s and auth timeout 10 s default (180 s in the app's host config); pending-approval connections are closed when the timer fires unless the host resolves them. | `server.rs:225-228`, `465-469`, `491-494`, `650-651`, `runtime/host.rs:156` |
| Join requires the exact `session_id` (random `BB-XXXX-XXXX`, 40 bits) and a valid token. Unknown / expired / revoked / device-mismatched tokens are rejected with a close. | `server.rs:670-694`, `ids.rs:31-34` |
| Tokens carry 256 bits from `OsRng`, base64url (43 chars). | `ids.rs:9-18, 36-39` |
| The host runtime re-checks the token and the session id before accepting, and records the token per connection in memory. | `runtime/host.rs:511-555` |
| A rejected `AuthResult` carries no host device id, host name, state, or media. | `server.rs:566-573`, `protocol.rs:609-616` |

**Residual risk / gap.**
- *No connection limit.* Connections are kept in an unbounded map (`server.rs:455`) and the rate
  limiter is **per connection** (`server.rs:463`), so an attacker who can reach the port can open
  many connections and spend CPU accepting them (each is closed after 5 s without HELLO, or after
  the auth timeout). There is no per-IP or global cap and `connection_count()` (`server.rs:330-332`)
  is never used to enforce one.
- *Pending approval holds a connection open.* While a JOIN is waiting for the host's decision
  (`join_pending`, `server.rs:461, 491, 651`), the auth timer is suspended. The runtime always
  answers a `JoinRequest` immediately with either a pending `AuthResult` (which restarts the 180 s
  timer) or a decision (`runtime/host.rs:527-536`, `server.rs:491-494`), so in practice the window
  is bounded by the 180 s auth timeout — but the bound is enforced by the runtime answering, not by
  the server independently.
- *Auto-approve.* `auto_approve_guests` defaults to `false` (`types.rs:94`); if the host turns it on,
  anyone holding a still-valid invite token is accepted without a click (`runtime/host.rs:522-525`).

### T-NET-2 — Token guessing, replay, theft, and reuse

| Mitigation | Where |
|---|---|
| 256-bit random token; 2-hour invite TTL; token must be 16–256 chars of `[A-Za-z0-9_-]`. | `ids.rs:36-39`, `runtime/host.rs:23`, `protocol.rs:752-758` |
| New invite revokes previous *pending* invites; pending invites can be revoked explicitly; stopping the session revokes all guest tokens. | `server.rs:137-146`, `runtime/host.rs:332-350`, `287-307` |
| An invite token is **bound to the first `device_id` that uses it**; later uses from another device get `DeviceMismatch` and the connection is closed. | `server.rs:169-186`, `692`, `runtime/host.rs:543-545` |
| Tokens live only in memory (`Arc<Mutex<HashMap<…>>>`); there is no persistence API and no code path writes them to SQLite, logs, or diagnostics. | `server.rs:64-68`, `crates/cinema-store/src/lib.rs:115-178` |
| Invites rotate automatically when < 10 min remain (and at most every 5 min); the old pending token is revoked. | `runtime/host.rs:352-365` |
| Diagnostics redact `token=…`, `secret=…`, `password=…`, `*auth*`, `*key*` fields and ≥ 32-char base64url-like blobs; URLs lose query, fragment and credentials. | `crates/cinema-core/src/diagnostics.rs:189-229`, `security.rs:29-40` |
| Kicking a device revokes its token(s) and closes its connection. | `runtime/host.rs:430-448`, `server.rs:125-134` |

**Residual risk / gap.**
- *Invite tokens are bearer tokens.* They are shown in the host UI and copied into chat by the user
  (`InviteUi.code/text/token`, `types.rs:320-330`). Anyone who sees the invite text before the
  guest uses it can race the intended guest: they bind the token to their device id, and the real
  guest then fails with "device mismatch". Host approval still gates access (unless auto-approve).
- *Approved tokens inherit the invite's original expiry.* `TokenStore` has no method to extend an
  approved credential (`server.rs:105-196`), so a guest approved at T+10 min cannot silently
  reconnect after T+2 h; the connection is rejected with `token_expired` and the guest needs a new
  invite. This fails closed, but it is a real behavioural limitation, not just a doc detail.
- *The invite token is sent in the first JOIN frame in clear text over LAN* (see §5).

### T-NET-3 — Malformed, oversized, replayed or flooding messages

| Mitigation | Where |
|---|---|
| Hard cap of 16 KiB per WebSocket message and per frame (`max_message_size`, `max_frame_size`), and again in `Envelope::decode` before JSON parsing. | `server.rs:426-427`, `528-532`, `protocol.rs:19, 562-565` |
| Binary frames are refused (JSON text only). | `server.rs:517-520` |
| Per-connection token bucket: 60 msg/s, burst 120 (defaults). | `server.rs:227-228`, `463`, `522-526`, `security.rs:304-329` |
| 10 malformed/invalid envelopes, or 5 pre-auth non-handshake messages, close the connection. | `server.rs:535-540`, `602-606` |
| Every field is validated after deserialization: protocol version, id character set, string lengths, control characters, finite numbers, bounded positions (≤ 1000 h), rates 0.25–4.0, timestamps, participant/track counts, media descriptor sizes. | `protocol.rs:572-841` |
| After authentication every message needs a strictly increasing `seq`; duplicates are re-ACKed and not re-executed, stale ones dropped. | `server.rs:610-624`, `protocol.rs:849-890` |
| Sending side enforces the same size cap (`Envelope::encode`). | `protocol.rs:554-560` |
| The runtime drops any message type a guest is not allowed to send (only telemetry, heartbeat, ready/not-ready, buffering, user intent, resync, leave, reaction, chat, and own-media `MEDIA_INFO` are handled; everything else is ignored). | `runtime/host.rs:556-667` |
| Chat text is bounded at the wire and cleaned before use: `validate_chat_text` requires 1–500 chars and rejects control characters and bidi control characters (U+200E/200F, U+202A–202E, U+2066–2069; only `\n`/`\t` allowed); `clean_chat_text` normalises newlines, drops control/bidi chars, collapses runs of spaces/newlines and caps at 500 chars. | `protocol.rs` (`validate_chat_text`, `clean_chat_text`, `MAX_CHAT_CHARS`), `crates/cinema-core/tests/chat.rs` |

**Residual risk / gap.**
- JSON structs do **not** use `#[serde(deny_unknown_fields)]` (grep finds none in `crates/` or
  `src-tauri/`). Unknown fields are ignored by serde; the size cap bounds the cost. `docs/ARCHITECTURE.md`
  says "deny-unknown-fields structs where applicable", which does not match the code.
- The rate limiter is per connection, so many connections multiply the allowed message rate (see
  T-NET-1).
- Duplicate command execution is additionally guarded by `CommandDedup` in the sync layer
  (`protocol.rs:895-930`).

### T-NET-4 — An authenticated guest doing more than it should

| Mitigation | Where |
|---|---|
| Permission is checked twice: an early UI-side check in the guest runtime, and the authoritative check in `SessionAuthority::handle_intent` using the `device_id` the server bound to the connection (not anything in the payload). | `runtime/intents.rs:177-191`, `session.rs:724-781`, `680-703` |
| Control modes: `host_only` denies all playback intents from guests; `guest_view_only` denies playback intents; `request_control` requires a grant; `shared` allows them. | `session.rs:685-702` |
| Guests can never send authoritative or server-only messages (server state, commands, session end); the runtime ignores them. | `runtime/host.rs:664-665` |
| Guests may report **only their own** media, only for the current `media_revision`, and only with `from_host: false`. | `runtime/host.rs:641-651`, `session.rs:439-443` |
| Host transfer follows a strict two-party state machine: only the host can propose, only the chosen connected guest can `accept`/`abort`, `newEpoch` must equal `epoch + 1`, the handoff invite must belong to the same session and the accept must carry it; anything else is a non-fatal `ERROR` (`transfer_not_allowed`, `transfer_invalid`, `no_transfer_in_flight`) or an abort. While a transfer is in flight the authority is frozen: user intents get `transfer_in_progress` and are ignored. The old authority is destroyed before the old host contacts the new one, and the new authority exists only after `COMMIT`, so there are never two authorities. | `session.rs` `validate_host_transfer*`, `commit_transfer_state`, `restore_after_transfer`; `runtime/host.rs` `propose_transfer`, `handle_guest_transfer_message`, `commit_transfer`; `runtime/guest.rs` `respond_to_transfer`, `on_host_transfer`; `crates/cinema-core/tests/host_transfer.rs` |
| The host transfer **migration token** is a bearer credential, so it is constrained: it is issued only by the new host's freshly started server, travels only inside the handoff invite over already-authenticated session connections, and is honoured only (a) for the migration window bounded at 60 s, (b) for the `device_id`s that were participants of the old session (the expected list), and (c) until every expected device has joined; afterwards it becomes an ordinary approved token for reconnects, with the same 12 h TTL and revocation as any invite. A device presenting it that is not expected goes through normal pending approval. The new host's server is bound with the same `choose_bind` policy (Tailscale → private LAN → loopback; never wildcard/public) and an ephemeral port. | `runtime/host.rs` `prepare_transfer_host_async`, `process_join_request`, `tick_transfer`; `runtime/state.rs` `MigrationState` |
| Reactions and names are cleaned: reaction `kind` keeps alphanumerics, ≤ 16 chars; display names are stripped of control characters and capped at 64 chars. Chat identity is authoritative: the host authority takes the sender name/device id from the authenticated connection (`from_device`, `from_name`) and overwrites whatever the wire `ChatMsg` carried; a guest cannot spoof another participant. | `runtime/host.rs` (`Message::Chat`), `session.rs` (`UserIntent::Chat`), `security.rs:43-51` |
| Chat flood control is per device on the authority: minimum 400 ms between messages and at most 5 messages per rolling 5 s window; excess messages are dropped silently (`AuthorityNotice::Chat` and the broadcast are not produced). Combined with the per-connection token bucket and frame-size cap this bounds chat cost. | `session.rs` (`chat_recent`, `CHAT_MIN_INTERVAL_MS`/`CHAT_MAX_PER_WINDOW`), `crates/cinema-core/tests/chat.rs` |
| Chat is never persisted or logged: the wire message is held only in memory, `app://chat` carries it to the UI, and chat text is not written to SQLite, diagnostics, history or tracing logs. The native overlay text label is created with `set_text` (no markup), and the webview renders chat as plain text (no `{@html}`). | `runtime/host.rs`, `runtime/guest.rs`, `overlay.rs`, `ChatPanel.svelte` |
| Chat and reaction UI appear only in Host/Guest session modes; Solo and Manual sync ignore `UserIntent::Chat`/`Reaction` (no local overlay) and `app://reaction`/`app://chat` are not forwarded to the overlay outside a host/guest session. | `store.svelte.ts` (`inSession`, `react`, `onChat`), `runtime/intents.rs` |
| Media-match results from a guest are advisory; the host confirms offsets manually, clamped to ±10 min. | `runtime/host.rs:490-498`, `session.rs:466-490` |

**Residual risk / gap.**
- An approved guest in `shared` (the default control mode, `protocol.rs:57-61`) can pause, seek and
  change rate for everyone, by design.
- A malicious guest can lie in `TELEMETRY` (position, hwdec string, dropped frames) and in its
  `MediaDescriptor` (title, duration, hashes). The host uses telemetry only for estimates, drift
  display and the "degraded" heuristic; `hwdec` is length-limited (`protocol.rs:688`) and displayed
  as text. A guest can therefore skew UI readings but cannot change host playback except through
  its permitted intents. A guest can also block playback in Strict buffering mode by claiming it is
  buffering (`handle_buffering_started`), and a `media_mismatch_blocks_play` guest that reports a
  mismatching file can block play until the host confirms a match.
- `Message::MediaInfo` from a guest with `from_host: true` is rejected (`host.rs:644`), so a guest
  cannot impersonate the host's media announcement.

### T-URL — Malicious / SSRF URLs and local paths

URLs and paths are **local-user** inputs only: they enter through `open_sources` / `open_url` /
drag-drop / CLI args / playlist items chosen on this device. No message from the network carries a
URL to open (see §7).

| Mitigation | Where |
|---|---|
| Schemes are restricted to `http` / `https`; everything else (`file:`, `ftp:`, `javascript:`, `rtsp:`, `rtmp:`, `smb:`) is rejected. | `security.rs:115-119`, `source.rs:79-81`, `commands.rs:45-48` |
| Length cap 2048; whitespace and control characters rejected; credentials (`user:pass@`) rejected; port must be 1–65535 numeric. | `security.rs:8, 107-129, 173-182` |
| Host syntax is validated label by label; numeric-looking non-canonical hosts (`2130706433`, `0x7f.0.0.1`, `0177.0.0.1`) are rejected. | `security.rs:184-207` |
| Link-local (`169.254.0.0/16`, `fe80::/10`), unspecified, broadcast and multicast targets are blocked **even for the local user** (this blocks cloud metadata endpoints). | `security.rs:243-251, 269-298` |
| Loopback, RFC 1918, CGNAT (`100.64.0.0/10`, which includes Tailscale), IPv6 ULA, `localhost`, single-label names and `.local/.internal/.lan/.home.arpa/.ts.net/...` are blocked under `UrlPolicy::RemotePeer`. | `security.rs:208-229, 252-265, 276-299` |
| URL probes go through a dedicated `reqwest` client: 10 s total timeout, 6 s connect timeout, max 5 redirects, each redirect target re-validated with the same policy, response bodies capped at 2 MiB, and a fixed user agent. | `source.rs:261-296, 263-280` |
| HLS/DASH parsing is a minimal dependency-free text scan on a size-capped body (no XML entity/XXE surface). | `source.rs:113-238, 282-296` |
| Local sources must be an absolute path to an existing regular file. | `source.rs:82-91` |
| Subtitles added via IPC must be an absolute path, an existing file, and have one of `srt/ass/ssa/vtt/sub`. | `runtime/intents.rs:298-301`, `source.rs:48-53` |
| URL credentials and query strings are stripped before URLs are shown in the UI or written to logs/messages (`display_source`, `stream_name`). | `security.rs:29-40`, `runtime/media.rs:97,100,126`, `crates/cinema-media/src/mpv.rs:1189-1196` |
| A path-traversal helper for relative names exists. | `security.rs:333-341` |

**Residual risk / gap — be explicit:**
- **`UrlPolicy::RemotePeer` is not wired to any network input today.** Grep shows it is only
  referenced by its own definition and unit tests (`security.rs:60-67, 211-299, 349-380`).
  Runtime paths call `probe_url` → `probe_url_with_policy(..., UrlPolicy::LocalUser)`
  (`source.rs:423-425`), `classify_source` uses `LocalUser` (`source.rs:74`), and the guest's
  `validate_ws_url` uses `LocalUser` (`client.rs:127`). This is safe *only because* peers never
  supply URLs; the policy is defence-in-depth for a future feature, not a live control.
- **No DNS resolution check.** `validate_media_url` only inspects literal IPs; a hostname is
  syntax-checked. Neither the probe client nor libmpv pins resolved addresses, so a hostname that
  resolves (or rebinds) to a private/loopback address would not be caught by the `RemotePeer`
  rules. For a local user this is intentional (a NAS hostname must work); it means `RemotePeer`
  would not survive a determined attacker if it were ever applied to a hostname.
- **Redirects during playback.** The probe re-validates redirects; libmpv's own HTTP stack does not
  use that check (it follows redirects with its own options, `mpv.rs:346`). Again, only for URLs the
  local user chose.
- **Local user is allowed to reach loopback and LAN** (e.g. a NAS or local dev server) by design.
- `is_safe_relative_name` is unused by the application (only defined and unit-tested); there is no
  archive extraction in the code, so no current traversal path depends on it.
- `runtime/media.rs:219` and `runtime/media.rs:152-156`: when a session is active, opening several
  sources keeps only the first (the session film is chosen by the host). `from_remote_peer` is
  hard-coded `false`; nothing in the code sets it.

### T-MEDIA — Malicious media file, subtitle, playlist or stream

| Mitigation | Where |
|---|---|
| Media is decoded by libmpv/FFmpeg, loaded dynamically in-process with `config=no`, `terminal=no`, `input-default-bindings=no`, `osc=no` (the embedded mpv does not read `~/.config/mpv` or user scripts). | `mpv.rs:316-347`, `mpv_sys.rs:180-227` |
| Network stream reconnect options are limited to libavformat's reconnect flags. | `mpv.rs:346` |
| Subtitles from the video's own directory are matched by file-name stem and extension, capped at 8. | `crates/cinema-media/src/fingerprint.rs:87-104`, `runtime/media.rs:336-345` |
| libmpv error/log text is sanitized before it is shown or stored in diagnostics. | `mpv.rs:978, 984, 1057`, `runtime/mod.rs:318-323`, `diagnostics.rs:189-217` |
| Remote metadata used as titles/base names is reduced with `redact_url` / `display_basename`. | `mpv.rs:748-764, 1189-1196`, `security.rs:54-58` |
| The webview never receives raw media bytes and renders remote strings as text; there is no `{@html}` or `innerHTML` in `src/` (grep). | `src/**` |
| Hardware decode failure falls back to software once; no retry loop on a crashing decoder input. | `mpv.rs:1031-1087` |

**Residual risk / gap.** This is the largest honest risk: **FFmpeg/libmpv parse attacker-controlled
files in the app's own process with the user's privileges and no sandbox.** A memory-safety bug in a
demuxer/decoder/ASS renderer is a full local compromise. Mitigations are "keep libmpv updated" and
"open files you trust". The custom HLS/DASH parsers are small and bounded but are not a security
boundary around the decoder.

### T-DATA — Webview, IPC, and local storage

| Mitigation | Where |
|---|---|
| Tauri capabilities are minimal: core defaults + dialog + clipboard read/write text. No shell, HTTP, or filesystem plugin. | `src-tauri/capabilities/default.json:4-14` |
| CSP: `default-src 'self'`; images only `self/data/blob`; styles `self` + `unsafe-inline`; fonts `self/data`; `connect-src 'self' ipc: http://ipc.localhost ws://localhost:1420 http://localhost:1420`. No remote script/connect origins. | `tauri.conf.json:28-30` |
| The frontend bundle is local (`frontendDist: ../dist`); nothing loads remote pages or resources into the webview. | `tauri.conf.json:10` |
| Shared data is trimmed before it reaches the UI: names sanitized (≤ 64 chars, no control chars), reaction kinds alphanumeric ≤ 16, chat text ≤ 500 chars with control/bidi chars stripped (`clean_chat_text`), reasons/messages length-capped and control-character-checked at the protocol layer, error strings sanitized. | `security.rs:43-51`, `protocol.rs` (`validate_chat_text`, `clean_chat_text`), `runtime/host.rs`, `guest.rs:232,257,312,324` |
| Overlay commands re-validate locally: `overlay_reaction` keeps alphanumerics ≤ 16 in `kind`; `overlay_chat_popup` runs `clean_chat_text` and rejects empty text; the overlay only draws items for the surface rect and passes all pointer input through (empty XFixes input shape), so it cannot intercept clicks. | `commands.rs` (`overlay_reaction`, `overlay_chat_popup`, `overlay_dismiss_chat_popup`), `overlay.rs` |
| Command inputs are validated: `open_sources` ≤ 300 items; `open_url` length ≤ 2048 and http/https only; `host_start` bind IP must pass `is_allowed_bind_ip` and port is clamped to 1024–65535; `tailscale_ping` target passes `is_valid_ping_target`; `set_video_surface` clamps to finite, non-negative, ≤ 16384. | `commands.rs:25-51, 620-633`, `runtime/host.rs:63-123, 142`, `tailscale.rs:354-365` |
| SQLite uses parameterised statements throughout. | `crates/cinema-store/src/lib.rs:186-432` |
| The database has no token/secret columns; only preferences, device id/name, history, playlists, favorites, bookmarks, sessions. | `crates/cinema-store/src/lib.rs:115-178` |
| Diagnostics export passes the whole text through `sanitize_diagnostic_text` before returning or writing. | `runtime/diag.rs:231-246`, `diagnostics.rs:189-229` |

**Residual risk / gap.**
- **Trusted webview.** Any script running in the webview can call `open_sources` with arbitrary
  absolute paths (opening any file the user can read in libmpv), `diag_export` with any absolute
  path (write sanitized diagnostics text there — `commands.rs:603-612`, only an absolute-path check),
  and every host/guest control. This is acceptable only because the webview is fully local and CSP
  blocks remote script. There is no per-command capability scoping beyond `capabilities/default.json`.
- **The release CSP still allows `ws://localhost:1420` and `http://localhost:1420`** (Vite dev/HMR)
  — harmless in production unless something listens on that port, but it is broader than needed.
- **History and playlists store the raw `source` string**, which for URLs includes the query string
  (often a signed token). It is local only and never sent over the network, but it is stored in
  clear text in `baham-bin.db` (`store lib.rs:24-26`, `runtime/media.rs:458`, `commands.rs:360-363`
  for saved playlists). The UI shows the redacted `display_source`.
- **Diagnostics export retains identifiers**: device id, peer names, session id, endpoint host:port,
  media fingerprint/content hash (`sample1:…`/`blake3:…`, which contain `:` and are not matched by
  the long-blob masker). No invite tokens are present in the snapshot to begin with. Treat an
  exported diagnostics file as shareable only with people you trust to see those identifiers.
- `sanitize_display_name` never returns an empty string (empty input returns `مهمان`,
  `security.rs:47-49`), so the `if name.is_empty()` / `if clean.is_empty()` checks in
  `commands.rs:353, 537` and `lib.rs:162` are dead code, not a bug.

### T-PROC — Shell and Tailscale

| Mitigation | Where |
|---|---|
| The runtime's Tailscale wrapper spawns the CLI via `tokio::process::Command::new(binary).args([...])` — fixed argument vectors, no shell, no `sh -c`. | `tailscale.rs:1-6, 121-142` |
| The network layer uses only read-only subcommands: `status --json`, `ip -4`, `ping -c 3 --timeout=3s --until-direct=false <target>`, `netcheck`. | `tailscale.rs:147, 186, 199, 245` |
| **User-initiated installer/login** (`tailscale_install.rs`, reachable only from the local webview's IPC commands and only while the modal is open): (a) the package is downloaded over HTTPS with certificate validation on (`reqwest` rustls/webpki; no `danger_accept_invalid_certs`), from the official host `pkgs.tailscale.com` (or, only if that fails, the USTC mirror of the same repository); base URL must be `https://` (the `BAHAM_TS_REPO_BASE` test override additionally accepts `http://127.0.0.1` / `http://localhost` only). (b) Trust chain: the archive key is extracted from the pinned keyring package and its GPG fingerprint must equal `2596A99EAAB33821893C0A79458CA832957F5868`; `gpgv` verifies the repository `InRelease`; the SHA-256 of `Packages.gz` must equal the one listed in the signed `InRelease`; the newest `tailscale` stanza's SHA-256 and size must match the downloaded `.deb` (hashed while streaming; a mismatch aborts before any root step). (c) The root step is `pkexec /bin/bash <workdir>/install.sh <workdir> <username>`: the script is generated by the app (fixed content), the only variables are the app-created workdir and the local username from `id -un`, checked by `valid_username` (non-empty, ≤ 32 chars, not starting with `-`, only ASCII alphanumerics and `. _ -`; passed as an argument, never interpolated into a command string from network data); it runs `install` of the keyring/list files, `apt-get install` of the local verified `.deb`, `systemctl enable --now tailscaled`, `tailscale set --operator=<user>`. The OS shows its own authentication dialog for `pkexec`; a missing/cancelled auth exits 126/127 and is reported as such. | `src-tauri/src/tailscale_install.rs` |
| **Login flow**: runs `<tailscale> up` (falling back to `pkexec <tailscale> up` if the CLI returns "access denied"), reads the `https://login.tailscale.com/a/<id>` URL from its stdout, validates it with `is_login_url` (scheme + host + character set) before showing it, and calls `xdg-open` only when the user clicks «باز کردن در مرورگر». It polls `status --json` until Running or a 600 s timeout; the child is killed on cancel. Auth tokens are never printed by `tailscale up`, never stored, and the URL (a one-time login link) is only kept in memory / the UI event. | `src-tauri/src/tailscale_install.rs`, `TailscaleInstallModal.svelte` |
| Nothing calls `down`, `serve`, `funnel`, `set --routes`, exit-node or DNS options. `set` is used only as `--operator=<local user>` by the installer. | `tailscale.rs`, `tailscale_install.rs` |
| The only user-influenced argument (`ping <target>`) is validated: ≤ 253 chars, not starting with `-`, must be a literal IP or `[A-Za-z0-9._-]` without `..`. | `tailscale.rs:354-365`, `commands.rs:568-574` |
| Stdin is `/dev/null`, `kill_on_drop`, 4 s timeout, stdout/stderr capped at 1 M chars; output is parsed tolerantly and never executed. | `tailscale.rs:15, 121-142` |
| Tailnet data (device list, IPs) is kept in memory and shown in the UI; never written to the database. | `runtime/host.rs:187`, `commands.rs:550-565` |
| No network message, file, or URL can reach the CLI wrapper: it is only called from `commands.rs` (`network_overview`, `tailscale_ping`, `tailscale_netcheck`) and `host_start_async`. Installer/login commands are likewise only invoked from the local webview; nothing from the session protocol (join requests, commands, chat, transfer messages) triggers a process or opens a URL. | `commands.rs:551-581`, `runtime/host.rs:133`, `lib.rs` command list |
| In-app installer is single-flight (`busy` flag), rejects concurrent starts, and never accepts paths/URLs/commands from its caller — only `start`, `status`, `login start/cancel/open(url)` with a URL that must pass `is_login_url`. | `src-tauri/src/tailscale_install.rs` |

**Residual risk / gap.** `CINEMA_TAILSCALE_BIN` (and `PATH`) selects which binary is run. That is a
local-environment trust assumption: anyone who can set the env can run their own binary, but they
already control the process. The runtime never changes tailnet settings, routes, exit nodes, or
Funnel — by construction, since those subcommands are never invoked. The installer/login flows are
the only mutations, are initiated by the local user, and are limited to installing Tailscale,
logging this device in (`up`) and granting the local user operator rights; `BAHAM_TS_REPO_BASE`
is a test/override knob with the same trust level as any other environment variable.

### T-DOS — Resource exhaustion visible to the user

Beyond the network limits in T-NET-1/3: the full-file hash runs on a blocking pool in 4 MiB chunks
(`fingerprint.rs:17-29`, `runtime/media.rs:362-372`); the sampled fingerprint reads at most 16 × 64
KiB (`fingerprint.rs:35-71`); the probe response is capped at 2 MiB; playlist/state sizes are bounded
by the protocol (`MAX_MESSAGE_BYTES`). The runtime tick is capped at 40 ms and UI emission at ~10 Hz
(`runtime/mod.rs:71-83, 196-203`). **Gap:** there is no cap on the number of network connections
(T-NET-1) and no global message-rate budget across connections.

## 7. What the protocol deliberately never does

These are properties of the message schema and the runtime dispatch, not policy promises. You can
verify them by reading `crates/cinema-core/src/protocol.rs:429-462` (the complete `Message` enum) and
`crates/cinema-core/src/media.rs:37-55` (`MediaDescriptor`).

1. **Never carries a file path or URL.** No message type has a path/URL field. The only media
   information on the wire is `MediaDescriptor`: title, source kind, display base name, size,
   duration, container, codecs, and (for local files) content hash / sampled fingerprint. No local
   path, no URL, no query string, no token (`media.rs:37-55`). The descriptor's `file_name` is a base
   name produced by `display_basename` / `file_base` (`security.rs:54-58`, `runtime/media.rs:39-54`).
2. **Never opens a peer's file or URL.** Neither runtime has a code path from a received message to
   `open_sources`, `probe_url`, or `engine.load`. The guest is told *what* the host is playing
   (title, duration, hashes) and must open its own copy via a local user action
   (`runtime/guest.rs:508-537`, `runtime/media.rs:428-448`). The host never opens anything on the
   guest's behalf (`runtime/host.rs:641-651` only matches descriptors).
3. **Never makes the player load media.** The only player operations reachable from network
   messages are `play`, `pause`, `seek_absolute`, and `set_speed`
   (`runtime/mod.rs:268-294`, `sync/engine.rs:247-290`). `CommandAction::LoadMedia` maps to an empty
   command list (`sync/engine.rs:275`), so a host cannot make a guest load a file or URL.
4. **Never executes a shell command or spawns a process from network input.** The `Command::new`
   sites are the Tailscale wrapper (`tailscale.rs:122`) and the user-initiated installer/login
   (`tailscale_install.rs`: `pkexec` with the fixed generated root script, `gpgv`, `xdg-open` on a
   validated login URL, `tailscale up`), all reachable only from local IPC commands; no argument
   comes from peer data.
5. **Never opens a URL or link from a peer.** There is no opener/shell plugin; URLs only come from
   the local user's own input (`commands.rs:36-51`).
6. **Never reads local files on request.** The server exposes no file endpoint; nothing in the
   server/runtime reads a path derived from a message. (Chosen local files are read by libmpv/hash
   code on the local user's action.)
7. **Never modifies the tailnet on its own** (no `down/serve/funnel`, no routes/exit-node/DNS; the
   only mutations are the local user's explicit installer/login — installing the signed package,
   `tailscale up`, `set --operator=<user>` — T-PROC) and **never binds publicly or uses Tailscale
   Funnel** (the bind guard rejects wildcard and public addresses, `lan.rs:82-87`,
   `runtime/host.rs:104-121`, `server.rs:389-392`).
8. **Never changes another device's local settings.** Volume, tracks, subtitle style, aspect, zoom,
   speed preference and delay are local-only (`runtime/intents.rs:1-6, 222-438`); the session only
   carries the shared `base_rate`.
9. **Never transfers media.** No file-transfer message; both sides decode their own copy.
10. **Never splits authority.** `HOST_TRANSFER` is accepted only from the chosen target guest as
    `accept`/`abort` for an in-flight proposal (validated in `handle_guest_transfer_message`), and
    server-only/authoritative message types sent by a guest are dropped (`runtime/host.rs:664-665`).
    On commit the old authority is dropped before the old host joins the new one; the new host
    activates only on `COMMIT` (PROTOCOL.md §5.12).
11. **Never exposes host identity to an unauthenticated peer.** A rejected `AuthResult` is built
    with empty host fields and no state/media (`server.rs:566-573`, `protocol.rs:609-616`).
12. **Chat is plain text only, session-only and ephemeral.** `ChatMsg` is `{ text, fromName?, fromDeviceId? }`
    with no links, files, markup or commands interpreted; identity is filled by the authority; it is
    relayed only to session participants over the authenticated session, is never stored or logged,
    and is rate-limited per device (`session.rs`, `protocol.rs` `ChatMsg`, `clean_chat_text`).

## 8. Verification checklist (how the claims above were checked)

Quick greps that should reproduce the key statements (run from the repo root):

```sh
# Process-spawning sites (Tailscale wrapper + user-initiated installer/login), no sh -c:
grep -rn "Command::new" --include='*.rs' crates src-tauri
# Tailscale subcommands actually invoked (expect status/ip/ping/netcheck in the wrapper,
# `up` and `set --operator` in the install/login module; never down/serve/funnel):
grep -rn 'operator\|"up"\|"down"\|"serve"\|"funnel"\|"status"\|"netcheck"\|"ip"\|"ping"' crates/cinema-net/src/tailscale.rs src-tauri/src/tailscale_install.rs
# TLS verification is never disabled:
grep -rn "danger_accept_invalid\|accept_invalid" --include='*.rs' crates src-tauri   # (no matches)
# No URL/file fields beyond MediaDescriptor; no remote URL opened on a message:
grep -rn "RemotePeer" --include='*.rs' crates src-tauri        # only security.rs (+ tests)
grep -rn "from_remote_peer" --include='*.rs' crates src-tauri  # set to false at runtime/media.rs:219
# No shell/fs/http plugins in capabilities:
cat src-tauri/capabilities/default.json
# No unknown-field denial anywhere:
grep -rn "deny_unknown_fields" --include='*.rs' crates src-tauri   # (no matches)
# No HTML injection in the frontend:
grep -rn "@html\|innerHTML" src/                                    # (no matches)
```

Unit tests in `crates/cinema-core/src/security.rs:343-424` cover the URL policy, rate limiter,
redaction and name sanitisation; `crates/cinema-core/src/protocol.rs:932-1014` cover validation,
size caps and replay classification; `crates/cinema-net/tests/server_client.rs` exercises a raw
attacker client against a real server (invalid tokens, malformed frames, duplicates, rate limits);
`crates/cinema-net/src/tailscale.rs:367-485` cover parsing and the ping-target guard.

## 9. Summary of honest gaps

1. `ws://` only; LAN mode has no transport encryption — rely on Tailscale WireGuard for tailnet
   sessions, treat LAN as a trusted network, and note that invite tokens travel in clear text there.
2. No connection limit and only per-connection rate limiting.
3. `UrlPolicy::RemotePeer` and `from_remote_peer` exist but are not wired to any live path (safe
   only because peers never supply URLs); the URL validator does no DNS resolution or address
   pinning, so `RemotePeer` would not stop DNS-based bypasses if it were used on hostnames.
4. libmpv/FFmpeg decode untrusted media in-process with no sandbox.
5. The webview is trusted; `diag_export` can write to any absolute path the user can write.
6. Approved guest tokens expire with the original invite (2 h) and cannot be refreshed in place.
7. Local SQLite stores raw URLs (including query tokens) for history and playlists; no encryption.
8. Release CSP still permits `localhost:1420` in `connect-src`.
9. JSON payloads ignore unknown fields (no `deny_unknown_fields`).
