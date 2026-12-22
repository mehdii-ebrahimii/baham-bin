# Baham Bin — Module Dependency Map

Status: reflects the workspace as it exists in the repository (`Cargo.toml` files, `package.json`,
and the source tree). No crate is published; all crates are path dependencies inside one Cargo
workspace.

## 1. Workspace overview

`Cargo.toml` (workspace root) declares five members:

- `crates/cinema-core`
- `crates/cinema-media`
- `crates/cinema-net`
- `crates/cinema-store`
- `src-tauri` (package `baham-bin`, library `baham_bin_lib`)

Plus the Svelte 5 / TypeScript frontend under `src/` (Vite 8 + Tailwind CSS 4, built to `dist/`,
loaded by Tauri as the webview).

```mermaid
flowchart TB
    subgraph Backend["Rust workspace"]
        TAURI["src-tauri<br/>baham_bin_lib<br/>(Tauri 2 shell, runtime, commands)"]
        NET["cinema-net<br/>(WebSocket server/client,<br/>Tailscale CLI, LAN policy)"]
        MEDIA["cinema-media<br/>(libmpv adapter, sources,<br/>fingerprint, buffer manager)"]
        STORE["cinema-store<br/>(SQLite local storage)"]
        CORE["cinema-core<br/>(protocol, state, session authority,<br/>sync engine, manual sync, security)"]
    end
    subgraph Frontend["Webview (src/)"]
        UI["Svelte 5 UI<br/>App.svelte, components/, lib/"]
    end

    TAURI --> NET
    TAURI --> MEDIA
    TAURI --> STORE
    TAURI --> CORE
    NET --> CORE
    MEDIA --> CORE
    STORE --> CORE
    UI -- "Tauri invoke() commands" --> TAURI
    TAURI -- "app://state, app://player,<br/>app://notice, app://reaction,<br/>app://chat, app://ui" --> UI
```

No other crate-to-crate edges exist: `cinema-media`, `cinema-net` and `cinema-store` do not
depend on each other; `cinema-core` has no dependencies on the other workspace crates and no
I/O (it is UI-free and network-free).

### 1.1 Crate dependency table

| Crate | Path | Depends on (workspace) | Key external dependencies |
|---|---|---|---|
| `cinema-core` | `crates/cinema-core` | – | `serde`, `serde_json`, `thiserror`, `rand`, `blake3`, `base64` |
| `cinema-media` | `crates/cinema-media` | `cinema-core` | `libloading` (dynamic libmpv), `reqwest` (rustls-tls, URL probing), `tokio`, `blake3`, `tracing`, `thiserror` |
| `cinema-net` | `crates/cinema-net` | `cinema-core` | `axum` (ws, http1, tokio), `tokio-tungstenite`, `if-addrs`, `tokio`, `futures-util`, `parking_lot`, `rand`, `tracing`, `thiserror` |
| `cinema-store` | `crates/cinema-store` | `cinema-core` | `rusqlite` (bundled SQLite), `parking_lot`, `tracing`, `thiserror` |
| `baham-bin` (`src-tauri`) | `src-tauri` | `cinema-core`, `cinema-media`, `cinema-net`, `cinema-store` | `tauri` 2, `tauri-plugin-dialog`, `tauri-plugin-clipboard-manager`, `tauri-plugin-single-instance`, `tokio`, `tracing`, `tracing-subscriber`, `parking_lot`, `rand`, `blake3`, `base64`, `reqwest` (rustls-tls, stream — installer downloads), `futures-util`, `sha2`, `flate2` (gzip index); Linux: `gtk` 0.18, `gdkx11` 0.18, `x11-dl` 2; build: `tauri-build` |

Dev-dependencies: `cinema-media` adds `tokio` (macros, rt-multi-thread, time),
`cinema-net` adds `tokio` (rt-multi-thread, macros, time), `cinema-store` adds `tempfile`.
`cinema-core` has no dev-dependencies (its integration test uses only the crate itself).

Workspace dependencies are declared in the root `Cargo.toml` (`serde`, `serde_json`, `thiserror`,
`tokio`, `tracing`, `rand`, `blake3`, `base64`, `parking_lot`, `futures-util`). The workspace
edition is 2021, `rust-version = 1.80`.

---

## 2. `cinema-core` — pure domain logic

`crates/cinema-core/src/lib.rs` re-exports modules and the most-used types:
`protocol::{BufferingPolicy, ControlMode, Envelope, Message, Role}`,
`state::{PlaybackPhase, PlaybackState, ScheduledCommand, TimelineSegment}`,
`statemachine::{PlayerPhase, SessionPhase}`.
Dependencies: only pure crates; no I/O, no sockets, no threads.

| Module file | Responsibility |
|---|---|
| `lib.rs` | Crate root, module declarations, convenience re-exports. |
| `protocol.rs` | Versioned `Envelope` + `Message` enum (30 variants) and all payload structs; structural validation (`Envelope::validate`, size/charset/range limits); replay/duplicate guards `SeqGuard` (128-entry window) and `CommandDedup` (64 ids). Host transfer payloads: `HostHandoff`, `HostTransferMsg`, `HostTransferPhase` (§5.12). |
| `state.rs` | Authoritative `PlaybackState` (piecewise-linear timeline with `current`/`previous` segments, pending `ScheduledCommand`, buffering/pause info), `TimelineSegment`, `ScheduledCommand`, `CommandAction`, `PlaybackPhase`, `PauseInfo`, `BufferingInfo`; timeline evaluation (`position_at`, `phase_at`, `playing_at`, `rate_at`), commits/settles. |
| `statemachine.rs` | `SessionPhase` (17 states) + `SessionFsm` with the explicit transition table, history (64); `PlayerPhase` (9 states) + `PlayerFsm` with transition table. |
| `session.rs` | `SessionAuthority` — the host's single source of truth: guests, control modes, media match state, intents → authoritative `ScheduledCommand`s, Ready barriers, buffering policies (Strict/Independent), buffering resume, resync, telemetry storage, periodic tick, degraded detection, session end. Pure: methods take host time and return `Vec<Effect>` (`Send { to, message }` / `Local(AuthorityNotice)`). Also `AuthorityConfig` defaults, `NetworkQuality`, `validate_host_transfer` (unused). Also host transfer: `commit_transfer_state`, `restore_after_transfer`, `validate_host_transfer*`, timeouts `HOST_TRANSFER_*`. |
| `manual.rs` | Offline Manual Time Sync primitives: `TimeContract` (title, position, absolute UTC start, rate, duration), self-contained Sync Code `BBMS1.<base64url(json)>.<blake3-8hex>`, Sync Card text parse/format, `OfflineTimeline` (expected position / remaining / late), UTC ISO-8601 and timecode helpers (no `chrono`). |
| `media.rs` | Portable `MediaDescriptor` (no paths/URLs/tokens), `SourceKind`, track info, `MatchStatus`, `MediaMatchResult`, `evaluate_match` (hash → exact, fingerprint → equivalent, duration delta thresholds 500 ms / 3 000 ms → probable / offset-required / different-cut, missing duration → unverified). |
| `clock.rs` | `ClockManager` over a `ClockSource`: anchored UTC wall clock (`now`, `wall_ms`), monotonic-derived `stable_wall_ms` used as network "host time", `poll_wall()` jump detection (`WALL_JUMP_THRESHOLD_MS = 1500`), `SystemClock`, test `ManualClock`. |
| `security.rs` | Constant-time compare, secret/URL redaction, `sanitize_display_name`, `display_basename`, `validate_media_url` with `UrlPolicy::{LocalUser, RemotePeer}` (SSRF guard: private/loopback/CGNAT/link-local and private hostname suffixes, numeric-host bypasses), `RateLimiter` token bucket, `is_safe_relative_name`. |
| `diagnostics.rs` | `RollingStats` (mean, max-abs, nearest-rank percentiles), `DiagnosticsCollector` (drift window 600 / history 240 points, RTT window 120, jitter last, counters), `MetricsSummary`, `ChartPoint`, `sanitize_diagnostic_line/text` for export. |
| `ids.rs` | Random ids from `OsRng`: session ids `BB-XXXX-XXXX`, tokens (32 bytes base64url), device ids, command/prep/message ids. |
| `sync/mod.rs` | Module root; `LeadConfig` + `compute_lead_ms` (lead-time policy), `backoff_delay_ms` (exponential backoff with full jitter), re-exports. |
| `sync/clock_sync.rs` | NTP-like 4-timestamp estimator: `ClockSample`, `SampleVerdict`, `SharedClock` (sliding window 24, min-RTT reference, outlier filter, jitter EWMA, dispersion, uncertainty, calibration after 10 samples, ±10 ms/sample smoothing, 250 ms reseed, reset). |
| `sync/drift.rs` | `DriftController`: deadband → soft rate correction (smoothstep, ±`max_rate_correction`, hysteresis) → hard resync with sustain time and cooldown; `DriftConfig`, `DriftAction`, `DriftOutput`, `PlaybackFlags`. |
| `sync/barrier.rs` | `ReadyBarrier` (required/ready sets, `mark_ready` verdicts, `mark_declined`, expiry, `remove_device`), `command_from_barrier`. |
| `sync/scheduler.rs` | `CommandScheduler`: pending queue ordered by execution time/sequence, exactly-once execution via `CommandDedup`, stale-sequence rejection, deadline queries, cancel / retain-only / clear. |
| `sync/engine.rs` | `PlaybackFollower`: adopts authoritative `PlaybackState` (epoch/revision rules) or an offline target (`TargetSource::{Authority, Offline}`), schedules commands, executes due ones as `PlayerCommand`s, reconciles paused/playing state, applies drift correction; `LocalPlayback`, `FollowerOutput`, alignment thresholds. |
| `tests/simulation.rs` | Deterministic multi-device simulation (network latency/jitter model, host authority + guest follower + drift controller) covering sync under jitter, speed bias, hard resync, buffering policies, control modes, media mismatch, barriers, ordering of simultaneous intents. |

---

## 3. `cinema-media` — media engine

`crates/cinema-media/src/lib.rs` declares `MediaError`, `create_engine`, `libmpv_available` and
re-exports `mpv::{EngineEvent, LoadRequest, MpvConfig, MpvEngine, PlayerStatus, TrackInfo, VideoInfo}`.
Depends on `cinema-core` (for `MediaDescriptor`, `PlayerPhase`, `UrlPolicy`, redaction).

| Module file | Responsibility |
|---|---|
| `lib.rs` | Crate root, `MediaError` variants, engine construction helper (`create_engine` = create → configure → initialize → input bindings), `libmpv_available`. |
| `mpv_sys.rs` | Minimal `libloading` bindings to the libmpv C API (`mpv/client.h`); loads `libmpv` at runtime (no link-time dependency), property/event C types and function table. |
| `mpv.rs` | Safe `MpvEngine` wrapper: engine lifecycle, property observers on a dedicated event thread, lock-guarded `PlayerStatus`, `recompute_phase` (drives `PlayerPhase`), `EngineEvent` stream (`Loaded`, `PhaseChanged`, `BufferingStarted/Ended`, `Eof`, `FileError`, `HwdecFallback`, `ClientAction`, `TracksChanged`, `SeekFinished`, `StartedFile`), playback control (load/play/pause/seek/speed), tracks, subtitles, style, delays, aspect/zoom, HLS bitrate, OSD/text, ambient colour sampling, hwdec failure detection and software fallback, `descriptor()` (builds a `MediaDescriptor`). |
| `source.rs` | `classify_source` (absolute local file or http/https URL, extension → `DirectUrl`/`Hls`/`Dash`; other schemes rejected), `probe_url`/`probe_url_with_policy` (reachability, HTTP Range seekability, HLS master variant parsing, live detection, DASH MPD parsing, redirect hops re-validated against the URL policy, response size cap), `ResolvedSource`, `ProbeReport`, `HlsVariant`, `DashInfo`, subtitle extension check. |
| `fingerprint.rs` | Full-file BLAKE3 hash (4 MiB streaming chunks), sampled fingerprint (`sample1:` — 16 × 64 KiB windows with offsets), `enrich_descriptor`, external subtitle discovery (same stem + supported extension). |
| `buffer.rs` | `BufferManager` + `BufferConfig`: EWMA buffer level/slope, `BufferHint` (Healthy/Low/Critical), predicted stall, `cache-secs` grow/shrink recommendation, quality-downshift advisory, ready-to-resume heuristic. |
| `tests/mpv_engine.rs` | Opt-in integration tests against a real libmpv and a real sample video (skipped when unavailable); includes hwdec failure log matching. |

---

## 4. `cinema-net` — private networking

`crates/cinema-net/src/lib.rs` declares `NetError` and re-exports the main types of its modules.
Depends on `cinema-core` (protocol, security).

| Module file | Responsibility |
|---|---|
| `lib.rs` | Crate root, `NetError::{InvalidUrl, BindRefused, Bind}`, re-exports. |
| `server.rs` | Embedded axum WebSocket server: bind guard, `/ws` handler, per-connection task (`tokio::select` over send commands and inbound frames), HELLO/JOIN/AUTH state, per-connection `SeqGuard`, rate limiting, frame-size checks, server-side CLOCK_SYNC and HEARTBEAT handling; `TokenStore`/`Credential` (in-memory invites, approval, revocation, expiry, device binding); `ServerConfig`, `ServerHandle`, `ServerCtl` (send/broadcast/close/resolve_join/shutdown), `ServerEvent`. |
| `client.rs` | `spawn_client`/`client_task`: WebSocket client with HELLO+JOIN/AUTH handshake, per-connection `seq` atomic, 2 s heartbeats with `ACK`, idle timeout, fatal-error handling, automatic reconnect with exponential backoff + full jitter, dropping queued sends while offline; `ClientConfig`, `ClientHandle`, `ClientCtl`, `ClientEvent`, `build_ws_url`, `validate_ws_url`. |
| `lan.rs` | Interface enumeration (`if-addrs`), Tailscale IP detection (100.64.0.0/10, fd7a:115c:a1e0::/48), RFC1918/ULA detection, `lan_interfaces`/`tailscale_interfaces`, `is_allowed_bind_ip` bind guard (never wildcard/public). |
| `tailscale.rs` | Read-only wrapper around the installed `tailscale` CLI (fixed argument lists, no shell, timeout 4 s, binary override via `CINEMA_TAILSCALE_BIN`): `status()` JSON parsing → `TailscaleStatus`/`TailscaleDevice`/`TailscaleState`, `ipv4()`, `ping(target)` → `PingResult`/`PingRoute` (direct vs relay), `netcheck()` → `NetcheckSummary`, `is_valid_ping_target`. |
| `tests/server_client.rs` | In-process server + real client over loopback: join with invite, clock sync, intents with seq; invalid-token rejection; raw attacker frames (hello-required, binary, oversized, duplicate/stale seq, rate limit); reconnect after server restart. |

---

## 5. `cinema-store` — local SQLite storage

Single file `crates/cinema-store/src/lib.rs`; `rusqlite` with bundled SQLite, WAL mode, 2 s busy
timeout, one connection behind a `Mutex`, schema migrations via `PRAGMA user_version` (version 1).
`Cargo.toml` declares a dependency on `cinema-core`, but `lib.rs` does not currently import
anything from it (the edge is declared but unused).

| Module file | Responsibility |
|---|---|
| `lib.rs` | `Store::{open, open_in_memory}`; tables `settings`, `history` (+ index), `playlists`, `playlist_items` (+ index), `favorites`, `bookmarks` (+ index), `sessions`; API for key-value settings, history upsert/list/get/remove/clear/count, favorites, playlists (create/rename/delete/list/items/add/remove), bookmarks (add/list/remove/count), session records (`record_session`, `finish_session`, `sessions`); DTOs `HistoryEntry`, `Playlist`, `PlaylistItem`, `Bookmark`, `SessionRecord`; unit tests (tempfile). |

The database lives at `<app_data_dir>/baham-bin.db` (`src-tauri/src/lib.rs`, `setup`); device id,
device name and preferences are stored in `settings`; if the DB cannot be opened the app falls
back to an in-memory store.

---

## 6. `src-tauri` — Tauri shell and runtime

Depends on all four crates. Package `baham-bin`, library crate `baham_bin_lib` (staticlib, cdylib,
rlib). Tauri permissions are restricted to `core:default`, `core:event`, `core:webview`,
`core:window`, the dialog plugin and clipboard read/write (`src-tauri/capabilities/default.json`);
no shell, HTTP or fs plugin is enabled.

### 6.1 Top-level files

| Module file | Responsibility |
|---|---|
| `main.rs` | Binary entry: when GTK will run on X11 (Wayland session with `DISPLAY`, i.e. XWayland, or an explicit `GDK_BACKEND=x11`) it sets `GDK_BACKEND=x11` if unset and **removes `WAYLAND_DISPLAY` / `WAYLAND_SOCKET`** from the environment, so libmpv's `gpu-context=auto` probe skips its Wayland backends (which precede X11 and ignore `wid`, opening a second toplevel window) and embeds the video into the X11 child window. Then calls `baham_bin_lib::run()`. |
| `lib.rs` | App startup and wiring: tracing (`BAHAM_LOG`), single-instance + dialog + clipboard plugins, command registration, SQLite store, identity/preferences loading, native video surface creation, engine creation (libmpv, `MpvConfig`, env overrides `CINEMA_MPV_VO/AO/HWDEC`, `CINEMA_LIBMPV_PATH`), channel setup (engine events and runtime events merged into one `central_tx`), runtime loop spawn, CLI/second-instance file-open forwarding, window scale tracking. |
| `tailscale_install.rs` | In-app Tailscale installer and login flow (Linux; pure helpers + unit tests are platform-independent). State `TsInstallUi` pushed to the webview via the `app://tailscale-install` event; commands `tailscale_install_start` / `tailscale_install_status` / `tailscale_login_start` / `tailscale_login_cancel` / `tailscale_login_open`. Pipeline: detect platform from `/etc/os-release` + arch, fetch the signed apt repository (`InRelease`, `Packages.gz`, keyring package, newest `tailscale` `.deb`) over HTTPS (official host → USTC mirror; `BAHAM_TS_REPO_BASE` override), verify pinned GPG key fingerprint + `gpgv` signature + SHA-256 chain, stream-download with progress, then `pkexec /bin/bash <workdir>/install.sh <workdir> <user>` runs the fixed root script (`apt-get install` of the verified local `.deb`, `systemctl enable --now tailscaled`, `tailscale set --operator=<user>`). Login spawns `tailscale up`, extracts and validates `https://login.tailscale.com/a/…`, opens it with `xdg-open` only on user click, polls `status --json` until Running/600 s/cancel. `CINEMA_TAILSCALE_BIN` is honoured for both the CLI and login binary. |
| `commands.rs` | Every `#[tauri::command]` exposed to the webview (58 commands, including 5 Tailscale installer/login commands registered from `tailscale_install.rs`): bootstrap, open sources/URL, `session_intent`, `player_control` (maps string control names to `intents::PlayerControl`), host session commands, guest join/leave, manual-sync commands, playlist, library/history/favorites/bookmarks, preferences, ambient, device name, network overview / Tailscale ping / netcheck, diagnostics snapshot/export, video surface rectangle, overlay (`overlay_reaction`, `overlay_chat_popup`, `overlay_dismiss_chat_popup`), fullscreen, mini player. Commands validate input and forward work into the runtime (via `central_tx`) or act on `CoreState` under its mutex. |
| `state.rs` | Shared state types: `AppState { inner }`, `Inner` (app handle, store, clock, engine mutex, surface, core mutex, central event sender, notice/net generation counters, fullscreen OSD queue) with `wall_ms`/`host_stable_ms`/`mono_ms`/`notice`/`with_engine`; `RuntimeEvent`; `HostRuntime`, `GuestRuntime`, `ManualRuntime`, `InviteState`, `NetKind`; `LoadedMedia`, `PlaylistEntry`, `HashState`; `CoreState` (mode, FSMs, loaded media, host/guest/manual runtimes, follower, shared clock, diagnostics, buffer manager, follower outputs, dirty flag, …) and `reset_for_solo`, `local_playback`. |
| `types.rs` | Serializable DTOs shared with the frontend (camelCase): `Preferences` (with `sanitize`, `drift_config`, `lead_config`), `Mode`, `ManualState`, `HostStartOptions`, `JoinOptions`, UI snapshots (`MediaUi`, `SessionUi`, `ManualUi`, `AppSnapshot`, `PlayerUi`, `DiagnosticsSnapshot`, `Bootstrap`, …), and the self-contained invite codec `BBINV1` (`make_invite_code`, `format_invite_text`, `parse_invite`, `validate_invite_fields`). |
| `surface.rs` | Native video surface: on Linux/X11 creates an X11 child window inside the Tauri window (`x11-dl`), obtains the parent XID via `gdkx11`/`gtk`, maps it once at start-up and never unmaps it (mpv's `wid` VO misreads a parent `MapNotify`, see `set_rect` comment), moves/resizes it to the rectangle reported by the frontend (`set_rect`); when hidden it parks the window outside the parent's bounds (clipped by the parent) instead of unmapping; `visible_rect()` exposes the current (x, y, w, h) when visible/mapped for the overlay; non-Linux stub returns the parent handle and ignores rectangles. |
| `overlay.rs` | Native transient overlay above the video surface (Linux/X11; no-op elsewhere): a GTK3 RGBA window that is undecorated, non-focusable, override-redirect (unmanaged, so it sits exactly on the surface rect incl. fullscreen `(0,0)`), kept raised, and made pointer-transparent with an empty XFixes `ShapeInput` region (applied once the X window is viewable). Polled command channel drained on the GTK main loop (`glib::timeout_add_local`, 33 ms); reactions are Pango-markup labels (small sender name + colour emoji, ≤ 4, 3 s life, top-right/top-end), chat popup is a rounded translucent card (name + wrapped text, max 2 lines, 4 s life, bottom-right/bottom-end); fade-in/out; geometry follows `VideoSurface::visible_rect()` translated to root coordinates and the window is hidden whenever there are no items or the surface is hidden. |

### 6.2 `runtime/` — the single async loop

| Module file | Responsibility |
|---|---|
| `runtime/mod.rs` | `spawn_runtime`/`run_loop`: one task owns all state transitions — waits for the next `RuntimeEvent` or the next follower deadline (max 40 ms), handles it, then runs `tick`; `tick` (clock-jump poll, engine status, buffer manager, mode-specific tick, history persistence, ambient colour, fullscreen OSD mirroring, ≤ ~10 Hz UI emission), `handle_engine_event`, buffering events → authority, EOF handling, native-surface client actions → intents, `sync_player_fsm`, `set_session_phase`, `apply_player_commands`, `reason_text`. |
| `runtime/host.rs` | Host runtime: bind-plan selection (`choose_bind`) and embedded server start (`start_host_async`), token/invite lifecycle (`new_invite`, `revoke_invites`, `maybe_reissue_invite`), pending-guest approval (`resolve_pending`), kick, control mode / buffering policy / grant / match confirmation; `handle_server_event` (JoinRequest decisions, mapping guest messages to `SessionAuthority`); `process_host_effects` (send/broadcast envelopes, dispatch notices), host readiness for barriers (`host_readiness`), `tick_host` (network quality from telemetry OWD, authority tick, countdown OSD, follower poll, partner position, session phase, invite rotation), `record_follower_output`. Host transfer: `propose_transfer`, `cancel_transfer`, `handle_guest_transfer_message`, `commit_transfer`, `tick_transfer`, `prepare_transfer_host_async`, `on_transfer_prepared`, `activate_transferred_host`, `buffer_activation_event`. |
| `runtime/guest.rs` | Guest runtime: invite parsing (`resolve_join`), `join_async` (client spawn, event forwarding, guest state init), `handle_client_event`, message dispatch (`handle_message`), `on_auth_result`, state adoption (`on_state`, `on_session_info`), clock probe scheduling and `on_clock_response`, media info/match handling, `on_prepare`, `tick_guest` (probe burst/pacing, state adoption, 1 Hz telemetry, barrier READY/NOT_READY, follower poll, countdown OSD, session phase), `leave`. Host transfer: `on_host_transfer`, `respond_to_transfer`, `tick_guest_transfer`, `migrate_guest_to_new_host`. |
| `runtime/host.rs` (chat) | `Message::Chat` from a guest is re-submitted to `SessionAuthority::handle_intent(UserIntent::Chat { text })` (wire identity ignored); `AuthorityNotice::Chat` broadcasts `Message::Chat` with the authority-filled name/device and emits `app://chat` locally. |
| `runtime/guest.rs` (chat) | `Message::Chat` is cleaned with `clean_chat_text` and emitted as `app://chat` (never persisted or logged). |
| `runtime/intents.rs` (chat/reaction) | `UserIntent::Chat` and `UserIntent::Reaction` are no-ops in Solo/Manual (no local overlay); in Host/Guest they go through the authority/wire. |
| `runtime/manual.rs` | Manual Time Sync runtime: `make_card`, `apply_card`, `arm_contract`, `current_card`, `join_late`, `resume_contract`, `reschedule`, `update_contract`, `handle_clock_jump`, `cancel`/`cancel_silent`, `tick_manual` (readiness, parking, start-at-instant transition, offline follower correction, phase, OSD countdown). |
| `runtime/intents.rs` | `submit_intent`: routes `UserIntent` to local engine (Solo / ManualSync, suspending a manual contract), to the host authority (Host), or over the wire (Guest, with client-side control-mode pre-check); `player_control` for local-only controls (volume, mute, tracks, subtitles, delays, frame step, aspect, zoom, HLS bitrate, local seek); preference persistence (`save_prefs`). |
| `runtime/media.rs` | Media loading pipeline: classify/probe sources off-thread (`open_sources_async`, `probe_for_playlist`), playlist/replace handling (`handle_probed`), `load_probed` (resume position lookup, engine load, prefs applied), `finalize_loaded` (descriptor from engine, sampled fingerprint, background full hash, external subtitles, prefs, publish to authority or report as guest), `handle_hash_done`, `report_local_media` (guest `MEDIA_INFO`), `save_history_now`, `play_playlist_index`. |
| `runtime/snapshot.rs` | Builds every UI DTO from real state only: `build_app_snapshot`, `build_player_ui`, `build_library`, `build_bootstrap`, `build_manual_ui`, host/guest `SessionUi` (participants, barrier, countdown, invite, net), `emit_state` / `emit_player`, name/label helpers. Also `host_transfer_ui` / `guest_transfer_ui` (TransferUi phases). |
| `runtime/diag.rs` | `build_diagnostics` → `DiagnosticsSnapshot` (connection status, endpoint, RTT/jitter/clock, drift/correction, buffer, heartbeat age, revisions, partner estimates, counts, metrics, chart histories, notes), `export_diagnostics` (sanitized text export). |

---

## 7. Tests

| Location | Kind | Scope |
|---|---|---|
| `crates/cinema-core` unit tests (`#[cfg(test)]` in each module) | unit | protocol round-trip/validation/guards, timeline math, FSM tables, clock estimator, drift controller, barrier, scheduler, follower, manual codec, URL policy/SSRF, rate limiter, security helpers. |
| `crates/cinema-core/tests/simulation.rs` | deterministic simulation | full host-authority + guest-follower sessions over a jittery network model (sync quality, soft/hard correction, Strict/Independent buffering, control modes, media mismatch/confirmation, NOT_READY barrier, intent ordering, multi-guest). |
| `crates/cinema-net/tests/server_client.rs` | async integration | real server + real client on loopback (see §4). |
| `crates/cinema-media/tests/mpv_engine.rs` | integration (opt-in) | real libmpv playback/seek/speed, hwdec fallback, log matching. |
| `crates/cinema-store/src/lib.rs` tests | unit | settings, history, favorites, playlists, bookmarks, sessions, file persistence. |
| `src-tauri/src/types.rs` tests | unit | invite codec round-trip/tamper, preference clamping/defaults. |
| `crates/cinema-core/tests/chat.rs` | integration (core) | chat broadcast with authoritative identity, allowed in view-only control mode, empty/control-only text ignored, wire validation bounds (≤ 500 chars, control/bidi rejected), `clean_chat_text` normalisation/cap, per-device rate limit (400 ms min interval, 5 per 5 s). |
| Overlay (E2E, out-of-tree) | pixel/X checks with `xwininfo`, `XGetImage` / XFixes shape probe | Windowed overlay coincides with the surface rect; fullscreen overlay is `1920x1200+0+0` with coloured reaction pixels top-right and popup card bottom-right; input shape is empty (pointer lands on the window below); hidden after the item lifetimes. |

The runtime modules in `src-tauri/src/runtime/` have no automated tests; the guest/host
runtimes are exercised only indirectly through the crate tests above.

---

## 8. Frontend module map (`src/`)

Stack (from `package.json`): Svelte 5 (runes), TypeScript 5.9, Vite 8, Tailwind CSS 4,
`lucide-svelte` icons, `@fontsource-variable/vazirmatn` (Persian UI font), Tauri API and the
dialog/clipboard plugins. `index.html` → `src/main.ts` → `src/App.svelte`.

```mermaid
flowchart LR
    main["main.ts"] --> App["App.svelte"]
    App --> Home
    App --> PlayerView
    App --> DiagnosticsView
    App --> SettingsView
    App --> LibraryView
    App --> Toasts
    App --> Dialogs
    App --> TogetherModal
    PlayerView --> VideoSlot
    PlayerView --> ControlDeck
    PlayerView --> SettingsMenu
    PlayerView --> ChatPanel
    PlayerView --> TogetherPanel
    PlayerView --> ManualPanel
    PlayerView --> PlaylistPanel
    PlayerView --> HostSetupPanel
    PlayerView --> JoinSetupPanel
    TogetherPanel --> TogetherHost
    TogetherPanel --> TogetherGuest
    TogetherHost --> AdvancedSection
    TogetherGuest --> AdvancedSection
    ManualPanel --> AdvancedSection
    DiagnosticsView --> Chart
    Home --> store["lib/store.svelte.ts"]
    PlayerView --> store
    store --> api["lib/api.ts"]
    store --> types["lib/types.ts"]
    store --> format["lib/format.ts"]
    api --> types
```

### 8.1 Library modules (`src/lib/`)

| Module file | Responsibility |
|---|---|
| `lib/api.ts` | Typed wrappers around every Tauri command (`api.*` → `invoke(...)`) and event subscription (`events.onState/onPlayer/onNotice/onReaction/onChat/onUi/onDragDrop` → `listen('app://…')`); `overlayReaction` / `overlayChatPopup` / `overlayDismissChatPopup` commands; native dialog and clipboard helpers (`pickVideoFiles`, `pickSubtitleFile`, `pickSavePath`, `copyText`); extension lists. |
| `lib/types.ts` | TypeScript mirrors of the Rust DTOs in `src-tauri/src/types.rs` and core protocol types (`Mode`, `SessionPhase`, `PlayerPhase`, `PlaybackState`, `ScheduledCommand`, `SessionUi`, `ManualUi`, `DiagnosticsSnapshot`, `Intent`, `HostStartOptions`, `JoinOptions`, …). |
| `lib/store.svelte.ts` | Central Svelte 5 rune store (`app` singleton, class `AppStore`): holds the latest `AppSnapshot`/`PlayerUi`/library/diagnostics/network snapshots and view state (view, side panel, sheet, dialog, toasts, chat messages/open/unread, control visibility, minimal-flow flags `hostStarted`/`joinSubmitted`/`manualCode`); `init()` bootstraps and subscribes to runtime events (`app://reaction`/`app://chat` forward to the native overlay only in host/guest mode; incoming chat while the chat sidebar is closed increments unread and shows the overlay popup); derived `inSession` (host/guest) and `engaged` (host/guest/manual); unified watch flow `openTogetherFlow()` (3-option modal when not engaged, otherwise the left sidebar with primary info + collapsed Advanced); `toggleChat()`, `sendChat()`, `react()` (no-op outside host/guest), `setSubtitlesEnabled()`; host/join/manual success paths open the minimal code + «تأیید» state; wraps all API calls (`togglePlay`, `seekTo`, `host*`, `guest*`, `manual*`, playlist/library, prefs, diagnostics, fullscreen); derived getters for position/duration/buffer; `showControls`/`scheduleHide` for the auto-hiding control overlay. Keyboard shortcuts are handled in `App.svelte`. Host transfer actions `hostTransferPropose` / `hostTransferCancel` / `guestTransferRespond`; deck position in session modes uses `predictedPositionMs`. |
| `lib/format.ts` | Formatting helpers for the Persian UI with LTR numerals for measurements: time/timecode, signed ms, countdown, bytes, bitrate, percent, local clock/date time, "ago", labels for source kinds, match statuses/warnings, control modes, net kinds, actions, reactions (emoji map — shared with the overlay's emoji set). |

### 8.2 Components (`src/components/`)

| Component | Responsibility |
|---|---|
| `App.svelte` | Root layout: initialises the store, switches between `Home`, `PlayerView`, `DiagnosticsView`, `SettingsView`, `LibraryView`, mounts global `Toasts`, `Dialogs`, `TogetherModal`; Esc closes dialog → settings menu → chat → fullscreen → side panel; engine-missing / loading states. |
| `Home.svelte` | Landing page: open file/URL, continue watching (from history), Manual Sync entry, Host/Join session entry, recent media, settings/diagnostics links. Network strip shows the Tailscale state and, when needed, «نصب Tailscale از برنامه» (not installed) or «ورود به Tailscale» (needs login). |
| `PlayerView.svelte` | Player screen: `VideoSlot` (video area) + centered `ControlDeck` with `SettingsMenu` above it, right `ChatPanel` sidebar (host/guest only, opened from the deck's chat button; on narrow widths it replaces the left sidebar), left sidebar host (`TogetherPanel`/`ManualPanel`/`PlaylistPanel`/`HostSetupPanel`/`JoinSetupPanel`), media lobby when a session has no local media yet. |
| `VideoSlot.svelte` | Reports the bounding rectangle of the video area to Rust (`api.setVideoSurface`) together with `window.devicePixelRatio`, so the native X11 child window is positioned over it in physical pixels (the webview DPR is authoritative under fractional desktop scaling; see ADR 0002); hides the surface when covered. |
| `ControlDeck.svelte` | Minimal centered single-row control bar (auto-hides, `mx-auto max-w-3xl`): optional playlist prev/next, ±5 s, play/pause, volume (mute + revealed slider), settings toggle, unified watch button (`openTogetherFlow`, status dot), chat toggle with unread badge (only in host/guest), fullscreen. A single compact attention chip below only when a countdown/barrier/restriction/missed/suspended state needs it. Also hosts `Toasts` inline and `SettingsMenu` above the row. |
| `SeekBar.svelte` | Seek bar with drag preview, buffered range, live/non-seekable guard; emits `seek` intents. |
| `SettingsMenu.svelte` | Unified minimal settings panel above the deck: primary columns for subtitles (on/off switch, track list, add file), audio track, speed chips; collapsible «تنظیمات پیشرفته» (`AdvancedSection` pattern) with subtitle delay/size/border/color, audio delay, aspect ratio, zoom, ambient, mini player, HLS variants, hwdec info, shortcuts and diagnostics links.
| `AdvancedSection.svelte` | Disclosure primitive («پیشرفته», collapsed by default, `aria-expanded`) used by the settings menu, session sidebars and manual panel.
| `TogetherModal.svelte` | Minimal modal flow for the unified watch button: 3 options (host / join / manual), minimal default windows with one primary action plus «تنظیمات پیشرفته…» (opens the full form in the left sidebar), and post-success code + copy + «تأیید» state for host, join and manual sync code.
| `HostSetupPanel.svelte` | Left-sidebar full host settings form (bind mode, Tailscale install/login actions, port, auto-approve, control mode, buffering policy, security notes, «شروع میزبانی»).
| `JoinSetupPanel.svelte` | Left-sidebar full manual connection form (host, port, session id, token, TLS, «ورود به نشست», security notes).
| `ChatPanel.svelte` | Right-sidebar session chat: message log (`role="log"`, plain text only, sender names, auto-scroll), composer (≤ 500 chars, Enter sends / Shift+Enter newline, disabled until authenticated), vertical emoji/reaction rail on the chat's left edge (7 kinds calling `app.react`). |
| `TogetherPanel.svelte` | Left-sidebar host for the unified watch button once engaged: switches between `TogetherHost`, `TogetherGuest` and `ManualPanel` based on mode. |
| `TogetherHost.svelte` | Host session panel: primary info first — status, connected guests, network, invite code with copy beside it, pending guest approval, participants, end session (2-step); everything technical (invite management, control requests, per-guest cards, control mode/buffering policy, sync/barrier details, security notes, Hybrid switch) is inside a collapsed «پیشرفته» section. Host transfer banner (proposed/committing, cancel) and per-guest «انتقال میزبانی» action. |
| `TogetherGuest.svelte` | Guest session panel: primary connection status, session film card + simple match text + open film/URL, control request/release, leave; clock calibration, full match details, participants, sync/barrier/buffering details, network/security notes are inside a collapsed «پیشرفته» section. Host transfer card (incoming prompt with countdown, preparing, migrating). |
| `ManualPanel.svelte` | Manual Time Sync panel (simple by default): quick «ساخت کد سینک» (current position + lead), apply textarea, or for an active contract a state card + actions + sync code with copy beside it; detailed create form, contract grid (incl. UTC), edit contract, change start time, full-text copy/rebuild, diagnostics and notes live inside a collapsed «پیشرفته» section. |
| `PlaylistPanel.svelte` | Playlist queue management (play, remove, clear, save/load/delete saved playlists; locked during host/guest sessions). |
| `DiagnosticsView.svelte` | Session diagnostics: connection/route, clock (offset/RTT/jitter/uncertainty/samples), drift & correction, partner estimates, buffer, engine/hwdec counters, drift/RTT charts (`Chart`), Tailscale ping/netcheck tools, copy/export (sanitized). |
| `Chart.svelte` | Small SVG line chart for `ChartPoint[]` (drift, RTT), optional symmetric Y axis. |
| `SettingsView.svelte` | Preferences editor: playback/picture defaults, experience (countdown, manual lead, ambient, resume, auto-next, cinematic), session defaults (control mode, buffering policy, auto-approve, port, countdown), sync tuning (deadband, soft max, hard resync, max rate correction, manual offset, auto hash), device name, network info. |
| `LibraryView.svelte` | Tabbed library: history, playlists, favorites, bookmarks, past sessions (from SQLite via `library_get`). |
| `Dialogs.svelte` | Remaining modal dialogs: open URL, keyboard shortcuts, save-playlist. (Host/join/manual/together live in `TogetherModal`.) |
| `TailscaleInstallModal.svelte` | In-app Tailscale installer/login wizard (`aria-label="نصب Tailscale"`, z-60): step list, two progress bars (download % with MB readout, install %), source/version line, idle/preparing/done/login/connected/error states; start install, open/copy login URL, cancel login, retry. |
| `lib/store.svelte.ts` additions | `tsInstall` / `tsInstallOpen` state, `app://tailscale-install` subscription, `openTsInstall`, `closeTsInstall`, `startTsInstall`, `startTsLogin`, `cancelTsLogin`, `openTsLoginUrl`. |
| `Toasts.svelte` | Transient notice stack from `app://notice` (inline or global), with dismiss. |

### 8.3 Cross-cutting frontend conventions

- The Rust runtime is the source of truth; the webview gets `app://state` snapshots when the
  runtime is dirty (throttled to ~10 Hz) and `app://player` every ~95 ms; the store replaces its
  snapshot on each event.
- Playback-affecting UI actions call `api.intent({intent: …})` (`session_intent`), never
  control the engine directly; local-only controls call `api.control(name, value, text)`.
- All user-facing text is Persian (RTL); code, identifiers and these docs are English.

---

## 9. Ownership of shared concepts (where to look)

| Concept | Owner |
|---|---|
| Wire format, limits, validation | `cinema-core::protocol` |
| Authoritative timeline | `cinema-core::state` + `cinema-core::session` |
| Session / player FSMs | `cinema-core::statemachine` |
| Clock estimation, drift, barrier, scheduler, follower | `cinema-core::sync::*` |
| Manual contract + Sync Code | `cinema-core::manual` |
| Media matching | `cinema-core::media` + `cinema-media::fingerprint` |
| WebSocket transport, tokens | `cinema-net::server`, `cinema-net::client` |
| Invite code | `src-tauri::types` (`BBINV1`) |
| App mode orchestration | `src-tauri::runtime::{mod, host, guest, manual}` |
| UI DTOs / events | `src-tauri::types`, `src-tauri::runtime::snapshot`, `src/lib/types.ts` |
