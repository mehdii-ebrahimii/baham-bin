# Technical Specification — Baham Bin (هم‌بین)

Version 0.1.0 · Protocol version 1 · Status: implemented (see ROADMAP for what is partial).

This specification is the normative reference for behaviour. Field-level protocol details live in
[PROTOCOL.md](PROTOCOL.md); state machines in [STATE_MACHINES.md](STATE_MACHINES.md).

## 1. Functional scope

### 1.1 Media playback
- **Local files** by picker, drag & drop, OS "open with"/CLI argument, single-instance forwarding,
  and playlist. Supported containers (as demuxed by FFmpeg through libmpv): MP4, MKV, AVI, WebM,
  MOV, MPEG, TS, M4V, plus subtitle sidecars (srt, ass, ssa, vtt, sub).
- **URLs**: direct HTTP(S) media, HLS (`.m3u8`), DASH (`.mpd`). Source classification and a bounded
  range probe run before load; redirects are followed only to allowed schemes/hosts (no SSRF to
  loopback/link-local/metadata addresses unless the user typed a loopback URL explicitly for local
  testing, in which case it is shown in the UI).
- **Playback features**: play/pause, seek (absolute, relative ±5 s / ±30 s), frame step while
  paused, speed 0.25×–3× (base rate; sync correction multiplies on top), volume/mute, audio track
  selection, subtitle track selection/off, external subtitle add, subtitle delay, subtitle style
  (font, size, color, border), audio delay, aspect ratio, zoom, HLS quality, ambient mode
  (sampled frame colors as CSS gradient), mini-player mode, fullscreen, playlist (play/next/prev/
  remove/clear/save/load/delete), resume from history, auto-next.
- **Hardware acceleration**: `hwdec=auto-safe` by default (configurable). On `HwdecFallback` the
  engine continues with software decoding and the UI reports the active decoder mode.
- **Live streams** are playable but flagged `is_live`; they are excluded from precise sync (no
  scheduled seek/rate correction on live HLS/DASH).

### 1.2 Modes
| Mode | Network | Authority | Summary |
|---|---|---|---|
| Solo | none | local | Offline single-device playback. |
| Manual | none | local contract | Offline time-synchronised playback from a TimeContract (Sync Card / Sync Code). |
| Host | embedded WS server | host | Creates/controls a session; approves/denies guests. |
| Guest | WS client | host | Joins a session; follows the authoritative timeline. |

Mode switching is only allowed when not inside an active network session; leaving a session ends
it cleanly for the peer(s).

### 1.3 Manual Time Sync (offline contract)
- A contract contains: `id`, media description (title, duration, size, fingerprint/hash if known),
  `positionMs`, `startUtcMs` (absolute UTC start instant), `rate`, `createdAtMs`, `leadMs`.
- **TimeContract creation**: from the currently loaded media (position defaults to current, start
  time defaults to now + 25 s, editable), or by importing a card/code.
- **Sync Card**: human-readable text block (Persian-labelled key/value lines) that can be copied.
- **Sync Code**: self-contained compact string prefixed `BBMS1.` (base64url of a versioned JSON
  payload with a checksum) — no server lookup.
- **Start-time edit** (`manual_update` / `manual_reschedule`): armed contracts are recomputed
  against the new absolute deadline; running contracts re-anchor.
- **Clock Manager** (`cinema-core/src/clock.rs`): exposes wall clock, UTC, monotonic clock and a
  stable wall time derived from monotonic + anchor. A detected system clock jump (wall vs monotonic
  divergence beyond threshold) while a contract is armed/running triggers `handle_clock_jump`:
  the contract is re-anchored to monotonic time (soft correction) and the user is notified; if the
  jump makes the target unreachable the contract becomes `Missed` and can be re-armed/joined late.
- **Lifecycle**: `Idle → Armed (preload + seek + park) → Running (at absolute deadline) → Finished`.
  `Armed → Missed` if the deadline passed while not ready. `join_late` starts a running contract
  from the contract's predicted position. `resume_contract` re-arms after a pause.
- **Offline follower**: while Running, a local target generator computes
  `contract.positionMs + (monotonic_now − anchor_mono) × rate` and the drift controller applies
  soft rate correction / hard resync exactly as in network mode (correction disabled during
  buffering/seeking/paused).
- **Countdown**: cinematic fullscreen-safe countdown shown from `remaining ≤ 10 s`; optional
  (pref) audio ticks in the last 5 seconds and a start chime. Countdown duration and lead are prefs.

### 1.4 Host Session
- Host chooses bind address (default **Auto**: Tailscale IP if available, else private LAN IP,
  loopback only as explicit last option) and port (default 47821). Wildcard binds are rejected.
- Starting creates an invite (token, expiry 2 h). The UI exposes: copy invite text, copy code,
  view address(es), rotate/revoke invites. Expired invites are rotated automatically when needed.
- Join requests appear as pending approvals with device name/id, address and (if provided) media
  info. Host may approve/reject; auto-approve is an explicit pref. Timeouts and rejections send a
  typed reason (`not_approved`, `rejected`, `bad_token`, `expired_token`, `revoked`, `kicked`,
  `rate_limited`, `session_full`, `version_mismatch`…).
- Host controls: kick device, revoke invites, set control mode, set buffering policy, grant control
  (in `request_control` mode), confirm/adjust media match per guest.
- Host leaving/stopping sends `SessionEnd` to all guests, records a session summary in history
  and stops the listener (all open connections are closed with `SessionEnd`).

#### 1.4.1 Host Transfer (advanced)
- The host may hand authority to **one** approved, connected guest (no open barrier, no transfer in
  flight). The proposal pauses the timeline (`pauseReason = host_transfer`) and freezes the
  authority: all `USER_INTENT`s are rejected with `transfer_in_progress` until commit/abort.
- The chosen guest sees a prompt with a 12 s countdown and may accept or decline. On accept it
  prepares its own embedded server under the normal rules (private address only via Auto
  Tailscale → LAN → loopback, ephemeral port, fresh migration invite) and answers with a handoff
  invite; if it cannot, or is not ready within 12 s, it aborts (`prepare_failed`).
- On accept the old host freezes the state at the exact position (paused, `host_transfer`), bumps
  the epoch, broadcasts `HOST_TRANSFER { phase: commit, newEpoch, newHostDeviceId, state, handoff }`
  to everyone, permanently drops its authority, stops its listener quietly (no `SessionEnd`) and
  joins the new host as a normal guest.
- The new host activates on `COMMIT` at the new epoch with the handed, paused timeline, keeps the
  media revision everyone already loaded and admits the old session's participants through the
  migration token for at most 60 s (only the expected device ids, auto-accepted). Other guests
  migrate automatically after ~450 ms. After all expected devices joined (or 60 s) the migration
  token becomes an ordinary approved token for reconnects.
- Aborts (`declined`, `cancelled`, `timeout`, `prepare_failed`, validation) leave the old host as
  the single authority; the timeline stays paused until someone resumes it.
- Invariants: never two authorities; epoch increases by exactly 1 per transfer; the new host never
  binds a wildcard or public address; the protocol carries no files or commands (only the timeline
  state and the new host's invite code). Details: PROTOCOL.md §5.12, ADR 0005.

### 1.5 Join Session
- Accepts: invite code (compact), full invite text, or manual fields (`host`, `port`, `sessionId`,
  `token`, optional `tls` flag reserved).
- Hostname resolution accepts Tailscale IPs, MagicDNS names, `.ts.net`, and LAN IP/hostnames.
- Guest flow: connect → authenticate (pending approval possible) → `SessionInfo` → clock probe
  bursts → `MediaInfo` → local media matching UI → `Prepare` → READY → countdown → synchronized.
- Guest never opens host paths/URLs; the guest picks/opens its own copy of the film. Media
  matching tells the guest what the host is playing (title, duration, hash/fingerprint) and
  whether the guest's loaded local file matches (exact hash, sampled fingerprint, duration within
  tolerance, metadata similarity) with warnings (quality/edition differences) — never blocks on
  quality, blocks play only on clearly different cuts when `media_mismatch_blocks_play` is on.

### 1.6 Control modes and permissions
| Mode | Who may issue playback intents |
|---|---|
| `host_only` | Host only. Guests see controls disabled with explanation. |
| `shared` (default) | Host and all approved guests; host authority serialises intents. |
| `request_control` | Host and guests currently granted control (`grant_control`). Others send a control request that the host approves/denies. |
| `guest_view_only` | Host only; guests have no request path (pure watch). |

Every `UserIntent` carries a `commandId`; duplicates are ignored. Intents from guests are only
accepted if the connection is authenticated, bound to the session/epoch, and permitted.

### 1.7 Buffering policies
- **Strict**: the session waits for every connected guest before resuming after a buffering event
  (bounded by a timeout, with host notices), keeping playback closer to frame-accurate at the cost
  of pauses.
- **Independent**: a buffering guest pauses itself, catches up via drift correction when it
  resumes, and the session keeps running.

### 1.8 Settings (per-user, stored locally)
Playback (hwdec, default rate, resume, auto-next, countdown duration/sound, manual lead/sound,
ambient, cinematic auto-hide, volume/mute), sync tuning (deadband, soft max, hard resync, max rate
correction — bounded to safe ranges), network (default port, network countdown, control mode,
buffering policy, auto-approve), subtitles (font, size, color, border, delay), audio delay, aspect,
zoom, device name, hash sharing toggle. Settings are local to the device/user and never pushed to
the peer by the protocol (only the user's own device applies them); remote volume is never changed
by the host.

### 1.9 Library & history
History (position, rate, finished, resolution/codec), playlists, favorites, bookmarks (rewatch
timestamps with note), recent media, session records. History is saved periodically while playing
and on stop/EOF/exit; `resumePlayback` restores position if 15 s < pos < duration − 15 s.

### 1.10 Diagnostics (Session Diagnostics panel)
Only real, locally measured data: connection state & transport kind, bind/route info, RTT,
jitter, clock offset & uncertainty, authoritative/expected/local positions, drift, rate
correction, buffer values, heartbeat age, state revision, epoch/seq, reconnect attempts, dropped
frames, decoder/HW status, charts of drift and RTT samples, plus sanitized export to a file. No
data leaves the device; export strips tokens/ids/addresses as configured by
`sanitize_diagnostic_text`.

### 1.11 Accessibility
All controls are real buttons/inputs with `aria-label`/`aria-pressed`/`aria-checked`; focus-visible
rings; keyboard operation of all playback/menus; live regions for notices; `prefers-reduced-motion`
disables animations; contrast ≥ 4.5:1 for body text; native `<input type=range>`-style controls
where continuous values are edited; charts have text summaries.

### 1.12 Keyboard shortcuts
Space/K play/pause · ←/→ ±5 s · Shift+←/→ ±30 s · ↑/↓ volume ±5 · M mute · F fullscreen ·
S subtitles · A next audio · C next subtitle · [ / ] rate step · , / . frame step (paused) ·
Esc close dialog/sheet/fullscreen/panel · ? shortcuts help.

## 2. Non-functional requirements
- **Startup**: Rust runtime spawns immediately; webview shows splash until bootstrap snapshot.
- **Resources**: engine runs in native code; webview receives ≤ 10 snapshots/s while playing and
  ≤ 4/s otherwise, no snapshot emission when nothing changed beyond the tick. Tick capped at 40 ms.
- **Offline**: Solo and Manual modes require no network. Host/Guest need only a private link.
- **Portability**: Linux (X11 / Wayland via XWayland), Windows, macOS code paths; libmpv loaded
  dynamically at runtime from `CINEMA_LIBMPV_PATH`, platform search paths.
- **Crash safety**: a panic in a task must not poison the runtime loop; all command handlers
  return `Result<_, String>` to the UI; DB failure falls back to memory.

## 3. Interface contracts (Tauri commands)
Grouped: bootstrap (`get_bootstrap`), media (`open_sources`, `open_url`, `player_control`,
`session_intent`, `playlist_*`), host (`host_start`, `host_stop`, `host_new_invite`,
`host_revoke_invites`, `host_resolve_guest`, `host_kick`, `host_set_control_mode`,
`host_set_buffering_policy`, `host_grant_control`, `host_confirm_match`, `host_transfer_propose`,
`host_transfer_cancel`), guest (`guest_join`,
`guest_leave`, `guest_transfer_respond`), manual (`manual_make_card`, `manual_card`, `manual_apply_card`, `manual_cancel`,
`manual_join_late`, `manual_resume`, `manual_reschedule`, `manual_update`), library
(`library_get`, `history_remove`, `history_clear`, `favorite_set`, `bookmark_add`,
`bookmark_remove`), prefs (`set_prefs`, `set_ambient`, `set_device_name`), network
(`network_overview`, `tailscale_ping`, `tailscale_netcheck`), diagnostics (`diag_snapshot`,
`diag_export`), window (`set_video_surface`, `set_fullscreen`, `set_mini_player`).
Events: `app://state` (AppSnapshot), `app://player` (PlayerUi), `app://notice` (NoticeUi),
`app://reaction` (ReactionUi), `app://ui` (UiCommand from mpv key/mouse bindings).

## 4. Tuning defaults
| Parameter | Default | Notes |
|---|---|---|
| Tick ceiling | 40 ms | loop wakes earlier for scheduled deadlines |
| Player snapshot rate | 10 Hz | state snapshot 4 Hz |
| Deadband | 100 ms | no correction inside |
| Soft correction | ≤ ±3 % rate | proportional inside band |
| Hard resync band | 700–1500 ms | default threshold 1200 ms; hysteresis + cooldown |
| Network countdown | 3000 ms | before scheduled play/resume |
| Manual lead | 25 000 ms | default start offset for new cards |
| Reconnect backoff | 500 ms → 15 s | exponential, full jitter |
| Invite TTL | 2 h | rotated/revoked |
| Auth timeout | 180 s | includes pending approval wait |
| Default port | 47821 | |
| Max message | 16 KiB | `PROTOCOL_VERSION = 1` |
| Local command lead | 80 ms | when host is alone |
| Prep timeout (barrier) | 8 s | guests report Ready/NotReady |
| Degraded after silence | 6 s | connected guest silent |
| Buffer wait notice | 30 s | host notified while waiting |

(Deadband/soft/hard/max-rate and countdown are additionally editable in Settings within clamped
ranges and applied to the live follower/authority config.)
