# Media Adapter Interface — Baham Bin (هم‌بین)

This document describes the media layer as implemented in `crates/cinema-media` and how the Tauri
runtime (`src-tauri/src`) drives it. It is written against the code; items that the brief or
`docs/ARCHITECTURE.md` mention but that do **not** exist in the code are called out explicitly.

**Important accuracy note.** There is **no `PlayerEngine` trait and no `PlayerEvent` type in this
codebase** (grep finds `PlayerEngine` only in `docs/ARCHITECTURE.md:20,65`). The actual adapter is:

- a concrete struct `MpvEngine` with inherent methods (`crates/cinema-media/src/mpv.rs:262-793`),
- an event enum `EngineEvent` sent over a `tokio::sync::mpsc::UnboundedSender<EngineEvent>`
  (`mpv.rs:140-155`),
- a snapshot struct `PlayerStatus` read through `MpvEngine::status()` (`mpv.rs:63-98, 435-437`).

The runtime is hard-wired to `MpvEngine` (`src-tauri/src/state.rs:49` `engine: Mutex<Option<MpvEngine>>`,
`state.rs:105-108` `with_engine`). Section 10 describes the de-facto interface a new backend must
provide and the concrete changes needed to make it pluggable.

## 1. Crate layout

| File | Responsibility |
|---|---|
| `crates/cinema-media/src/lib.rs` | Public re-exports, `MediaError`, `create_engine()`, `libmpv_available()`. |
| `crates/cinema-media/src/mpv.rs` | `MpvEngine`: lifecycle, control, property observers, event thread, hwdec fallback, status snapshot, OSD, ambient colour. |
| `crates/cinema-media/src/mpv_sys.rs` | Dynamic (dlopen) bindings to `mpv/client.h` via `libloading`; process-wide API table. |
| `crates/cinema-media/src/source.rs` | `classify_source` (path/URL/scheme validation), HLS/DASH text parsing, HTTP probe. |
| `crates/cinema-media/src/fingerprint.rs` | BLAKE3 full hash, sampled fingerprint, external subtitle discovery. |
| `crates/cinema-media/src/buffer.rs` | Pure `BufferManager` that turns engine samples into cache hints. |

The crate depends on `cinema-core` (types only: `MediaDescriptor`, `SourceKind`, `PlayerPhase`,
`security` helpers) and knows nothing about networking, sessions, SQLite, or Tauri
(`crates/cinema-media/Cargo.toml`).

## 2. Data types

### 2.1 `EngineEvent` (the "PlayerEvent" — `mpv.rs:140-155`)

| Variant | Meaning | Emitted at | Handled by runtime at |
|---|---|---|---|
| `Loaded { duration_ms: Option<f64> }` | File loaded, first frame/time available. | `mpv.rs:895-907` (`MPV_EVENT_FILE_LOADED`) | `runtime/mod.rs:300-302` → `media::finalize_loaded` |
| `PhaseChanged(PlayerPhase)` | Derived player phase changed. | `mpv.rs:893, 1069, 1217, 1261` | `runtime/mod.rs:303-308` (EOF on `Ended`) |
| `BufferingStarted { position_ms }` | `paused-for-cache` became true. | `mpv.rs:1208-1211` | `runtime/mod.rs:346-350` → host/guest buffering notices |
| `BufferingEnded { ready, buffered_ms, position_ms }` | `paused-for-cache` cleared (`ready` = phase is Playing or Paused). | `mpv.rs:1211-1214` | `runtime/mod.rs:351-353` |
| `Eof` | End of file reached. | `mpv.rs:933-943` (`MPV_EVENT_END_FILE` + `EOF`) | `runtime/mod.rs:315-317` |
| `FileError { message }` | Load/playback error; `message` is sanitized before UI/state. | `mpv.rs:926-932` | `runtime/mod.rs:318-341` (sets `last_error`, phase `Error`, sends `NOT_READY` to host if a prep was pending) |
| `HwdecFallback { from }` | Hardware decode failed; engine switched to `hwdec=no` and reloaded. | `mpv.rs:1068` | `runtime/mod.rs:342-345` (warning notice) |
| `ClientAction(String)` | Key/mouse binding on the native surface (`script-message cinema <action>`). | `mpv.rs:987-1007` | `runtime/mod.rs:472-487` (turned into user intents / UI commands) |
| `TracksChanged` | `track-list` property changed. | `mpv.rs:1145-1149` | `runtime/mod.rs:312-314` (mark dirty) |
| `SeekFinished` | Playback restarted after a seek. | `mpv.rs:945-951` | `runtime/mod.rs:312-314` (mark dirty) |
| `StartedFile` | `MPV_EVENT_START_FILE`. | `mpv.rs:877-894` | `runtime/mod.rs:309-311` (mark dirty) |

Events are forwarded by a small task into the runtime channel as `RuntimeEvent::Engine`
(`src-tauri/src/lib.rs:185-194`, `state.rs:35`).

### 2.2 `PlayerStatus` (`mpv.rs:63-98`, defaults `mpv.rs:100-137`)

Polled snapshot, not pushed. The runtime calls `engine.status()` on every tick (≤ 40 ms) and for
UI snapshots (`runtime/mod.rs:124`, `snapshot.rs:442`).

| Field | Source | Notes |
|---|---|---|
| `phase: PlayerPhase` | Derived in `recompute_phase` | See 2.3. |
| `loaded`, `loading` | `MPV_EVENT_FILE_LOADED` / `START_FILE`, cleared by `stop()` | |
| `position_ms`, `duration_ms` | `time-pos`, `duration` | seconds → ms. |
| `paused` | `pause` | |
| `seeking` | `seeking`, `MPV_EVENT_SEEK` / `PLAYBACK_RESTART` | |
| `buffering`, `buffering_percent` | `paused-for-cache`, `cache-buffering-state` | |
| `eof_reached`, `idle`, `vo_configured` | `eof-reached`, `core-idle`, `idle-active`, `vo-configured` | |
| `seekable` | `seekable` | |
| `speed`, `volume`, `muted` | `speed`, `volume`, `mute` | |
| `cache_duration_ms` | `demuxer-cache-duration` | Input for `BufferManager`. |
| `network` | `demuxer-via-network` (also set from `LoadRequest.kind`) | |
| `tracks: Vec<TrackInfo>` | `track-list` (node) | `TrackInfo` at `mpv.rs:27-44`. |
| `video: VideoInfo` | `video-params`, `video-codec`, `audio-codec-name`, `audio-params`, `file-format`, `container-fps`, `video-bitrate`, `track-list` | `VideoInfo` at `mpv.rs:48-61`. |
| `hwdec_requested`, `hwdec_current`, `hwdec_failed` | config / `hwdec-current` / fallback | See §7. |
| `dropped_frames`, `decoder_dropped_frames` | `frame-drop-count`, `decoder-frame-drop-count` | |
| `current_vo`, `title`, `file_format`, `stream_name` | `current-vo`, `media-title`, `file-format`, `path` | `stream_name` is **redacted/basename only** (`mpv.rs:1189-1196`). |
| `error`, `last_error_log` | `END_FILE` error / sanitized log lines | |
| `input_enabled` | set by `install_input_bindings` | |

### 2.3 `PlayerPhase` derivation (`mpv.rs:1226-1261`)

`Error` if `error` set; `Empty` if not loaded/loading; `Loading` while loading or paused at
position 0 on a network source before `vo-configured`; `Ended` on `eof-reached`; `Buffering` /
`Seeking`; `Paused`; otherwise `Playing`. Every change is emitted as `PhaseChanged` (from
`recompute_phase`) and `on_property` also pushes `PhaseChanged` when the phase differs before/after
an update (`mpv.rs:1216-1218`) — so a consumer must tolerate duplicate `PhaseChanged` events.

### 2.4 Request and configuration types

- `LoadRequest` (`mpv.rs:158-166`): `url` (absolute local path or http(s) URL), `start_ms`,
  `pause_at_start`, `kind: SourceKind`, `hls_bitrate: Option<String>`.
- `MpvConfig` (`mpv.rs:169-198`): `wid: Option<i64>` (native window id), `hwdec` (default
  `"auto-safe"`), `vo` / `ao` overrides, `cache_secs` (30), `demuxer_max_bytes` (128 MiB),
  `demuxer_max_back_bytes` (32 MiB), `input_enabled` (true), `extra_options`.
- `MediaError` (`lib.rs:20-35`): `LibraryUnavailable`, `Init`, `Mpv { op, code, message }`,
  `InvalidArgument`, `Io`, `Source`, `Network`.

## 3. Lifecycle and creation

`create_engine(&MpvConfig, UnboundedSender<EngineEvent>) -> Result<MpvEngine, MediaError>`
(`lib.rs:43-49`) runs `MpvEngine::create` → `configure` → `initialize` → `install_input_bindings`.

- `create` (`mpv.rs:274-292`): resolves the libmpv API (see §4) and calls `mpv_create`.
- `configure` (`mpv.rs:316-382`) applies options **before** `mpv_initialize`, via
  `mpv_set_option_string`, except `wid` which is set as `MPV_FORMAT_INT64` (`mpv.rs:366-380`).
  Options include `config=no`, `terminal=no`, `msg-level=all=warn`, `input-default-bindings=no`,
  `osc=no`, `keep-open=yes`, `idle=yes`, `force-window=no`, `hwdec`, `cache=yes`, `cache-secs`,
  `demuxer-max-bytes`, `demuxer-max-back-bytes`, `cache-pause=yes`, `cache-pause-wait=1.0`,
  `network-timeout=15`, `audio-pitch-correction=yes`, `sub-auto=fuzzy`, a `user-agent`, and
  libavformat reconnect flags in `stream-lavf-o` (`mpv.rs:318-347`). Rejected options are logged
  at debug level and ignored, except `vo`, `ao`, `hwdec` which are fatal (`mpv.rs:357-365`).
- `initialize` (`mpv.rs:385-421`): calls `mpv_initialize`, requests `warn`-level log messages (used
  for hwdec failure detection), registers the observed properties (see 2.2 / `mpv.rs:809-836` plus
  `path`, `media-title`, `idle-active`, `core-idle`, `vo-configured`, `seekable` at `mpv.rs:405-410`),
  and spawns the `mpv-events` OS thread (`mpv.rs:414-419`). The thread holds a `Weak<Inner>` and
  exits when the engine is dropped (`mpv.rs:842-861`); `Inner::drop` calls `mpv_terminate_destroy`
  and joins the thread unless it is dropping from the event thread itself (`mpv.rs:245-260`).
- Startup wiring in the app: `src-tauri/src/lib.rs:196-231` builds `MpvConfig` from
  `Preferences.hwdec` (`auto-safe` / `no`), applies optional env overrides `CINEMA_MPV_VO`,
  `CINEMA_MPV_AO`, `CINEMA_MPV_HWDEC`, then calls `create_engine`. If libmpv cannot be loaded,
  `engine` is `None`, `engine_error` carries a user-facing message (`state.rs:456-463`), and the app
  still runs (UI, sessions, matching) without video.

## 4. Dynamic loading of libmpv (`mpv_sys.rs`)

- `libmpv` is never linked at build time. `load_api()` (`mpv_sys.rs:180-227`) tries candidate
  names in order with `libloading::Library::new`:
  1. the value of `CINEMA_LIBMPV_PATH` if set and non-empty (`mpv_sys.rs:153-157`);
  2. platform defaults: Windows `mpv-2.dll`, `libmpv-2.dll`, `mpv-1.dll`; macOS `libmpv.2.dylib`,
     `libmpv.1.dylib`, `libmpv.dylib` and Homebrew / `/usr/local/lib` paths; Linux `libmpv.so.2`,
     `libmpv.so.1`, `libmpv.so` (`mpv_sys.rs:158-176`).
- Symbols are resolved into a `MpvApi` function table (`mpv_sys.rs:121-140, 204-223`): `create`,
  `initialize`, `terminate_destroy`, `set_option_string`, `set_option`, `set_property_string`,
  `set_property`, `get_property`, `get_property_string`, `free`, `command`, `command_node`,
  `free_node_contents`, `observe_property`, `wait_event`, `error_string`, `request_log_messages`,
  `client_api_version`. Note `get_property` and `client_api_version` are resolved but not called by
  `mpv.rs`.
- The result is cached in a `OnceLock` (`mpv_sys.rs:149, 229-235`) together with the `Library`
  handle, so the library stays loaded for the process lifetime and loading is attempted once.
  A failure is returned as `MediaError::LibraryUnavailable` and cached too.
- `libmpv_available()` (`lib.rs:38-40`) is a convenience check; the app does not call it.
- App-side: `CINEMA_LIBMPV_PATH` is also stored on `CoreState.engine_library_path` for display
  (`lib.rs:231, 236`; `snapshot.rs:385`).
- Locale requirement: libmpv refuses to initialise unless `LC_NUMERIC` is `C`; the app forces
  `LC_NUMERIC=C` with `libc::setlocale`/`setenv` at process start and again before engine creation
  (`lib.rs:48-56`, `lib.rs:217-222`).

## 5. Native video surface

The video is rendered by mpv into a **native window**, not into the webview. There is no frame
copy or JS decoding path anywhere.

### 5.1 Linux / X11 / XWayland

- `surface.rs` creates an X11 child window: `XOpenDisplay(null)`, then
  `XCreateSimpleWindow(display, parent_xid, 0, 0, 2, 2, …)` (`src-tauri/src/surface.rs:39-62`).
  `XInitThreads` is called first because Xlib is used from mpv's threads (`surface.rs:45-47`).
- `parent_xid` is the X11 window id of the GTK window behind the Tauri window: `gtk_window()` →
  `window()` → `downcast::<gdkx11::X11Window>()` → `xid()` (`surface.rs:128-136`).
- The child window's XID is passed to mpv as `wid` (`MpvConfig.wid`, `lib.rs:170-181`, `197-201`).
- Position and visibility are driven from the frontend: `VideoSlot.svelte` measures its own DOM
  rectangle (CSS pixels) and calls the `set_video_surface(x, y, width, height, visible)` command
  (`src/components/VideoSlot.svelte:11-19`). Rust multiplies by the window scale factor, clamps to
  0..16384 and calls `VideoSurface::set_rect` (`commands.rs:620-633`), which does
  `XMoveResizeWindow` and `XMapRaised` / `XUnmapWindow` (`surface.rs:69-88`). Scale changes are
  tracked via `WindowEvent::ScaleFactorChanged` (`lib.rs:256-264`).
- `visible` is `app.surfaceVisible = view === 'player' && mediaLoaded && engineOk && dialog === 'none'`
  (`src/lib/store.svelte.ts:54`): when a dialog is open the surface is unmapped so the webview
  dialog is not drawn underneath the child window.
- **Wayland:** mpv's `wid` needs an X11 window id. `main.rs:8-16` sets `GDK_BACKEND=x11` when
  `WAYLAND_DISPLAY` and `DISPLAY` are both set and `GDK_BACKEND` is unset, so the Tauri window runs
  on XWayland and `parent_window_id` succeeds. If there is no `DISPLAY` (pure Wayland without
  XWayland), or the user set `GDK_BACKEND` explicitly, the downcast to `X11Window` fails,
  `parent_window_id` returns `None`, `wid` is `None`, and mpv is initialised without an embedded
  window (no video surface). The `surface.rs` doc comment and ADR-0002 explain the trade-off.

### 5.2 Non-Linux

`#[cfg(not(target_os = "linux"))]` compiles a placeholder (`surface.rs:102-123, 138-141`):
`parent_window_id` returns the Tauri window handle (`window.hwnd()`), `init` stores it unchanged,
and `set_rect` is a **no-op**. This code path is unverified in this workspace (see the findings
in the final report: `hwnd()` is not a macOS API, `gtk`/`gdkx11`/`x11-dl` are declared
unconditionally in `src-tauri/Cargo.toml`, and the parent handle is not a child window).

### 5.3 Input on the native surface

When `input_enabled` is true, `install_input_bindings` binds keys/mouse on the mpv window to
`script-message cinema <action>` (`mpv.rs:202-223, 424-433`). mpv delivers these as
`MPV_EVENT_CLIENT_MESSAGE`; the first argument must be `cinema` and the rest become
`EngineEvent::ClientAction` (`mpv.rs:987-1007`). The runtime maps them to intents or UI commands
(`runtime/mod.rs:472-487`): `toggle-play`, `seek-forward/backward` (±5 s), `seek-*-long` (±30 s),
`volume-up/down`, `mute`, `toggle-fullscreen`, `exit-fullscreen`, `reveal`. They go through the same
authority path as UI controls, so a guest's surface keys cannot bypass control mode.

## 6. Sources: local files, direct URL, HLS, DASH

### 6.1 Classification (`source.rs:67-91`)

- `http://` / `https://` → validated with `validate_media_url(..., UrlPolicy::LocalUser)`. Kind is
  chosen from the URL path: `.m3u8` / `.m3u` → `Hls`; `.mpd` → `Dash`; otherwise `DirectUrl`
  (`source.rs:55-63`).
- Anything containing `://`, or starting with `file:`, `rtsp:`, `rtmp:`, `smb:` is rejected.
- Otherwise it must be an **absolute** path to an existing regular file → `LocalFile`.

### 6.2 Probing (`source.rs:299-425`)

`probe_url(url)` = `probe_url_with_policy(url, UrlPolicy::LocalUser)` (the only caller-facing entry
point). The reqwest client is built per probe with a 10 s timeout, 6 s connect timeout, capped
redirects (5) that are re-validated against the same policy, and a fixed user-agent
(`source.rs:263-280`). Steps:

1. `HEAD`; on any failure a ranged `GET Range: bytes=0-1023`. Collects status, `Accept-Ranges`,
   `Content-Type`, `Content-Length`, and the final (redacted) URL. `accepts_ranges` is true if the
   header says `bytes` or the ranged GET returned `206` (`source.rs:318-369`).
2. If the kind is HLS or the content type contains `mpegurl`: fetch the playlist (≤ 2 MiB,
   `MAX_PLAYLIST_BYTES`), parse a master playlist into variants (bandwidth, resolution, codecs,
   sorted ascending; `source.rs:113-147`) or treat it as a media playlist. A media playlist is
   **live** when it has neither `#EXT-X-ENDLIST` nor `#EXT-X-PLAYLIST-TYPE:VOD`
   (`source.rs:150-152`); a master playlist is live only if it yields no variants and is live by
   the same rule. `seekable = !is_live` (`source.rs:375-394`).
3. If the kind is DASH or the content type contains `dash+xml`: fetch the MPD (≤ 2 MiB), scan
   `<MPD …>` and `<Representation …>` tags for `type="dynamic"` (live), `mediaPresentationDuration`
   and representations (`source.rs:210-238, 395-413`). `seekable = !is_dynamic`.
4. Direct URL: `seekable = accepts_ranges`, `is_live = false` (`source.rs:414-418`).

The result is `ProbeReport` (`source.rs:244-259`: reachable, status, content type, range support,
seekable, is_live, kind, hls_variants, dash, content_length, redacted final URL, error).

### 6.3 App pipeline (`src-tauri/src/runtime/media.rs`)

1. `open_sources` / `open_url` / drag-drop / CLI args / playlist URL → `RuntimeEvent::OpenSources`
   (`commands.rs:24-51`, `lib.rs:269-291`).
2. `open_sources_async` (`runtime/media.rs:71-106`): classifies each source (≤ 300); local files
   are taken as-is; URLs are probed off the runtime thread; UI-facing display strings use
   `redact_url`. Results come back as `RuntimeEvent::Probed`.
3. `handle_probed` (`media.rs:131-179`): builds the playlist (in a network session only the first
   item is kept), then `load_probed`.
4. `load_probed` (`media.rs:182-260`): computes `seekable`, `is_live`, HLS variants; looks up resume
   history for solo/manual; builds a `LoadRequest { url, start_ms, pause_at_start, kind,
   hls_bitrate: None }`; calls `engine.load(req)` and applies volume/mute/speed/delays/subtitle
   visibility. **Live sources are always loaded paused** (`pause_at_start = … || is_live`, line 207).
5. On `EngineEvent::Loaded` (or the tick fallback at `runtime/mod.rs:127-130`), `finalize_loaded`
   (`media.rs:263-398`) builds the `MediaDescriptor` from `engine.descriptor()`, adds duration,
   resolution, audio info, the sampled fingerprint for local files, and optionally starts a
   background full hash; adds external subtitles; restores track/subtitle preferences; then, in
   Host mode, publishes the media to the session (`authority.set_media`) or, in Guest mode,
   reports the guest's own local media (`report_local_media`, `media.rs:428-448`).

### 6.4 HLS quality and live streams

- HLS variants are listed from the probe (`ProbeReport.hls_variants`) and shown in the UI. Changing
  quality calls `player_control("hls_bitrate", text)` → `PlayerControl::SetHlsBitrate`
  (`commands.rs:85`, `runtime/intents.rs:403-426`), which only applies for an HLS source with
  variants; the value `"auto"` or empty resets to auto. It calls `engine.set_hls_bitrate(value)` →
  mpv property `hls-bitrate` (`mpv.rs:709-712`). The value is stored in `LoadedMedia.hls_bitrate`
  for display; a changed bitrate is not re-applied on reload (the load request always uses `None`).
- DASH: no manual quality selection; libmpv/FFmpeg picks automatically.
- **Live sources are excluded from sync.** `is_live` comes from the probe (HLS live, DASH dynamic).
  For live sources: start position is ignored, playback starts paused, resume history is not read
  or written, seeking is blocked in the local UI (`runtime/intents.rs:72-78`), the guest never
  reports local media (`media.rs:437`), the host cannot satisfy a non-`Hold` prepare barrier for
  live/absent media (`runtime/host.rs:992-998`), the guest answers `NOT_READY` with
  `live_source_not_supported` (`runtime/guest.rs:698-701`), and manual sync refuses live sources
  (`runtime/manual.rs:48-50, 95-97`).

## 7. Hardware acceleration and fallback

- Default request: `hwdec=auto-safe` (`MpvConfig::default`, `mpv.rs:188`). The app sets it from
  `Preferences.hwdec` (`true` → `auto-safe`, `false` → `no`; `lib.rs:199`) and allows the env
  override `CINEMA_MPV_HWDEC` (`lib.rs:212-216`). Toggling the pref in Settings writes the mpv
  property `hwdec` directly (`commands.rs:482-487`).
- Detection: libmpv is asked for `warn`-level log messages (`mpv.rs:392-396`). A log line is treated
  as a hardware-decoding failure when it names a hardware decoder (hardware decod, hwdec, vaapi,
  nvdec, cuda, vdpau, videotoolbox, d3d11va, dxva) **and** a failure word (fail, error, not
  supported, unavailable, could not, cannot) (`mpv.rs:1015-1027`). `MPV_EVENT_END_FILE` with
  reason `ERROR` also calls the fallback (`mpv.rs:913-925`).
- Fallback (`maybe_hwdec_fallback`, `mpv.rs:1031-1087`): runs at most once per load
  (`hwdec_fallback_used` is reset in `load()`, `mpv.rs:511`). It sets `hwdec=no`, records the last
  known position and pause state, rewrites the current `LoadRequest` to start at that position
  (keeping `pause_at_start` and `hls_bitrate`), emits `EngineEvent::HwdecFallback { from }` and
  `PhaseChanged(Loading)`, and re-issues `loadfile`. In the runtime this becomes a warning notice
  (`runtime/mod.rs:342-345`); diagnostics report `hwdec_failed` / `hwdec_current`
  (`runtime/diag.rs:164-170, 215-218`).
- **Gap:** after a fallback the engine's internal `hwdec_requested` stays `"no"` for the lifetime
  of the engine (only `configure()` writes it, `mpv.rs:317`), while the Settings toggle writes the
  mpv property directly without updating that field (`commands.rs:485-487`). Re-enabling hardware
  decoding in Settings therefore re-enables it in mpv but disables the engine's own failure
  detection/fallback bookkeeping (`mpv.rs:973-974, 1035-1038`) and leaves `PlayerStatus.hwdec_requested`
  stale.

## 8. Fingerprinting and hashing (`fingerprint.rs`)

- **Sampled fingerprint** `sampled_fingerprint(path)` (`fingerprint.rs:35-71`): BLAKE3 over a
  domain tag `"baham-bin-sample1\0"`, the file size, and either the whole file (if ≤ 1 MiB = 16 ×
  64 KiB) or 16 evenly spaced 64 KiB windows, each preceded by its byte offset. Output
  `sample1:<hex>`. Fast "same file" check; different encodes produce different fingerprints.
- **Full hash** `full_hash_file(path)` (`fingerprint.rs:17-29`): streaming BLAKE3 over the whole
  file in 4 MiB chunks, constant memory, output `blake3:<hex>`. Run in `spawn_blocking` after load
  when `Preferences.auto_hash` is true (`runtime/media.rs:315-317, 362-372`), reported back as
  `RuntimeEvent::HashDone` (`state.rs:36`) and merged into the descriptor (`media.rs:400-425`),
  which in Host mode triggers a media metadata update/broadcast.
- `enrich_descriptor()` (`fingerprint.rs:74-84`) exists and is unit-tested but is not called by the
  app (the runtime fills the descriptor itself in `finalize_loaded`).
- **External subtitles** `find_external_subtitles(video_path)` (`fingerprint.rs:87-104`): files in
  the video's directory whose name starts with the video stem followed by `.` and whose extension
  is one of `srt/ass/ssa/vtt/sub`. Up to 8 are added with `add_subtitle(path, false)` after load
  (`runtime/media.rs:336-345`); mpv also has `sub-auto=fuzzy` (`mpv.rs:343`).
- The `MediaDescriptor` (`crates/cinema-core/src/media.rs:37-55`) carries the fingerprint and hash
  for media matching; it never carries the file path or URL.

## 9. Buffering and cache management

- mpv side (`mpv.rs:335-347`): `cache=yes`, `cache-secs=30` (initial), `demuxer-max-bytes=128 MiB`,
  `demuxer-max-back-bytes=32 MiB`, `cache-pause=yes`, `cache-pause-wait=1.0`, `network-timeout=15`.
  The initial values come from `MpvConfig` (`mpv.rs:191-193`) and are not varied by the runtime.
- `BufferManager` (`buffer.rs`) is pure: `BufferConfig` defaults are `low_water_ms=6000`,
  `critical_water_ms=2000`, `resume_water_ms=2500`, `min_cache_secs=15`, `max_cache_secs=90`,
  `network_max_bytes=64 MiB`, `local_max_bytes=128 MiB` (`buffer.rs:5-33`).
  `update(BufferSample)` (`buffer.rs:100-177`) maintains an EWMA of `demuxer-cache-duration` and
  its slope and returns `BufferDecision { hint: Healthy|Low|Critical, predicted_stall,
  recommended_cache_secs, suggest_quality_downshift, ready_to_resume }`.
  If the engine reports no cache duration, it returns `Healthy` with no recommendations.
- Runtime (`runtime/mod.rs:132-155`): each tick builds `BufferSample { now_ms, buffered_ms:
  cache_duration_ms, buffering_percent, network, playing, stalled }`, stores the hint and
  `predicted_stall` in `CoreState` (shown in `PlayerUi`/diagnostics), and when
  `recommended_cache_secs` is `Some` sets the mpv property `cache-secs` through
  `set_property_string`.
- **Not wired:** `suggest_quality_downshift`, `ready_to_resume` and `max_bytes_for()` are computed
  but not consumed by the runtime, and `demuxer-max-bytes` is not changed for network vs local
  sources.

## 10. Adding a new backend (the interface a backend must satisfy)

Because no trait exists, the contract is defined by what `src-tauri` calls on `MpvEngine` and by
`EngineEvent`/`PlayerStatus`. A new backend (e.g. a GStreamer or web-`<video>` engine) must:

### 10.1 Provide the same construction and control surface

Construction: `create(events) -> Result<Self, MediaError>`, `configure(&config)`,
`initialize()`, `install_input_bindings(enabled)` — or a single factory like `create_engine`.

| Method (used by) | Semantics required |
|---|---|
| `status() -> PlayerStatus` | Current snapshot; must fill at least `phase`, `loaded`, `loading`, `position_ms`, `duration_ms`, `paused`, `seeking`, `buffering`, `buffering_percent`, `cache_duration_ms`, `seekable`, `speed`, `volume`, `muted`, `network`, `tracks`, `video`, `hwdec_*`, `dropped_frames`, `stream_name` (redacted). Called every tick. |
| `descriptor() -> Option<MediaDescriptor>` | Portable description of the loaded media: title, kind, base name, duration, container, codecs/resolution. Never paths/URLs. |
| `current_request() -> Option<LoadRequest>` | The request currently loaded (used to ignore stale `Loaded` events, `media.rs:271-275`). |
| `load(LoadRequest)` / `stop()` | Load a local path or http(s) URL with optional start position, paused start, HLS bitrate hint. |
| `play()`, `pause()`, `set_paused(bool)` | Transport. |
| `seek_absolute(ms, exact)`, `seek_relative(delta_ms, exact)` | Seeking; `exact` = frame-accurate. |
| `set_speed(rate)` | 0.25–4.0; must keep the `speed` field and `PlayerPhase` in sync. |
| `set_volume(0–100)`, `set_mute(bool)` | Local audio only. |
| `set_audio_track(Option<i64>)`, `set_subtitle_track(Option<i64>)`, `set_subtitles_visible(bool)` | Track ids must match `TrackInfo.id` in `status().tracks`. |
| `add_subtitle(path_or_url, select)`, `add_audio(path_or_url, select)` | External track loading. |
| `set_sub_delay(ms)`, `set_audio_delay(ms)` | Delays in ms. |
| `set_sub_style(font, size, color, border_size, force_style)` | Optional for non-libmpv backends; errors are ignored by callers. |
| `step_frame(dir)`, `set_aspect(Option<&str>)`, `set_zoom("fit"\|"fill"\|"zoom")` | Frame step (pause first is done by the caller), aspect override, zoom mode. |
| `set_hls_bitrate(&str)` | `"auto"`, `"min"`, `"max"` or bits/s for HLS. |
| `set_property_string(name, value)` | At minimum the runtime writes `"cache-secs"` and `"hwdec"` (`runtime/mod.rs:152`, `commands.rs:486`). A new backend should either implement those names or the runtime must be changed to type-safe calls. |
| `show_text(text, ms)`, `show_osd_message(text, ms)` | Countdown/notice text on the video surface. |
| `capture_average_color() -> Option<[u8; 3]>` | Sampled average frame colour for Ambient Mode (called at most every 3.5 s while playing, `runtime/mod.rs:172-183`). |
| `get_property_string`, `hwdec_requested` | Present on `MpvEngine` but unused by `src-tauri`; optional for a new backend. |

### 10.2 Emit `EngineEvent` on the provided channel

`Loaded`, `PhaseChanged`, `StartedFile`, `SeekFinished`, `TracksChanged`, `BufferingStarted`,
`BufferingEnded`, `Eof`, `FileError`, `HwdecFallback`, `ClientAction`. The runtime's `handle_engine_event`
(`runtime/mod.rs:296-358`) is the complete consumer; `ClientAction` strings must come from the
fixed set in `runtime/mod.rs:472-487`.

### 10.3 Concrete steps in this codebase

1. Add `crates/cinema-media/src/<backend>.rs` exporting a struct with the methods above and an
   event sender of type `UnboundedSender<EngineEvent>`. Keep it free of Tauri/networking deps.
2. Introduce the trait (e.g. `pub trait PlayerEngine { … }` with `Send + Sync`) and implement it
   for both `MpvEngine` and the new backend. The trait must include `status`, `descriptor`,
   `current_request`, `load`, `stop`, `play`, `pause`, `seek_absolute`, `set_speed`, `set_volume`,
   `set_mute`, `set_audio_track`, `set_subtitle_track`, `set_subtitles_visible`, `add_subtitle`,
   `set_audio_delay`, `set_sub_delay`, `set_sub_style`, `step_frame`, `set_aspect`, `set_zoom`,
   `set_hls_bitrate`, `set_property_string`, `show_text`, `show_osd_message`,
   `capture_average_color`.
3. Change `Inner.engine` from `Mutex<Option<MpvEngine>>` to a trait object or enum
   (`state.rs:49, 105-108`), update `create_engine` / the setup code in `lib.rs:196-231`, and pick
   the backend at startup (config or env).
4. Map the backend's phases to `PlayerPhase` (Empty, Loading, Ready, Playing, Paused, Seeking,
   Buffering, Ended, Error) and its cache/network info to `PlayerStatus.cache_duration_ms` /
   `network` so `BufferManager` and the sync follower (`LocalPlayback` in `state.rs:436-453`) keep
   working.
5. If the backend draws into the same X11 child window, reuse `VideoSurface` and pass the id as
   `MpvConfig.wid`-style configuration. Do not attempt to render into the webview (see
   `docs/adr/0002-native-video-surface.md`).
6. Validate with `crates/cinema-media/tests/mpv_engine.rs`-style integration tests and re-run the
   `runtime` scenarios for host/guest (`crates/cinema-core/tests/simulation.rs` does not touch the
   engine).

## 11. Known simplifications / gaps in the media layer

- No `PlayerEngine` trait; `src-tauri` depends on `MpvEngine` concretely.
- Non-Linux surface path is a placeholder (see §5.2).
- `hwdec_requested` bookkeeping is stale after a Settings toggle (§7).
- `BufferDecision.suggest_quality_downshift`, `ready_to_resume`, `max_bytes_for` are not consumed (§9).
- HLS bitrate choice is not re-applied when a source is reloaded; DASH has no manual quality.
- `enrich_descriptor`, `MpvEngine::add_audio`, `seek_relative`, `set_paused`, `get_property_string`,
  `hwdec_requested`, `libmpv_available` are not called by the app.
- DASH/HLS parsing is a minimal text scan: it is enough for variant listing, live detection and
  duration, not a general manifest validator.
