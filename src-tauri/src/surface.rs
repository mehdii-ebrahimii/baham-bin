//! Native video surface.
//!
//! On Linux/X11 (and XWayland), libmpv is embedded into an X11 child window that sits inside
//! the Tauri window. The frontend reports where the video "slot" is (in CSS pixels); the
//! backend moves/resizes this child window to that rectangle. The webview stays visible
//! everywhere else (the control deck, panels, dialogs).
//!
//! On Windows/macOS the native window handle of the Tauri window is passed to mpv directly.
//! See docs/adr/0002-native-video-surface.md for trade-offs and the Wayland story.

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::Mutex;

    use x11_dl::xlib::{Display, Window, Xlib};

    /// Hidden surfaces are parked this many pixels outside the parent's origin (negative), so
    /// the parent clips them completely while the window stays mapped.
    const PARK_OFFSET: i32 = -8;

    pub struct SurfaceState {
        xlib: Xlib,
        display: *mut Display,
        window: Window,
        mapped: bool,
        rect: (i32, i32, u32, u32),
        visible: bool,
    }

    // Xlib is used with XInitThreads() and every access is serialised by the outer mutex.
    unsafe impl Send for SurfaceState {}

    pub struct VideoSurface {
        pub inner: Mutex<Option<SurfaceState>>,
    }

    impl VideoSurface {
        pub fn new() -> Self {
            Self { inner: Mutex::new(None) }
        }

        /// Create the child window inside `parent_xid` and return its XID (for mpv `wid`).
        pub fn init(&self, parent_xid: u64) -> Result<u64, String> {
            let mut guard = self.inner.lock().unwrap();
            if let Some(s) = guard.as_ref() {
                return Ok(s.window);
            }
            let xlib = Xlib::open().map_err(|e| format!("cannot load libX11: {e}"))?;
            unsafe {
                // Allow Xlib calls from the mpv event/UI threads.
                let _ = (xlib.XInitThreads)();
                let display = (xlib.XOpenDisplay)(std::ptr::null());
                if display.is_null() {
                    return Err("cannot open X display".into());
                }
                // Parked left of / above the parent's origin: clipped by the parent, so invisible.
                let win = (xlib.XCreateSimpleWindow)(
                    display,
                    parent_xid as Window,
                    PARK_OFFSET,
                    PARK_OFFSET,
                    2,
                    2,
                    0,
                    0,
                    0,
                );
                if win == 0 {
                    (xlib.XCloseDisplay)(display);
                    return Err("XCreateSimpleWindow failed".into());
                }
                let _ = (xlib.XSetWindowBackground)(display, win, 0);
                // Map exactly once, here at start-up, and never unmap again (see `set_rect`).
                (xlib.XMapRaised)(display, win);
                (xlib.XSync)(display, 0);
                *guard = Some(SurfaceState {
                    xlib,
                    display,
                    window: win,
                    mapped: true,
                    rect: (PARK_OFFSET, PARK_OFFSET, 2, 2),
                    visible: false,
                });
                Ok(win)
            }
        }

        pub fn xid(&self) -> Option<u64> {
            self.inner.lock().unwrap().as_ref().map(|s| s.window)
        }

        /// Current on-screen rectangle (relative to the parent's client origin, physical px) when
        /// the surface is actually shown; `None` while it is parked/hidden.
        pub fn visible_rect(&self) -> Option<(i32, i32, u32, u32)> {
            let guard = self.inner.lock().unwrap();
            let s = guard.as_ref()?;
            if s.visible && s.mapped {
                Some(s.rect)
            } else {
                None
            }
        }

        /// Move / resize the child window and show or hide it. Coordinates are physical X11 pixels.
        ///
        /// The window is mapped once in `init` and is **never unmapped**. Reason: mpv's embedded
        /// X11 VO (`wid`) also selects `StructureNotify` on the parent window and handles *any*
        /// `MapNotify` it receives as "my own render window became mapped" (it does not check
        /// which window the event belongs to). If the parent is mapped (or re-mapped) while the VO
        /// is being created, mpv believes its child window is mapped, skips its own `XMapWindow`
        /// and the picture stays black. Hiding is therefore done by parking the window outside the
        /// parent's bounds — children are clipped by their parent, so it is invisible — while
        /// keeping its size so mpv does not need to reconfigure.
        pub fn set_rect(&self, x: i32, y: i32, w: u32, h: u32, visible: bool) {
            let mut guard = self.inner.lock().unwrap();
            let Some(s) = guard.as_mut() else { return };
            unsafe {
                let (w, h) = (w.max(2), h.max(2));
                let target = if visible {
                    (x, y, w, h)
                } else {
                    (PARK_OFFSET - w as i32, PARK_OFFSET, w, h)
                };
                if s.rect != target {
                    (s.xlib.XMoveResizeWindow)(s.display, s.window, target.0, target.1, target.2, target.3);
                    s.rect = target;
                }
                if !s.mapped {
                    (s.xlib.XMapRaised)(s.display, s.window);
                    s.mapped = true;
                }
                s.visible = visible;
                (s.xlib.XFlush)(s.display);
            }
        }
    }

    impl Drop for SurfaceState {
        fn drop(&mut self) {
            unsafe {
                (self.xlib.XDestroyWindow)(self.display, self.window);
                (self.xlib.XFlush)(self.display);
                (self.xlib.XCloseDisplay)(self.display);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::sync::Mutex;

    pub struct VideoSurface {
        pub inner: Mutex<Option<u64>>,
    }

    impl VideoSurface {
        pub fn new() -> Self {
            Self { inner: Mutex::new(None) }
        }
        pub fn init(&self, parent_handle: u64) -> Result<u64, String> {
            *self.inner.lock().unwrap() = Some(parent_handle);
            Ok(parent_handle)
        }
        pub fn xid(&self) -> Option<u64> {
            *self.inner.lock().unwrap()
        }
        pub fn visible_rect(&self) -> Option<(i32, i32, u32, u32)> {
            None
        }
        pub fn set_rect(&self, _x: i32, _y: i32, _w: u32, _h: u32, _visible: bool) {}
    }
}

pub use imp::VideoSurface;

/// On Linux, extract the X11 window id of the GTK window behind a Tauri window.
#[cfg(target_os = "linux")]
pub fn parent_window_id(window: &tauri::WebviewWindow) -> Option<u64> {
    use gdkx11::X11Window;
    use gtk::prelude::*;
    let gtk_window = window.gtk_window().ok()?;
    let gdk_window = gtk_window.window()?;
    let x11 = gdk_window.downcast::<X11Window>().ok()?;
    Some(x11.xid() as u64)
}

#[cfg(windows)]
pub fn parent_window_id(window: &tauri::WebviewWindow) -> Option<u64> {
    window.hwnd().ok().map(|h| h.0 as usize as u64)
}

/// On macOS mpv's `wid` expects an `NSView*` (WebKit's content view of the window).
#[cfg(target_os = "macos")]
pub fn parent_window_id(window: &tauri::WebviewWindow) -> Option<u64> {
    window.ns_view().ok().map(|v| v as usize as u64)
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn parent_window_id(_window: &tauri::WebviewWindow) -> Option<u64> {
    None
}
