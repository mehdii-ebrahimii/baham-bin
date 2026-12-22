# Implementation Roadmap & Status — Baham Bin

Status legend: ✅ implemented and covered by code/tests · 🟡 implemented with a documented
limitation · ⬜ not implemented (planned).

## Phase 0 — Feasibility (Tauri + libmpv)
- ✅ Tauri 2 shell builds; libmpv loaded dynamically at runtime (no link-time dependency).
- ✅ Native video surface via X11 `wid` (XWayland on Wayland) reports a real widow id and mpv
  renders into it.
- ✅ HW acceleration request (`hwdec=auto-safe`) with automatic software fallback and status
  reporting.
- 🟡 Windows/macOS surface code paths exist but were not exercised in this environment.

## Phase 1 — Player core
- ✅ Local file opening (picker, drag & drop, CLI / OS open, single instance), formats via FFmpeg.
- ✅ Playlist (queue + saved playlists), history/resume, favorites, bookmarks, metadata.
- ✅ URL playback: direct, HLS, DASH; classification, range probe; live detection.
- ✅ Playback controls: play/pause, seek, frame step, rate, volume, tracks, subtitles, style,
  delays, aspect, zoom, HLS quality, ambient mode, mini-player, fullscreen.
- ✅ Adaptive buffer manager (cache-secs hints from measured buffer/network).

## Phase 2 — Offline Manual Time Sync
- ✅ TimeContract, Sync Card, self-contained `BBMS1` Sync Code (copy/paste/import).
- ✅ Start time editing, Clock Manager (wall/UTC/monotonic, stable wall), absolute deadline,
  system clock jump handling, preload + arm, cinematic countdown, late join, resume.
- ✅ Offline follower with the same soft/hard drift correction.

## Phase 3 — Host session & embedded server
- ✅ Axum WebSocket server bound only to allowed IP literals; Tailscale/LAN/loopback selection.
- ✅ Invite tokens (high entropy, TTL, rotation, revocation), pending approval, reject, kick.
- ✅ Control modes, buffering policies, grant control, media match confirmation, session records.
- ✅ Full protocol with validation, limits, rate limiting, heartbeat, replay/dedup protection.

## Phase 4 — Guest session
- ✅ Join by invite code/text or manual fields; MagicDNS / Tailscale IP / LAN.
- ✅ Clock calibration bursts, readiness reporting, preparation, countdown, follower with
  predictive drift correction; reconnect (backoff + jitter) and snapshot recovery.
- ✅ Media matching on the guest (hash/fingerprint/duration/metadata; warnings only).
- ✅ Hybrid Sync: capture the live session as a manual TimeContract and continue offline.

## Phase 5 — Social & UX polish
- ✅ Presence, ready state, pause reason/name, reactions, shared bookmarks (bookmark messages),
  intermission (message + UI), join/leave notices, request pause/resume.
- ✅ Home (Open file, Open URL, Continue Watching, Manual Sync, Host Session, Join Session,
  Recent Media, Settings), collapsible Watch Together panel, Cinema Mode (auto-hide),
  Ambient Mode, keyboard shortcuts, accessibility pass, RTL Persian UI.
- ✅ Session Diagnostics panel with real values, drift/RTT charts and sanitized export.

## Phase 6 — Hardening
- ✅ Sanitized diagnostics, no tokens in logs, minimal Tauri capabilities, CSP.
- ✅ URL/redirect/SSRF validation, local path validation, never opening peer paths/URLs.
- 🟡 TLS: embedded server is `ws://` only; tailnet traffic is encrypted by WireGuard; LAN mode
  is opt-in and protected by invite token + approval. Native TLS on LAN is a future item.

## Phase 7 — Packaging & platform
- 🟡 `cargo tauri build` configuration and icons are in place; signed installers/auto-update not
  produced in this workspace.
- 🟡 Cross-platform verification (Windows/macOS) pending a runner with those toolchains.
- ✅ **Host Transfer** (advanced): two-party authority hand-off (`HOST_TRANSFER` propose → accept →
  commit / abort) with a new epoch, frozen old authority, migration token window and automatic
  rejoin of the old host and guests to the new host's embedded server (PROTOCOL.md §5.12, ADR 0005,
  `crates/cinema-core/tests/host_transfer.rs`). Hybrid Sync remains the fallback when the host
  leaves without transferring.
