# Baham Bin (هم‌بین) — Private Shared Cinema

**English** · [فارسی](README.fa.md)

A lightweight, fast, cinematic desktop video player with **watch-together sync and no external server**.
Every device runs its own copy of the app; the host runs a tiny WebSocket server **inside the app itself** that is
reachable only over a private path (Tailscale or the local network). No VPS, no database server, no external analytics.

- **Stack:** Tauri 2 · Rust · Svelte 5 · TypeScript · Tailwind v4 · libmpv/FFmpeg · Tokio · Axum WebSocket · SQLite
- **Platforms:** Linux (X11, and Wayland via XWayland), Windows, macOS
- **UI:** Persian / right-to-left, dark and minimal (Vazirmatn font)

## Features

| Area | Summary |
|---|---|
| Playback | Local files (MP4/MKV/AVI/WebM/MOV/MPEG/TS/M4V), file picker, drag & drop, open from the OS, playlist, history & continue watching, bookmarks, favorites; minimal centered control bar and one unified settings menu (subtitles, audio, speed + “Advanced settings”); one unified **Watch together** button for hosting / joining / manual sync with minimal dialogs and “Advanced settings…” in the left sidebar |
| Engine | libmpv with hardware acceleration (`hwdec=auto-safe`) and automatic software fallback, native video surface (frames never go through the WebView) |
| Online | Direct URL, HLS (`.m3u8`) with quality selection, DASH (`.mpd`), range probing; live streams play but are excluded from precise sync |
| Modes | **Solo** (offline) · **Manual sync** (offline, time contract / Sync Card / `BBMS1…` code) · **Host** (embedded server) · **Guest** (join with invite code / Tailscale IP / MagicDNS / LAN + host approval) |
| Sync | Shared 4-timestamp clock (NTP-like), scheduled commands with adaptive lead, ready barrier, predictive timeline, drift correction with ~100 ms deadband, soft correction ≤ ±3 %, hard resync 700–1500 ms with hysteresis and cooldown, disabled while buffering/seeking/paused |
| Resilience | Reconnect with exponential backoff + jitter, snapshot recovery (no replay), duplicate/stale message protection, Strict/Independent buffering, adaptive buffer |
| Social | (host/guest sessions only) minimal plain-text chat in the right sidebar with a vertical emoji/reaction rail beside it, reactions shown at the top-right of the picture with no background, new-message popup at the bottom-right when chat is closed; plus presence, readiness, pause reason + user name, shared bookmarks, intermission, join/leave notices, pause/resume requests |
| Diagnostics | Session Diagnostics panel built only from real data + drift and RTT charts + sanitized export |
| Security | Binds only to allowed IPs (Tailscale / local network / loopback), never to all interfaces; high-entropy invite tokens with expiry, rotation and revocation; guest approval; message size/rate limits; URL validation and SSRF protection; no access to the other device’s files; no shell execution from the network; tokens never written to logs |

## Download & Install (v1.0.0)

Grab the installer for your OS from the **[Releases page](https://github.com/mehdii-ebrahimii/baham-bin/releases/latest)**.

> **Runtime requirement — libmpv.** The app loads libmpv dynamically at runtime and does not bundle it.
> Install it once per platform (see below) before playing videos.

### Linux

Assets: `Baham.Bin_1.0.0_amd64.deb` (Debian/Ubuntu), `Baham.Bin-1.0.0-1.x86_64.rpm` (Fedora/RHEL), `Baham.Bin_1.0.0_amd64.AppImage` (any distro).

```bash
# Ubuntu / Debian
sudo apt install ./Baham.Bin_1.0.0_amd64.deb
sudo apt install libmpv2 ffmpeg        # runtime: libmpv + ffmpeg (on Ubuntu 22.04 use libmpv1)
baham-bin

# Fedora / RHEL
sudo dnf install ./Baham.Bin-1.0.0-1.x86_64.rpm
sudo dnf install mpv-libs ffmpeg

# AppImage (portable)
chmod +x Baham.Bin_1.0.0_amd64.AppImage
sudo apt install libmpv2               # libmpv1 on Ubuntu 22.04; or your distro's libmpv package
./Baham.Bin_1.0.0_amd64.AppImage
```

On Wayland the app runs through XWayland automatically (the native video surface needs X11).
Tailscale is optional: if it is not installed or not connected, the host falls back to the local network / loopback.
On Ubuntu/Debian you can also install Tailscale from inside the app or with `sudo bash scripts/install-tailscale-ubuntu.sh`.

### Windows

Assets: `Baham.Bin_1.0.0_x64-setup.exe` (NSIS installer) and `Baham.Bin_1.0.0_x64_en-US.msi`.

1. Run the installer and open **Baham Bin** (WebView2 is built into Windows 10/11; the installer can fetch it if missing).
2. Install libmpv: download a Windows `mpv` build that ships `libmpv-2.dll` (for example the builds from
   <https://mpv.io/installation/> or <https://sourceforge.net/projects/mpv-player-windows/files/libmpv/>), then either
   - put `libmpv-2.dll` (and its DLL dependencies) **next to `Baham Bin.exe`** in the install folder, or
   - add the folder containing it to your `PATH`.
3. Run the app. You can also set `CINEMA_LIBMPV_PATH=C:\path\to\libmpv-2.dll`.

### macOS

Asset: `Baham.Bin_1.0.0_universal.dmg` (Apple Silicon + Intel).

```bash
brew install mpv                 # provides libmpv (.dylib) for the app
```

1. Open the `.dmg` and drag **Baham Bin** into *Applications*.
2. The build is not signed/notarized, so on first launch right-click the app → **Open** (or run
   `xattr -dr com.apple.quarantine "/Applications/Baham Bin.app"`).
3. Start the app; it finds libmpv in Homebrew’s `/opt/homebrew/lib` or `/usr/local/lib`, or set
   `CINEMA_LIBMPV_PATH` to the full path of `libmpv.2.dylib`.

**Tailscale on macOS:** install the standalone Tailscale app from <https://tailscale.com/download/mac> (sign in from
the menu bar), or via Homebrew:

```bash
brew install tailscale
sudo --preserve-env=HOME brew services start tailscale   # root service for tailscaled
sudo tailscale up                                         # sign in through the link
```

The app looks for the CLI in `PATH` and in `/opt/homebrew/bin`, `/usr/local/bin` and
`/Applications/Tailscale.app/Contents/MacOS/` (Finder launches do not inherit the shell `PATH`). Automatic in-app
Tailscale install/login is Linux-only; on macOS use the app or CLI.

### Tailscale (for remote watch-together)

The watch-together network layer only uses the installed Tailscale CLI in read-only mode (`status --json`, `ip -4`,
`ping`, `netcheck`); it stores no secrets and does not change tailnet settings. If Tailscale is not installed or not
connected, the “Auto” bind mode falls back to the local network / loopback.

**Install from inside the app (Linux):** when Tailscale is missing, the home network strip and the “Host session”
window show an **Install Tailscale from the app** button. The wizard shows package download % (MB of MB) and install %,
verifies the signed Tailscale apt repository (pinned key fingerprint → `gpgv` on `InRelease` → SHA-256 of the package
index → SHA-256 of the `.deb`), installs via `pkexec` with a fixed root script, and then offers **Sign in to Tailscale**
which opens `login.tailscale.com` and switches to “Connected” once you finish in the browser.
The installer uses the official signed Tailscale package repository with a pinned key fingerprint and verified package hashes.

Manual install (alternative):

```bash
sudo bash scripts/install-tailscale-ubuntu.sh   # official Tailscale package + tailscaled service
sudo tailscale up                               # sign in through the link opened in your browser
tailscale status                                # should show this device's 100.x.y.z address
```

## Quick usage

1. Open a local file or a URL from the home page; the player opens with the minimal control bar (prev/next playlist,
   ±5 s, play/pause, volume, settings, unified **Watch together** button, chat in session, fullscreen).
2. **Settings** (sliders icon) opens the unified menu: subtitles on/off + track list + add file, audio track, speed,
   and a collapsible **Advanced settings** section (subtitle delay/size/border/color, audio delay, aspect ratio, zoom,
   ambient, mini player, HLS quality, hwdec info, shortcuts and diagnostics links).
3. **Watch together** (people icon) opens a minimal three-option dialog: **Host session**, **Join session**,
   **Manual sync (offline)**. Each option has a minimal default window with one primary button; **Advanced settings…**
   opens the full form in the left sidebar. After starting/joining, the minimal window shows only the invite/sync code
   with a copy button and a **Confirm** button. Once a session exists, pressing the same button again opens the left
   sidebar with the main info at the top and a collapsed **Advanced** section below.
4. In a host/guest session a **Chat** button appears in the control bar. It opens the chat in the right sidebar with
   the emoji/reaction rail on its left edge. Reactions appear at the top-right of the picture without a background and
   without opening chat; new messages show a small popup at the bottom-right corner for a few seconds when chat is
   closed. Chat is plain text (max 500 characters), rate-limited, never stored or logged, and only available in
   host/guest sessions.

Keyboard: `Space`/`K` play-pause, `←`/`→` ±5 s, `↑`/`↓` volume, `M` mute, `F` fullscreen, `S` subtitles, `A` audio,
`C` chat (in session), `[`/`]` speed, `,`/`.` frame step, `Esc` closes the topmost layer. Full list: settings menu →
“Shortcuts”.

## Build from source

Prerequisites:

- Rust (stable, 1.80 or newer) and Cargo
- Node.js 20+ and npm
- Linux only — Tauri 2 system libraries: `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`,
  `librsvg2-dev`, `build-essential`, plus `patchelf` and `rpm` for bundling

```bash
npm install
npm run build                 # build the UI into dist/
cargo build -p baham-bin      # debug build: target/debug/baham-bin
```

Run (with system libmpv):

```bash
target/debug/baham-bin            # or: target/debug/baham-bin /path/to/movie.mkv
```

Run with a private extracted libmpv (Linux, no sudo):

```bash
bash scripts/fetch-libmpv.sh
source scripts/libmpv-env.sh
target/debug/baham-bin /path/to/movie.mkv
```

Development mode (Vite + Tauri):

```bash
npm run tauri dev
```

Release bundles (installers for the current OS):

```bash
npm run tauri build
```

Direct release binary (no bundling). **Note:** without the `custom-protocol` feature, the `dist/` UI files are not
embedded and the release binary tries to load `http://localhost:1420` (the Vite dev server) and shows
“Could not connect to localhost”:

```bash
npm run build
source scripts/libmpv-env.sh    # Linux only
cargo build -p baham-bin --release --features custom-protocol
target/release/baham-bin
```

Release packages for Linux, Windows and macOS are built and uploaded to GitHub Releases by the workflow in
[.github/workflows/release.yml](.github/workflows/release.yml) when a `v*` tag is pushed.

### Environment variables

| Variable | Purpose |
|---|---|
| `CINEMA_LIBMPV_PATH` | Explicit path to the libmpv shared library |
| `LD_LIBRARY_PATH` | Search path for libmpv dependencies (private extraction mode, Linux) |
| `BAHAM_LOG` | Log filter (e.g. `info,cinema_media=debug`) |
| `CINEMA_MPV_VO` / `CINEMA_MPV_AO` / `CINEMA_MPV_HWDEC` | Override video/audio output and hardware decoding for troubleshooting |

## Tests

```bash
cargo test -p cinema-core -p cinema-net -p cinema-store -p baham-bin
source scripts/libmpv-env.sh && cargo test -p cinema-media   # needs libmpv (+ ffmpeg for generated clips)
npm run check                                               # svelte-check + TypeScript
```

