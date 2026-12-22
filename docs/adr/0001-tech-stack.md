# ADR-0001: Tech stack — Tauri 2, Rust workspace, Svelte 5, Tailwind v4, libmpv

- **Status:** Accepted (implemented)
- **Scope:** the whole application

## Context

Baham Bin is a private, serverless, watch-together desktop video player. It needs:

- a real native video pipeline (demux, decode, hardware acceleration with software fallback,
  HLS/DASH) that stays smooth at high resolutions — the sync logic only matters if playback is
  good;
- a modern, RTL, dark UI for a control deck, panels, dialogs and diagnostics;
- a background runtime that does precise timing (monotonic clocks, scheduled commands at absolute
  deadlines, drift correction) and networking (an embedded WebSocket server/client, a Tailscale
  CLI wrapper);
- no external server, no database server, and a small resource footprint.

## Decision

1. **Shell: Tauri 2** (`src-tauri/Cargo.toml:20`, `src-tauri/tauri.conf.json`). The Rust process
   owns the window, the runtime, the database and the networking; the webview renders UI only.
2. **Backend: one Rust workspace** with four domain crates plus the Tauri app:
   `cinema-core` (pure logic), `cinema-media` (engine adapter, sources, hashing, buffer),
   `cinema-net` (server, client, Tailscale, LAN), `cinema-store` (SQLite), `src-tauri` (shell)
   (`Cargo.toml:1-9`, `src-tauri/Cargo.toml:12-16`).
3. **Media: libmpv loaded dynamically** with `libloading` (`crates/cinema-media/src/mpv_sys.rs:1-5`,
   `libloading = "0.8"` in `crates/cinema-media/Cargo.toml`). No mpv headers or link-time
   dependency; the app starts without libmpv and reports a clear error
   (`src-tauri/src/lib.rs:223-231`, `state.rs:456-463`). Media is rendered into a native window
   (see ADR-0002).
4. **Frontend: Svelte 5 (runes) + TypeScript + Vite + Tailwind CSS v4** via `@tailwindcss/vite`
   (`package.json:17-31`, `vite.config.ts:4-7`, `svelte.config.js`). No UI framework beyond Svelte
   and `lucide-svelte` icons; the font is the bundled Vazirmatn variable font.
5. **Supporting libraries chosen for the same "no server, one process" goal:**
   - `axum` 0.8 (`ws` feature) and `tokio-tungstenite` 0.28 for the embedded server/client
     (`crates/cinema-net/Cargo.toml`);
   - `reqwest` with `rustls-tls` for URL probing (`crates/cinema-media/Cargo.toml`) — pure-Rust TLS,
     no OpenSSL system dependency;
   - `rusqlite` with `bundled` SQLite (`crates/cinema-store/Cargo.toml`);
   - `blake3` for hashing/fingerprints and checksums;
   - `tokio` for the runtime loop; `serde`/`serde_json` for the protocol and IPC types.
6. **Tauri plugins limited to what the UI uses**: dialog, clipboard manager, single instance
   (`src-tauri/Cargo.toml:21-23`, `src-tauri/src/lib.rs:68-78`); capabilities grant no shell, HTTP
   or filesystem plugin (`src-tauri/capabilities/default.json`).

## Consequences

**Positive**

- Video is decoded by FFmpeg through libmpv in native code; the webview never touches frames, so UI
  complexity and JS cost do not grow with video resolution.
- The domain logic (`cinema-core`) is UI-free and network-free and is unit-testable with virtual
  clocks (`crates/cinema-core/tests/simulation.rs`); the UI and engine are replaceable parts around
  it.
- One binary per device, no server, no runtime dependency other than the system libmpv shared
  library.
- Builds do not require mpv headers; `CINEMA_LIBMPV_PATH` allows custom installs
  (`mpv_sys.rs:151-177`).

**Negative / costs**

- libmpv is an **in-process, dynamically loaded C library**: a missing library leaves the app
  without video (degraded but functional), and decode work is not sandboxed.
- The Tauri webview differs per OS (WebKitGTK on Linux, WebView2 on Windows, WKWebView on macOS);
  the native-surface code is exercised on Linux/X11 only, and the non-Linux path is a placeholder
  (`src-tauri/src/surface.rs:102-141`).
- `gtk`, `gdkx11` and `x11-dl` are listed unconditionally in `src-tauri/Cargo.toml` even though
  they are only used on Linux (`surface.rs:11, 128`); a non-Linux build needs them target-gated.
- libmpv requires `LC_NUMERIC=C`; the app forces it explicitly because GTK resets the locale
  (`src-tauri/src/lib.rs:48-56, 217-222`).
- The frontend is split from the runtime by an IPC boundary (commands + events), so every UI state
  is a serialized snapshot (`runtime/snapshot.rs`).

## Alternatives considered

| Alternative | Why not chosen |
|---|---|
| **Electron + HTML5 `<video>` / WebCodecs** | Decoding in the webview means limited codec/container support (MKV, HEVC, DASH, subtitle rendering), CPU-heavy frame paths and no hardware-decode guarantee. Heavier runtime. |
| **Native toolkit (Qt/GTK) UI** | Fastest video integration but much more UI work for the same look, weaker web-style layout for the RTL control deck, and no clean separation of a web UI. |
| **mpv spawned as an external process with JSON IPC** | Keeps mpv's own window management, adds process/IPC lifecycle, harder to embed the video inside the app window and to bind keys to app intents, and depends on a full `mpv` binary instead of `libmpv`. |
| **GStreamer / VLC (libVLC)** | GStreamer needs plugin sets per platform and is verbose for HLS/DASH/subtitle styling; libVLC has weaker fine-grained property/track control than libmpv. |
| **A hosted sync backend (accounts + WebSocket server)** | Contradicts the product constraint: private, serverless, no external accounts or relays. |
| **Tauri 1** | Tauri 2 is the supported line, has the capabilities/permission model used for the minimal IPC surface, and current plugin versions (`@tauri-apps/api ^2`, `tauri-plugin-* "2"`). |
