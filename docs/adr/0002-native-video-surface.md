# ADR-0002: Native video surface (X11 child window, XWayland on Wayland)

- **Status:** Accepted (implemented; Linux/X11 path verified in this workspace, non-Linux path is a
  placeholder)
- **Scope:** `src-tauri/src/surface.rs`, `src-tauri/src/overlay.rs`, `src-tauri/src/main.rs`,
  `src/components/VideoSlot.svelte`, `src-tauri/src/commands.rs` (`set_video_surface`, `overlay_*`)

## Context

libmpv can either open its own window or draw into a window provided through the `wid` option.
The player UI (control deck, panels, dialogs, toasts) is a Tauri webview. We want the video to sit
inside the app window, under/behind the webview's layout, without copying video frames through
JavaScript.

Constraints discovered while building:

- mpv's `wid` takes a **native window handle**. On Linux X11 that is an X window id; on Wayland
  there is no cross-process `wid` for a foreign surface, so an embedded mpv needs X11.
- Webviews (WebKitGTK/WRY) do not expose a stable way to share their rendering surface with a
  foreign C library; the alternative is frame transfer to the webview.
- The control UI must remain usable while video plays, and dialogs must be drawn above the video.

## Decision

1. **On Linux, create an X11 child window inside the GTK toplevel window and give its XID to mpv
   as `wid`.**
   - `parent_window_id()` gets the GTK window behind the Tauri window and downcasts its `GdkWindow`
     to `gdkx11::X11Window` to read the XID (`surface.rs:128-136`).
   - `VideoSurface::init` opens the X display, calls `XInitThreads`, and creates a 2×2 child window
     with `XCreateSimpleWindow(display, parent_xid, …)` (`surface.rs:39-62`).
   - The XID is passed to `MpvConfig.wid` (`lib.rs:170-181, 197-201`) and set as an integer option
     before `mpv_initialize` (`mpv.rs:366-380`).
   - **Coordinates are CSS pixels × the webview's `devicePixelRatio`** (`VideoSlot.svelte` →
     `set_video_surface`). Under fractional desktop scaling (e.g. GNOME 105% with XWayland) Tauri's
     `window.scale_factor()` reports the integer factor (1.0) while the webview really renders at
     `devicePixelRatio = 1.05`; using the Tauri factor made the native surface ~5% too small and
     anchored top-left (black strips on the right/bottom, picture off-centre). The DPR coming from
     the webview is authoritative; the Tauri scale factor is only a fallback when no ratio is sent.
     The CSS-pixel DOM rect of the `VideoSlot` element (`absolute inset-0` of the video stage) is the
     single source of truth for the surface rectangle.
   - **Subtitle placement matches VLC:** mpv is configured with `sub-use-margins=no` and
     `sub-ass-force-margins=no`, so subtitles (plain-text tracks converted to ASS and native ASS
     tracks alike) are drawn inside the picture rectangle at its bottom — not in the black
     letterbox bars that appear above/below a wide film in a taller window.
   - **Wayland is hidden from mpv once GTK is pinned to X11** (`main.rs`). mpv's
     `gpu-context=auto` probe tries `vulkan_wayland` and `wayland_egl` *before* `vulkan_xlib` /
     `x11_egl`, and mpv's Wayland code has no `wid` support — it opens its own toplevel window. A
     Wayland session still exports `WAYLAND_DISPLAY` (and sometimes `WAYLAND_SOCKET`) even when
     the app runs under XWayland, which made mpv render the video into a second, separate window.
     When the app runs on X11, `main()` removes `WAYLAND_DISPLAY` and `WAYLAND_SOCKET` from the
     process environment before starting the runtime; mpv's probe skips Wayland (it requires those
     variables when probing) and selects an X11 context that embeds into our child window.
     Verified: the surface XID now contains mpv's render window (`("mpvk" "mpv")`) and `wmctrl -l`
     lists only the application window — there is no separate video window.
   - **The surface child window is mapped once at start-up and never unmapped** (`surface.rs`).
     mpv's embedded X11 VO (`wid`) also selects `StructureNotify` on the *parent* window and
     treats any `MapNotify` it receives as "my own render window became mapped" (it does not
     check which window the event belongs to). If the parent is mapped or re-mapped while the VO
     is being created, mpv thinks its child window is already mapped, skips its own
     `XMapWindow`, and the picture area stays black (the window is `IsUnMapped`, XGetImage fails
     with BadMatch). That is exactly what happened when the frontend first reported the surface
     as visible only after `mediaLoaded`. Hiding the surface (dialogs, panels, leaving the
     player) is therefore done by parking the child window outside the parent's bounds — a
     child is clipped by its parent, so it is invisible — while keeping it mapped and at the
     same size. Verified with an X11 event watcher: the parent produces no `MapNotify` after
     start-up, mpv's own window receives its `MapNotify`, is `IsViewable`, and `XGetImage` of it
     shows the decoded video (mean luminance ≈ 125 instead of 0).
2. **On Wayland sessions, run the app through XWayland.** `main.rs:8-16` sets `GDK_BACKEND=x11`
   when `WAYLAND_DISPLAY` and `DISPLAY` are both set and the user did not choose a backend. GTK
   then creates an X11 (XWayland) window, `parent_window_id` succeeds, and the child window works
   exactly as on native X11.
3. **Position and visibility follow a DOM placeholder.** `VideoSlot.svelte` is an empty
   `absolute inset-0` div in the video stage; a `ResizeObserver`, a window `resize` listener and a
   500 ms interval report its `getBoundingClientRect()` and a `visible` flag to the
   `set_video_surface` command (`VideoSlot.svelte:11-38`). The command multiplies the CSS-pixel
   rect by the window scale factor, clamps it to 0..16384 and calls `VideoSurface::set_rect`
   (`commands.rs:620-633`), which does `XMoveResizeWindow` and maps/unmaps the child window
   (`surface.rs:69-88`). Scale changes update the stored scale factor (`lib.rs:256-264`).
4. **Hide the surface under dialogs.** `visible` is
   `view === 'player' && mediaLoaded && engineOk && dialog === 'none'`
   (`src/lib/store.svelte.ts:54`). When a dialog opens the child window is unmapped
   (`XUnmapWindow`) and remapped afterwards, so the webview dialog is never drawn underneath it.
5. **Fullscreen notices go to mpv's OSD.** When fullscreen, the native surface covers the webview,
   so notices are mirrored as mpv `show-text` OSD lines (`state.rs:83-103`, `runtime/mod.rs:186-194`).
6. **Non-Linux** (Windows/macOS): `surface.rs:102-123, 138-141` is a stub that stores the Tauri
   window handle and ignores `set_rect`.
7. **Transient overlay above the surface (`overlay.rs`).** The webview cannot draw over the
   embedded child window and mpv's `osd-overlay` renders colour emoji as monochrome glyphs, so
   reactions (top-right of the picture) and chat popups (bottom-right) are drawn by a separate
   GTK3 window created from Tauri's setup on the GTK main thread:
   - undecorated, non-focusable, skip taskbar/pager, **override-redirect** (`gdk_window_set_override_redirect`)
     so the window manager cannot move/clamp it — the earlier managed `Utility` window was placed at
     `y=+40` (below the GNOME top bar) in fullscreen even though `(0,0)` was requested; as an
     unmanaged window it is raised on each tick to stay above the app;
   - RGBA visual, transparent CSS; children are `GtkOverlay` layers with a base child (`add` +
     `add_overlay`);
   - pointer-transparent: an empty XFixes `ShapeInput` region applied via `x11-dl`'s `xfixes` module
     once the X window is viewable (GTK's own input shape was not honoured); clicks land on the
     window below;
   - geometry = `VideoSurface::visible_rect()` (only while the surface is visible/mapped) plus an
     `XTranslateCoordinates` of the webview's XID to root; the window is hidden when there are no
     items or the surface is hidden (dialogs, leaving player);
   - commands arrive through an `mpsc` channel drained by `glib::timeout_add_local` (33 ms tick), which
     also handles fades/expiry (reaction 3 s, popup 4 s, ≤ 4 reactions).
   - Reaction labels use Pango markup (`Vazirmatn 8.5` name + `Noto Color Emoji 22` emoji, name
     escaped with `glib::markup_escape_text`); the popup card is a `GtkBox` with CSS classes
     (`set_text`, word wrap, 2 lines, ellipsize).
   - On non-Linux the `OverlayManager` is a no-op handle.

## Consequences

**Positive**

- No frame pixels cross into the webview or JavaScript: mpv renders straight to the X11 window with
  its normal `vo` (hardware or software), including hardware decoding, subtitle rendering and OSD.
- The webview only runs the Svelte control UI, so UI load does not depend on video resolution and
  CPU stays with the native decoder.
- The UI layout stays declarative: moving/resizing the DOM placeholder moves the video.
- Video is drawn inside the application window's own X11 tree (mpv's render window is a child of
  the surface child); the window switcher / Activities overview shows one application window.
- Dialogs/panels remain ordinary webview elements above the video because the surface is unmapped
  while a dialog is open.

**Negative / costs**

- **X11 only on Linux.** Pure Wayland without XWayland (`WAITLAND_DISPLAY` set, `DISPLAY` unset)
  or a user-set `GDK_BACKEND=wayland` makes `parent_window_id` return `None`; the app still runs
  but mpv has no embedded window.
- The video is a separate X window: it stacks above webview content in its rectangle, so any
  webview element that must appear over the video (dialogs, toasts in fullscreen) requires either
  unmapping the surface (dialogs), mirroring to mpv OSD (fullscreen notices) or — for colour emoji
  and rich text — the native `overlay.rs` window. Drag/drop onto the video area is handled by the
  window's global drag-drop event, not by DOM events.
- The overlay is a second X top-level window (override-redirect): it depends on the app staying a
  single visible window on X11/XWayland; on Wayland-native (no XWayland) there is neither a surface
  nor an overlay. It is raised on every tick while visible and never takes focus or input.
- Window-relative coordinates: the child window is positioned in the toplevel window's coordinate
  space, which matches the webview's client area; this relies on the webview filling the toplevel
  (true in the current single-window layout).
- Unverified on Windows/macOS; the stub passes the toplevel handle as `wid` (not a child window),
  does not resize/hide it, and `window.hwnd()` is a Windows-only API used under
  `cfg(not(target_os = "linux"))` (`surface.rs:138-141`). The Linux-only crates are also declared
  unconditionally (`src-tauri/Cargo.toml`).
- `set_video_surface` is an additional IPC command the trusted webview controls.

## Alternatives considered

| Alternative | Why not chosen |
|---|---|
| **Render decoded frames into the webview** (e.g. a `<canvas>`/WebGL surface fed from Rust) | Every frame would be copied and converted across the IPC/bridge or a shared buffer, then uploaded to the GPU by the webview. That costs CPU and memory bandwidth proportional to resolution × frame rate, adds latency, and duplicates decode→scale→present work. Sync correction needs frame-accurate seeks, which is exactly what mpv already does well natively. |
| **WebCodecs / MSE in the webview** | Not available uniformly across Tauri webviews (WebKitGTK in particular), codec/container coverage is far below FFmpeg (MKV, HEVC, many audio formats, embedded subtitle styling), and HLS/DASH would need JS players. |
| **Let mpv create its own window (`force-window=yes`, no `wid`)** | Separate top-level window breaks "video inside the app"; no layout, no shared window state, awkward fullscreen and taskbar behaviour. |
| **GTK native widgets instead of a webview** | Would remove the webview but loses the Svelte UI approach and the IPC model; not worth the rewrite. |
| **Wayland-native subsurface / DMA-BUF** | No portable `wid` equivalent for libmpv; would need a custom Wayland compositor integration. XWayland provides the needed X11 window with acceptable overhead. |
| **Spawn `mpv` binary and track geometry via IPC** | Adds a second process and window-management race; the child-window approach is simpler and keeps one window. |
