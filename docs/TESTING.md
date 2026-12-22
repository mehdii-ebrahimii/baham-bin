# Testing Strategy — Baham Bin

Testing follows the dependency direction: the pure domain (`cinema-core`) carries most of the
logic and is tested deterministically and fast; I/O crates are tested with real loopback
sockets/processes; the app shell is verified by build + type-check + manual/smoke runs.

## 1. Layers

| Layer | What is tested | Where | How to run |
|---|---|---|---|
| Unit (pure) | Protocol validation & serde round-trips, security validators (URL/path/SSRF, rate limiter, token generation), media matching, state machine transitions, clock sync math, drift controller, scheduler, ready barrier, sync engine facade, manual TimeContract (encode/decode, sync code, clock jumps) | `crates/cinema-core/src/**` `#[cfg(test)]`, `crates/cinema-core/tests/simulation.rs` | `cargo test -p cinema-core` |
| Integration (net) | Real Axum server + real WebSocket client over loopback: auth (accept / pending approval / reject / bad token / expired / revoked / kicked), pending connection stays open, heartbeats pre-auth, rate limits, session end, reconnect | `crates/cinema-net/tests/server_client.rs` | `cargo test -p cinema-net` |
| Integration (media) | libmpv adapter against generated local media: create, configure, load events, play/pause, seek, rate, tracks, hwdec status. Requires a libmpv shared library (skips/fails with a clear message when absent) | `crates/cinema-media/tests/mpv_engine.rs` | `source scripts/libmpv-env.sh && cargo test -p cinema-media` |
| Unit (store) | SQLite store: settings, history, playlists, favorites, bookmarks, session records; counts | `crates/cinema-store/src/lib.rs` | `cargo test -p cinema-store` |
| Frontend types | Svelte + TypeScript strict check (0 errors; remaining warnings are a11y/deprecation notices) | `src/**` | `npm run check` |
| Host transfer (core) | Protocol round-trip/validation of `HOST_TRANSFER` (+ `handoff`), `validate_host_transfer_accept`, `commit_transfer_state` freeze (pending command cancelled, epoch+1, paused with `host_transfer`), `restore_after_transfer` (paused at handed position, media re-report, barrier + `SCHEDULE_PLAY` at epoch 2), restore without media | `crates/cinema-core/tests/host_transfer.rs` (6 tests) | `cargo test -p cinema-core --test host_transfer` |
| Chat protocol & authority (core) | `crates/cinema-core/tests/chat.rs` (6 tests): chat broadcast to every participant with the authority-filled identity (wire name/device ignored), chat allowed in `guest_view_only` (non-playback intent), empty/control-only text ignored, `validate()` bounds (1–500 chars; control and bidi control chars rejected), `clean_chat_text` (newline normalisation, tab→space, control/bidi stripping, space/newline collapsing, 500-char cap), per-device rate limit (400 ms min interval; 5 per 5 s window) | `crates/cinema-core/tests/chat.rs` | `cargo test -p cinema-core --test chat` |
| Minimal control bar & unified settings menu (E2E, out-of-tree) | Solo player deck: 7 buttons (back, play, forward, volume, settings, unified watch, fullscreen), centered in the row, no chat/reactions in Solo; settings menu opens with subtitle/audio/speed sections and two listboxes; «تنظیمات پیشرفته» starts collapsed (`aria-expanded=false`, no advanced content) and expands to subtitle delay/size/border/color, audio delay, aspect ratio, zoom, shortcuts and diagnostics links; close button works | `ControlDeck.svelte`, `SettingsMenu.svelte`, `AdvancedSection.svelte`, `store.svelte.ts` | WebKit inspector |
| Unified watch flow: minimal windows + left sidebar (E2E, out-of-tree) | Unified button opens one 3-option modal (host / join / manual); host minimal window has «شروع میزبانی» + «تنظیمات پیشرفته…» (advanced opens the left sidebar `HostSetupPanel` with the dialog closed); default host start → minimal window shows only the `BBINV1…` invite code + copy button + «تأیید» (closes dialog); after it, the unified button opens the left sidebar `TogetherHost` with primary info (status, invite code + copy, participants, end session) and a collapsed «پیشرفته» section (invite management, control mode, Hybrid, …). Manual: default create shows `BBMS1…` code + copy + «تأیید»; advanced opens the full form in the sidebar; re-press opens `ManualPanel` with state/code/cancel and collapsed «پیشرفته» (edit contract, change start time, diagnostics). Stopping the session returns to Solo with no chat button and no sidebars. | `TogetherModal.svelte`, `HostSetupPanel.svelte`, `JoinSetupPanel.svelte`, `TogetherHost.svelte`, `TogetherGuest.svelte`, `ManualPanel.svelte` | WebKit inspector |
| Session chat, reactions & native overlay (E2E, out-of-tree, two instances) | Host (Tailscale bind) + guest (invite code) after approval: chat button appears only in host/guest; `ChatPanel` opens in the right sidebar with the vertical emoji rail (7 reactions) on the chat's left edge; sent message shows as «شما …» in the sender and as «Name text» on the peer; unread badge counts messages arriving while chat is closed. Peer message with chat closed → native overlay window maps over the surface, pixel check (XGetImage) finds the rounded card bottom-right and it hides after ~4 s; opening chat clears the badge; reaction click → overlay shows colour-emoji pixel cluster top-right (name + emoji, no background) and hides after ~3 s; leaving/stopping the session closes chat and removes the button/overlay. Windowed: overlay geometry equals the surface rect (`xwininfo` child `1280x711+320+243`); fullscreen with deck hidden: overlay `1920x1200+0+0`, reaction pixels top-right, popup bottom-right; empty XFixes input shape (`XShapeGetRectangles(ShapeInput)` = 0 rects) so pointer events land on the window below. Unit/pixel tooling lives outside the repo. | `ChatPanel.svelte`, `overlay.rs`, `commands.rs`, `store.svelte.ts`, `runtime/host.rs`, `runtime/guest.rs` | WebKit inspector (`__TAURI_INTERNALS__.invoke('overlay_*')`), `xwininfo`, `XGetImage`, `XShapeGetRectangles` |
| Bind selection & Tailscale parsing | `choose_bind` (unit tests in `src-tauri/src/runtime/host.rs::bind_tests`): Auto prefers Tailscale only while the backend reports `Running` with a valid 100.64/10 (or loopback) self IP; falls back to private LAN / loopback otherwise; explicit `tailscale` fails when not connected; public/wildcard addresses rejected; explicit 100.64/10 accepted. `cinema-net::tailscale` parses `status --json` shapes, state classification, ping/netcheck output and target validation, and runs a fake CLI binary through the wrapper | `src-tauri/src/runtime/host.rs`, `crates/cinema-net/src/tailscale.rs` | `cargo test -p baham-bin bind_tests && cargo test -p cinema-net tailscale` |
| In-app Tailscale installer (pure) | 9 unit tests in `src-tauri/src/tailscale_install.rs::tests`: os-release parsing (quoted values, Ubuntu/Debian), arch → Debian arch name mapping, version comparison, newest `tailscale` stanza selection from `Packages`, `InRelease` SHA-256 lookup for `Packages.gz`, base-URL + username validators, login URL validation/extraction, ANSI/control stripping of apt output, apt/dpkg line → install percent mapping | `src-tauri/src/tailscale_install.rs` | `cargo test -p baham-bin tailscale_install` |
| In-app installer UI (E2E, out-of-tree script) | Real app instance with `CINEMA_TAILSCALE_BIN=/nonexistent` (home shows «Tailscale نصب نیست» + install button), `BAHAM_TS_REPO_BASE=http://127.0.0.1:8765/ubuntu` pointing at a locally served copy of the signed repo (throttled to observe progress) and a fake `pkexec` printing apt/dpkg-like lines: modal opens, start works, download % advances through intermediate values to 100, install % advances (0→5→8→35→78→92→95→100), Persian step statuses appear, done panel offers login. WebKit inspector driven; not part of `cargo test`. | `tailscale_install.rs`, `TailscaleInstallModal.svelte`, `store.svelte.ts` | script lives outside the repo (session tooling) |
| In-app Tailscale login UI (E2E, out-of-tree script) | Fake `tailscale` CLI printing the auth URL and then reporting Running with a 100.64/10 address: login button from home opens the modal, URL is shown, «باز کردن در مرورگر» / «کپی لینک» / «انصراف از ورود» are present, modal auto-switches to connected and home shows the connected state. | `tailscale_install.rs` (login), `TailscaleInstallModal.svelte` | script lives outside the repo |
| Layout under fractional scaling, subtitles, auto-hide | GNOME fractional scaling (105% on the dev machine: `devicePixelRatio = 1.05`, `innerWidth = 1219` for a 1280-px window, Tauri `scale_factor` = 1.0): windowed 1280×819 → surface child is 1280×709 physical (the whole video stage, CSS 1219×675.1 × 1.05) instead of 1219×675; a 2.39:1 test clip is letterboxed centred (picture rows 86–620 of 709) and its SRT subtitle's white pixels fall at rows ~566–574 — inside the picture, not in the bottom bar. Fullscreen: after playback has been running and the pointer is idle for ~3.2 s the control deck unmounts (`showDeck = controlsVisible || !fullscreen`; `onPlayer` must arm the hide timer only on the transition into `playing`, because `app://player` arrives every ~95 ms) and the surface becomes 1920×1200 — the full screen — with the subtitle inside the picture (rows ~894–934 of the 198–1000 picture). | `VideoSlot.svelte`, `store.svelte.ts`, `commands.rs` (`set_video_surface`), `cinema-media` (`mpv.rs` subtitle options) | WebKit inspector + `xwininfo`/`XGetImage` row analysis |
| Single video window + picture visible | Launch on a Wayland session through XWayland (`DISPLAY=:0`, the app removes `WAYLAND_DISPLAY`/`WAYLAND_SOCKET` for mpv); playing a video, `xwininfo -id <surface child> -tree` lists one child `("mpvk" "mpv")` inside the surface child created by `surface.rs`, that child is `Map State: IsViewable` (not `IsUnMapped`), `wmctrl -l` shows only the application toplevel, and `XGetImage` of the mpv window yields non-black pixels (mean luminance ≈ 125 on a colour test pattern). Also check with an X11 `SubstructureNotify` watcher on the surface window that the parent never emits `MapNotify` after start-up (mpv would mistake it for its own window being mapped and skip `XMapWindow` → black picture). | `src-tauri/src/main.rs` (Wayland env removal), `surface.rs` (map once, park off-parent to hide) | manual / inspector |
| Build | Tauri crate links, frontend bundle builds | — | `npm run build && cargo build -p baham-bin` |
| Manual / smoke | Launch app on X11/XWayland with real libmpv, open a file, run Solo, Manual card, Host + Join on loopback | see §4 | |

## 2. Sync simulation tests (`crates/cinema-core/tests/simulation.rs`)

The sync engine is simulated with virtual clocks: a scripted host authority and one or more
virtual guests with configurable RTT, jitter, asymmetric delay, clock skew, stalls (buffering),
seeks and packet loss/duplication/reordering. Assertions cover:
- clock offset converges and uncertainty shrinks with more samples;
- scheduled Play/Seek executes at the absolute deadline within tolerance under jitter;
- drift inside deadband produces **no** rate change;
- soft corrections never exceed `max_rate_correction` (±3 %);
- hard resync fires only beyond threshold, obeys hysteresis and cooldown;
- no correction commands are emitted while a guest is buffering/seeking/paused;
- ready barrier waits for all guests or times out and proceeds;
- duplicate/stale commands (old epoch/seq/revision or repeated command id) are ignored;
- reconnect yields a snapshot recovery without replaying old events;
- manual contract: sync-code round-trip, absolute deadline under clock jump, missed/late-join.

## 3. Determinism & isolation
- No test touches the network beyond `127.0.0.1`. Bind tests use port 0 (ephemeral). The host
transfer prepare path also binds port 0 on an allowed private address chosen by `choose_bind`.
- Store tests use temporary files or in-memory SQLite.
- Media tests generate a tiny synthetic clip with FFmpeg into a temp dir if available.
- No test requires Tailscale; the Tailscale CLI wrapper is tested with canned JSON / missing binary
  paths (parsing is resilient: non-JSON → `Unknown`, never a crash).

## 4. Smoke test checklist (manual, Linux)
1. `source scripts/libmpv-env.sh` then start `target/debug/baham-bin <video>` (or `npm run tauri dev`).
2. Player view appears with the native surface playing; control deck responds; keyboard shortcuts work.
3. Pause → frame step (`,` / `.`) works; the minimal centered deck auto-hides; the settings menu (subtitles/audio/speed + «تنظیمات پیشرفته») applies tracks, delays, size/border/color, aspect/zoom and rate.
4. Home → «هم‌ترازی دستی» / unified watch button → «سینک دستی (آفلاین)»: minimal window → «ساخت کد سینک» shows
   `BBMS1…` + copy + «تأیید»; re-pressing the unified button opens the left sidebar `ManualPanel` with a collapsed
   «پیشرفته» (full contract/edit start time/diagnostics); create → arm → countdown → runs; import the code in a
   second instance → same start time; edit start time while armed → countdown updated.
5. Host session on loopback: unified watch button → «میزبانی نشست» → «شروع میزبانی» (minimal) or «تنظیمات پیشرفته…» (sidebar form) → invite code + copy + «تأیید»; second instance joins with the invite code (minimal window or advanced sidebar) → approve guest →
   host opens file → guest opens the same file → match status → prepare → countdown → both play;
   host pauses/seeks → guest follows; guest requests pause (shared mode) → host pauses.
   In session: chat button in the deck → right sidebar chat + emoji rail; send text both ways; close chat →
   incoming message shows a bottom-right popup overlay for ~4 s; reaction click → ~30 px colour emoji at the
   top-right of the picture (no background), gone after ~3 s; overlay must not intercept clicks.
6. Kill the network (disconnect) → guest reconnects with backoff and adopts snapshot.
7. Diagnostics view shows live values and export writes a sanitized file.
8. Host transfer: host + approved guest playing → host «انتقال میزبانی» → confirm → guest accepts
   («می‌پذیرم و میزبان می‌شوم») → guest becomes host on a private address with the same session id
   (paused), old host rejoins as calibrated guest, both participants listed, no pending request;
   new host plays → both advance together; new host proposes back and the guest declines → host
   stays host and the session continues. This was exercised end-to-end with two real app
   instances through the WebKit inspector (not part of `cargo test`; the script lives outside the
   repository).

Two instances on one machine: the app is single-instance per D-Bus session, so start the host
normally and the guest under a private bus with its own data dir:
`dbus-run-session -- env XDG_DATA_HOME="$HOME/.local/share/baham-bin/test-guest" target/debug/baham-bin <video>`.

In-app installer (manual): with Tailscale absent (`CINEMA_TAILSCALE_BIN=/nonexistent` makes the app treat it as not installed) click «نصب Tailscale از برنامه» on the home network strip → «شروع نصب Tailscale» → read the GNOME authentication dialog and approve → watch the download % (MB readout) and install % progress → «ورود به حساب Tailscale» → open the URL in the browser (or copy it) and log in → the modal turns to «Tailscale متصل شد». The GNOME-auth + real-apt path from a purged state was reviewed but the automated E2E used a fake `pkexec` and a locally served copy of the signed repository; the equivalent root steps were also run successfully through the CLI script.

Real Tailscale (tailnet) run: `sudo bash scripts/install-tailscale-ubuntu.sh` →
`sudo tailscale up` (browser login) → `tailscale status` shows a `100.x.y.z` address → start a Host
Session with «خودکار» or «Tailscale» (the radio lists `Tailscale — 100.x.y.z` and the MagicDNS
name) → join from a second machine in the same tailnet and repeat items 5–8. If Tailscale is not
installed or not connected, «خودکار» falls back to the private LAN address and the Tailscale
option is disabled («(متصل نیست)»). If a host firewall is active, allow the session port
(default 47821/tcp) on the `tailscale0` interface.

Exercised end-to-end on a real tailnet (2026-12-20, two app instances on one tailnet node): with
«خودکار» the host bound its Tailscale address (`شبکه: Tailscale · 100.x.y.z:47821`), the BBINV1
invite carried the MagicDNS name (which resolved to the 100.x address), the guest joined and
calibrated, and after Host Transfer the new host's pre-started server bound the same Tailscale
address on an ephemeral port (e.g. `:38xxx`); the old host rejoined through the MagicDNS name and
followed the new host's playback. No second tailnet device existed in that tailnet, so both
instances ran on the same node — cross-device WireGuard transport between two machines still
needs a second device joined to the tailnet.

## 5. CI suggestion
```
cargo fmt --check
cargo clippy --workspace --all-targets
cargo test -p cinema-core -p cinema-net -p cinema-store
npm ci && npm run check && npm run build
cargo build -p baham-bin
```
Media tests run on runners with `libmpv2` installed.
