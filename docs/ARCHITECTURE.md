# Architecture Design Document — Baham Bin (هم‌بین)

> Private, serverless, watch-together desktop cinema. One native binary per device; one of the
> devices (the host) embeds a small WebSocket server that is reachable **only** over a private
> network path (Tailscale tailnet or the local LAN).

This document describes the implemented architecture. Where the implementation is narrower than
the product brief (roadmap items, simplified modules), this is stated explicitly — see
[ROADMAP.md](ROADMAP.md) and the "Known limitations" section at the end.

## 1. Goals and priorities

| Priority | Goal | How the architecture serves it |
|---|---|---|
| 1 | Player engine quality | libmpv (FFmpeg demux/decode, HW accel with automatic software fallback) rendered into a **native X11 child window**, never through the webview. No frames are copied through JavaScript. |
| 2 | Sync accuracy | Pure, deterministic `cinema-core` sync engine: 4-timestamp NTP-like clock, predicted timeline, scheduled commands with adaptive lead, Ready barrier, deadband / soft-rate / hard-seek drift correction. Fully unit-tested by simulation. |
| 3 | Security & server independence | No external server, no database server. Embedded Axum WebSocket server binds **only** to a Tailscale or private LAN/loopback IP literal. Invite tokens, guest approval, rate limits, strict deserialization limits, no file access or shell execution over the network. |
| 4 | Low resources | Media playback is native (libmpv); the webview is only a thin control deck (Svelte 5 compiled to ~380 KB JS, no framework runtime beyond Svelte). Rust runtime is one Tokio loop + a bounded tick. Idle UI updates are throttled (state 4 Hz, player 10 Hz). |
| 5 | Modern cinematic UX | Dark minimal RTL-first UI (Svelte 5 + Tailwind v4, Vazirmatn). "Viewport + control deck" layout so the native surface is never covered by controls. |
| 6 | Extensibility | Clean crate boundaries; `PlayerEngine` adapter trait; protocol defined as plain serde types; new adapters/modes plug in without touching the sync engine. |

Non-goals: public internet hosting, Funnel, relay servers, accounts, telemetry/analytics,
reading or opening any peer's files or URLs, remote shell, tailnet administration.

## 2. Process and crate topology

```
┌────────────────────────────── Baham Bin process (one per device) ──────────────────────────────┐
│                                                                                                 │
│  Webview (Svelte 5 + TS + Tailwind v4)          Tauri 2 shell (Rust)                            │
│  ┌───────────────────────────────┐  invoke()   ┌──────────────────────────────────────────────┐  │
│  │ src/App.svelte                │ ──────────▶ │ src-tauri/src/commands.rs (IPC surface)      │  │
│  │ src/components/*              │ ◀────────── │ src-tauri/src/runtime/*  (one tokio loop)    │  │
│  │ src/lib/store.svelte.ts       │  events     │   mod.rs  — RuntimeEvent dispatch + tick     │  │
│  │  · view state, toasts         │ app://state │   host.rs — host authority + server events   │  │
│  │  · never owns sync state      │ app://player│   guest.rs— join, clock probe, follower      │  │
│  └───────────────────────────────┘ app://notice│   manual.rs — offline TimeContract           │  │
│            │ VideoSlot (rect)    app://reaction│   media.rs — open/probe/load/finalize        │  │
│            ▼                       app://ui     │   intents.rs — user intents → authority      │  │
│  native X11 child window (wid) ◀── set_video_surface  snapshot.rs / diag.rs (DTO builders)     │  │
│            │                                    │ src-tauri/src/surface.rs (X11 surface host)  │  │
│            ▼                                    └───────────────┬──────────────────────────────┘  │
│  ┌──────────────────────┐   FFI (dlopen)                │            │            │              │
│  │ libmpv (mpv/client.h)│◀──────────────┐   ┌───────────▼──┐ ┌───────▼─────┐ ┌────▼───────────┐ │
│  └──────────────────────┘               │   │ cinema-media │ │ cinema-net  │ │ cinema-store   │ │
│                                         └───│ mpv, sys,    │ │ server,     │ │ SQLite (rusqlite│ │
│                                             │ source, hash │ │ client,     │ │ bundled)       │ │
│                                             └──────┬───────┘ │ tailscale   │ └───────┬────────┘ │
│                                                    │         └──────┬──────┘         │          │
│                                             ┌──────▼────────────────▼────────────────▼───────┐  │
│                                             │ cinema-core (pure: no I/O, no runtime, no UI)  │  │
│                                             │ protocol · state · security · media matching · │  │
│                                             │ session authority · sync/{clock_sync,drift,    │  │
│                                             │ barrier,scheduler,engine} · manual · clock ·   │  │
│                                             │ statemachine · ids · diagnostics               │  │
│                                             └────────────────────────────────────────────────┘  │
└─────────────────────────────────────────────────────────────────────────────────────────────────┘
```

### Crate responsibilities

| Crate | Responsibility | Must NOT |
|---|---|---|
| `crates/cinema-core` | Pure domain logic: wire protocol types + validation, shared state types, security validators/rate limiter, media matching, host `SessionAuthority`, guest/session state helpers, sync primitives (clock sync, drift controller, ready barrier, scheduler, sync engine facade), offline `TimeContract` (manual sync), session/player FSMs, clock, id generation, diagnostics sanitizer. | Do any I/O, spawning, or UI. |
| `crates/cinema-media` | Media engine abstraction: `PlayerEngine` trait, libmpv adapter (`mpv`), dynamic C bindings (`mpv_sys`), source resolution + network probe (`source`), BLAKE3 hashing + sampled fingerprint (`fingerprint`), adaptive buffer manager (`buffer`). | Depend on networking, sessions, storage, Tauri. |
| `crates/cinema-net` | Embedded Axum WebSocket server with token store & approval hooks (`server`), Tokio-tungstenite client with reconnect (`client`), Tailscale CLI wrapper (`tailscale`), local interface discovery (`lan`). | Bind to `0.0.0.0`/`::`, run arbitrary shell, change tailnet settings, call Funnel. |
| `crates/cinema-store` | SQLite persistence (bundled rusqlite): settings/preferences, history, playlists, favorites, bookmarks, session records, cached media metadata. | Store invite tokens, Tailscale credentials, or secrets. |
| `src-tauri` | Tauri shell: window/webview, native video surface, IPC commands, the single runtime loop that owns all mutable app state, DTO construction for the UI, diagnostics export. | Contain sync algorithms (delegates to `cinema-core`). |
| `src/` (frontend) | Presentation only: renders snapshots, collects user intent, forwards commands. Holds no authoritative state. | Compute sync state, trust or render remote content as HTML. |

Dependency direction: `cinema-core` ← `cinema-media`, `cinema-net`, `cinema-store` ← `src-tauri`.
No cycles. `cinema-core` has zero async-runtime or platform dependencies.

## 3. The single runtime loop (heart of the app)

All mutable application state lives in `CoreState` inside `Mutex` fields of `Inner`
(`src-tauri/src/state.rs`). A single Tokio task (`runtime::spawn_runtime` → `run_loop`) owns the
lock and is the **only** writer. Other tasks (Tauri commands, engine event forwarder, hash worker,
server/client tasks, CLI open-file task) never mutate state; they send a `RuntimeEvent` into one
mpsc channel:

```
RuntimeEvent = Engine(EngineEvent) | ClientAction(String)
             | HashDone{..} | Server{generation, ServerEvent} | Client{generation, ClientEvent}
             | OpenSources{sources, autoplay} | Probed{items, autoplay, replace_playlist} | SavedNotice(..)
```

Each loop iteration:
1. `recv()` the next event (or wake at the tick deadline).
2. Apply the event (`handle_runtime_event`) — for server/client events the `generation` is checked
   so events from a stopped/restarted session can never leak into a newer session.
3. Call `tick_*` for the active mode: `tick_host`, `tick_guest`, `tick_manual`, `tick_solo`.
   Host ticks run the `Authority` tick (scheduler → due commands, ready barrier, state broadcast…),
   derive authority state from the real player position, and push scheduled commands to libmpv.
4. Emit UI snapshots: `app://state` (≈4 Hz and on demand), `app://player` (≈10 Hz while playing).
5. Recompute the next wake deadline: `min(40 ms, follower.next_deadline())` so scheduled absolute
   deadlines (countdown → play) are honoured with sub-tick precision.

This design eliminates lock-ordering bugs and data races between async tasks: the loop is
cooperative, every state transition is explicit, and every mode (solo, manual, host, guest) is a
pure function of `CoreState` + incoming events.

### Modes

| Mode | Description | Where |
|---|---|---|
| **Solo** | Local playback, offline. Playlist auto-next, history, resume, bookmarks. | `runtime/mod.rs::tick_solo`, `runtime/media.rs` |
| **Manual (offline contract)** | No network. A `TimeContract` (position, start UTC time, playback rate, title) is shared as a Sync Card / self-contained `BBMS1…` Sync Code. Each device arms against an **absolute UTC deadline** plus its own monotonic clock, preloads, shows a cinematic countdown, then runs an offline follower that applies the same soft/hard drift correction. System clock jumps are detected and compensated. | `cinema-core/src/manual.rs`, `runtime/manual.rs`, `runtime/intents.rs` |
| **Host Session** | Embedded server + `SessionAuthority`. Host is the source of truth; guests join by invite code or LAN/tailnet address and must be approved (unless auto-approve is on). | `cinema-net/src/server.rs`, `cinema-core/src/session.rs`, `runtime/host.rs` |
| **Guest Session** | Connects, authenticates, calibrates the shared clock (NTP-like bursts), receives media matching info, prepares the local media, reports READY, follows the authoritative timeline with predictive drift correction. | `cinema-net/src/client.rs`, `runtime/guest.rs` |

**Hybrid Sync:** a guest whose connection degrades (or a host that wants to) can capture the current
session timeline as a manual `TimeContract` and continue offline — `runtime/guest.rs` / snapshot
`session.hybrid_card` → `manual_apply_card`.

## 4. Playback pipeline

1. **Source intake** — file picker, OS "open with"/CLI args/single-instance forwarding, drag & drop,
   playlist, direct URL, or playlist file (M3U). Every source goes through validation in
   `cinema-core::security` (local path normalization & extension allow-list; URL scheme allow-list
   `http/https`, length limits, private/loopback/metadata-address (SSRF) checks, redirect handling).
2. **Probe** (`runtime/media.rs::open_sources_async`) — local files: metadata via libmpv/FFprobe-like
   probe; URLs: classify as direct / HLS (`.m3u8`) / DASH (`.mpd`) with a bounded HTTP range probe
   (reqwest + rustls), extracting content type, length, accept-ranges. Live streams (HLS without
   `#EXT-X-ENDLIST`, or DASH `type="dynamic"`, or unknown duration) are flagged `is_live` and are
   excluded from precise sync / scheduling.
3. **Load** — a `LoadRequest` is sent to the media engine. The engine is an actor thread that owns the
   mpv handle; it emits `EngineEvent`s (Loaded, PhaseChanged, Eof, FileError, HwdecFallback,
   BufferingStarted/Ended, ClientAction for mpv-bound keys/mouse).
4. **Finalize** — descriptor (title, duration, tracks, video info, decoder/hwdec), sampled
   fingerprint, external subtitles discovery, per-user prefs (audio/sub track, subtitle style &
   delay, aspect, zoom, speed), background full BLAKE3 hash → `HashDone` for media matching.
5. **Render** — mpv draws into the X11 window id (`wid`) reported by the webview's `VideoSlot`. On
   Wayland, the app forces `GDK_BACKEND=x11` (XWayland) because an embedded foreign window is only
   reliably available through X11 (see ADR-0002).
6. **Control** — user actions become **intents** (`Intent` in `cinema-core::protocol`):
   - Solo/Manual: applied locally.
   - Host: passed to `SessionAuthority::handle_intent`, which validates permission, mutates the
     authoritative state, and returns scheduled commands + effects for the host player and broadcast.
   - Guest: permission pre-check (control mode), then sent as `Message::UserIntent`; the guest's
     player is only moved by commands from the host (no local feedback loops).

## 5. Synchronization model (summary — details in PROTOCOL.md)

- **Authoritative Playback State** lives only on the host: `PlaybackState` (media identity, playing,
  anchor position, anchor host time, rate, revision, seq). The authoritative position at time `t` is
  `anchor_pos + (t − anchor_host_time) × rate`.
- **Shared clock:** each guest estimates host-clock offset with 4-timestamp exchanges
  (t0 client send, t1 host recv, t2 host send, t3 client recv): offset = ((t1−t0)+(t2−t3))/2;
  RTT = (t3−t0)−(t2−t1); uncertainty tracks min-RTT of recent samples. Monotonic clocks are used on
  both sides so wall-clock jumps don't disturb running sessions.
- **Scheduled commands:** the host never says "play now"; it says "at host time T, be at position P
  with rate R". Lead is adaptive to measured RTT/jitter, bounded to `[min,max]`.
- **Ready barrier:** before a scheduled start/resume the host sends `Prepare`; each guest preloads,
  seeks and reports `Ready` (or `NotReady`); the start waits for all or times out.
- **Predictive timeline + drift correction:** the guest predicts where the authoritative position
  will be when its command executes. Correction policy (`cinema-core/src/sync/drift.rs`):
  - `|drift| ≤ deadband` (default 100 ms): do nothing.
  - deadband < `|drift| ≤ soft threshold`: adjust playback rate by at most ±3 % (soft correction).
  - `|drift| > hard threshold` (700–1500 ms band, default 1200 ms): hard seek, with hysteresis and
    a cooldown before another hard action.
  - Correction is **disabled** while buffering, seeking, paused, or before the media is ready — so
    it never fights the user or the buffer.
- **Resilience:** reconnect uses exponential backoff with full jitter (500 ms → 15 s), then performs
  a `StateSnapshot` recovery (resync from the latest authority revision; no event replay).
  Epoch/seq/revision + `commandId`/dedup windows reject duplicates, stale and cross-session messages.
- **Manual mode** reuses the same drift follower against a local target generator
  (`TargetSource::Offline`) driven by the contract's absolute UTC start time + monotonic anchor.

## 6. Security architecture (summary — details in THREAT_MODEL.md)

- Server binds only to an IP literal explicitly permitted by `is_allowed_bind_ip` (Tailscale
  100.64/10 or fd7a:115c:a1e0::/48, RFC1918 LAN, loopback). Wildcard addresses are refused;
  pre-flight checks against local interfaces; the bound address is reported to the UI.
- Invites: high-entropy tokens (OS RNG, 256-bit, base64url), TTL 2 h, rotation, revocation; pending
  join requests are held for explicit host approval with timeout; rejected/kicked devices get codes.
- Protocol: every message is size-limited (`MAX_MESSAGE_BYTES` 16 KiB) and fully deserialized by
  serde with deny-unknown-fields structs where applicable; ids/lengths validated; per-connection
  rate limiter; auth timeout; heartbeats; slow/malformed clients closed.
- No tokens in logs (sanitizer for diagnostics & log lines). No credentials stored.
- Tauri capabilities are minimal (core defaults + dialog + clipboard text), CSP restricts the
  webview; no remote content is ever loaded in the webview.
- Peer-supplied data is display-only: guest file paths are never opened by the host (and vice
  versa); hosts only tell guests a **description** (title, duration, hash) for matching; the guest
  opens its own local file chosen by the user.

## 7. Persistence

SQLite (bundled rusqlite) in the OS app-data directory (`app_data_dir/baham-bin.db`). Tables cover
settings key/value, per-user preferences, history, playlists + items, favorites, bookmarks, session
records, recent media and media metadata cache. If the DB cannot be opened the app falls back to an
in-memory store so playback still works.

## 8. UI architecture

- `src/lib/store.svelte.ts` — `AppStore` (Svelte 5 runes) holds view routing, panels/sheets/dialogs,
  toasts and the latest snapshots. All mutations are `api.*` invocations; the store never mutates
  backend state optimistically except for transient UI (drag previews, local reaction echo).
- `VideoSlot.svelte` — an empty rectangle in the "viewport" row; a `ResizeObserver` reports its
  CSS-pixel rect + visibility to `set_video_surface`, the Rust side converts to physical pixels with
  the window scale factor. When a dialog/sheet that would overlap the viewport opens, the surface
  is hidden so webview overlays are never drawn underneath it.
- Layout is **viewport + control deck**: the native surface occupies the stage row; the control deck
  and side panels are in separate rows below/beside it, so they are never occluded.
- Host sessions mirror notices to mpv OSD in fullscreen (the webview is not visible then).
- The diagnostics view draws charts exclusively from real samples recorded by the runtime.

## 9. Known limitations (honest status)

- **Host transfer** is two-party and host-initiated: the host picks one connected guest, the
  timeline is frozen while the guest prepares its own private-only embedded server, and on
  `COMMIT` the new host activates at `epoch + 1` with the handed state (paused at the exact
  position) while the old host and the other guests migrate to the new server through a 60 s
  migration token. It is not an automatic failover: if the host disappears without transferring,
  **Hybrid Sync** (continue as a manual contract) is the fallback.
- **Timeline-driven deck position**: in host/guest/manual-sync modes the control deck shows the
  timeline-predicted position, so the runtime refreshes the state snapshot at ~4 Hz even when no
  event marks the state dirty.
- **DASH** streams are played via libmpv/FFmpeg's adaptive demuxer; manual quality selection is
  exposed for HLS via `hls-bitrate`; DASH quality selection is automatic only.
- **TLS on the embedded server**: the server speaks `ws://` only. On a tailnet, WireGuard provides
  transport encryption and device authentication; on plain LAN, the invite token is the only
  secret, which is why LAN binding is explicit, opt-in and never public. See THREAT_MODEL for the
  reasoning and residual risk.
- **Wayland** runs through XWayland (`GDK_BACKEND=x11`) for the embedded video window.
- **Picture-in-Picture** is represented by a compact always-on-top mini-player window mode rather
  than the browser PiP API.
- **macOS/Windows**: code paths are cross-platform (surface selection is runtime-gated; libmpv is
  loaded from PATH/standard locations), but the delivered verification in this workspace was done
  on Linux. Windows/macOS need their own libmpv shared library and a native-surface check.
- **Signed installers / auto-update** are not produced; `cargo tauri build` produces bundles when
  the platform toolchain is present.
