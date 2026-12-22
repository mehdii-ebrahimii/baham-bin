//! Transient overlay above the native video surface.
//!
//! The webview cannot draw on top of the embedded X11 child window that renders the video, and
//! mpv's own `osd-overlay` renders colour emoji as a monochrome glyph. So reactions (top-right
//! of the picture) and chat popups (bottom-right) are drawn by a small GTK window that is:
//! transparent, undecorated, non-focusable, input-transparent (clicks pass through to the
//! video) and kept above the main window. It is only mapped while at least one item is alive.
//!
//! Linux/X11 only; on other platforms the manager is a no-op.

use std::sync::Mutex;

#[derive(Clone, Debug)]
pub(crate) enum OverlayCmd {
    Reaction { kind: String, from_name: Option<String> },
    ChatPopup { from_name: Option<String>, text: String },
    DismissChatPopup,
}

/// Thread-safe handle used by Tauri commands / the runtime. All GTK work happens on the main
/// loop via a polled channel (see `imp`).
pub struct OverlayManager {
    tx: Mutex<std::sync::mpsc::Sender<OverlayCmd>>,
}

impl OverlayManager {
    pub fn show_reaction(&self, kind: impl Into<String>, from_name: Option<String>) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(OverlayCmd::Reaction { kind: kind.into(), from_name });
        }
    }

    pub fn show_chat_popup(&self, from_name: Option<String>, text: impl Into<String>) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(OverlayCmd::ChatPopup { from_name, text: text.into() });
        }
    }

    pub fn dismiss_chat_popup(&self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(OverlayCmd::DismissChatPopup);
        }
    }

    /// Create the overlay manager. On Linux this must be called on the GTK main thread
    /// (Tauri's setup runs there); on other platforms it is a no-op handle.
    pub fn create(surface: std::sync::Arc<crate::surface::VideoSurface>, parent_xid: Option<u64>) -> Self {
        #[cfg(target_os = "linux")]
        {
            imp::spawn(surface, parent_xid.unwrap_or(0))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (surface, parent_xid);
            let (tx, _rx) = std::sync::mpsc::channel();
            OverlayManager { tx: Mutex::new(tx) }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use gtk::prelude::*;
    use gtk::{gdk, glib, pango};
    use x11_dl::xfixes::Xlib as Xfixes;
    use x11_dl::xlib::{Display, Window, Xlib};

    use super::{OverlayCmd, OverlayManager};
    use crate::surface::VideoSurface;

    const TICK_MS: u64 = 33;
    const REACTION_LIFE: f64 = 3.0;
    const POPUP_LIFE: f64 = 4.0;
    const FADE_IN: f64 = 0.16;
    const FADE_OUT: f64 = 0.4;
    const MAX_REACTIONS: usize = 4;
    /// XShape `ShapeInput` (X11/extensions/shape.h).
    const SHAPE_INPUT: i32 = 2;

    const CSS: &str = r#"
        window.bb-overlay-window { background-color: transparent; }
        .bb-overlay-root { background-color: transparent; }
        .bb-reaction {
            color: rgba(255,255,255,0.92);
            text-shadow: 0 1px 4px rgba(0,0,0,0.85);
            padding: 1px 2px;
        }
        .bb-chat-popup {
            background-color: rgba(12,12,14,0.88);
            border: 1px solid rgba(255,255,255,0.10);
            border-radius: 14px;
            padding: 9px 13px;
        }
        .bb-chat-name {
            color: #fb7185;
            font-family: "Vazirmatn", "Noto Naskh Arabic", sans-serif;
            font-size: 11px;
            font-weight: 600;
        }
        .bb-chat-text {
            color: #f8fafc;
            font-family: "Vazirmatn", "Noto Naskh Arabic", sans-serif;
            font-size: 13px;
        }
    "#;

    fn emoji_for(kind: &str) -> &'static str {
        match kind {
            "heart" => "❤️",
            "like" => "👍",
            "laugh" => "😂",
            "wow" => "😮",
            "sad" => "😢",
            "fire" => "🔥",
            "popcorn" => "🍿",
            _ => "✨",
        }
    }

    struct ReactionItem {
        born: Instant,
        widget: gtk::Label,
    }

    struct PopupItem {
        born: Instant,
        widget: gtk::Box,
    }

    struct Local {
        window: gtk::Window,
        reactions_box: gtk::Box,
        popup_holder: gtk::Box,
        reactions: Vec<ReactionItem>,
        popup: Option<PopupItem>,
        surface: Arc<VideoSurface>,
        xlib: &'static Xlib,
        xfixes: Option<Xfixes>,
        display: *mut Display,
        parent_xid: Window,
        overlay_xid: Window,
        shown: bool,
        shape_pending: bool,
        geometry: (i32, i32, i32, i32),
    }

    impl Local {
        fn new(surface: Arc<VideoSurface>, xlib: &'static Xlib, display: *mut Display, parent_xid: Window) -> Self {
            let window = gtk::Window::new(gtk::WindowType::Toplevel);
            window.set_title("Baham Bin overlay");
            window.set_decorated(false);
            window.set_app_paintable(true);
            window.set_accept_focus(false);
            window.set_focus_on_map(false);
            window.set_skip_taskbar_hint(true);
            window.set_skip_pager_hint(true);
            window.set_keep_above(true);
            window.set_type_hint(gdk::WindowTypeHint::Utility);
            window.set_resizable(false);
            window.style_context().add_class("bb-overlay-window");
            if let Some(screen) = WidgetExt::screen(&window) {
                if let Some(visual) = screen.rgba_visual() {
                    window.set_visual(Some(&visual));
                }
                let provider = gtk::CssProvider::new();
                if let Err(e) = provider.load_from_data(CSS.as_bytes()) {
                    tracing::warn!("overlay css failed to load: {e}");
                }
                gtk::StyleContext::add_provider_for_screen(
                    &screen,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            window.set_default_size(640, 360);

            let root = gtk::Overlay::new();
            root.style_context().add_class("bb-overlay-root");
            window.add(&root);
            // GtkOverlay needs a main child to size its overlay layers; both stacks are overlays
            // (adding via `add` would turn them into the single main child).
            let base = gtk::Box::new(gtk::Orientation::Vertical, 0);
            base.set_hexpand(true);
            base.set_vexpand(true);
            root.add(&base);

            // Reactions: a vertical stack pinned to the top-right of the picture.
            let reactions_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
            reactions_box.set_halign(gtk::Align::End);
            reactions_box.set_valign(gtk::Align::Start);
            reactions_box.set_margin_top(14);
            reactions_box.set_margin_end(16);
            reactions_box.set_margin_start(16);
            root.add_overlay(&reactions_box);

            // Chat popup: a single card pinned to the bottom-right of the picture.
            let popup_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
            popup_holder.set_halign(gtk::Align::End);
            popup_holder.set_valign(gtk::Align::End);
            popup_holder.set_margin_bottom(20);
            popup_holder.set_margin_end(20);
            popup_holder.set_margin_start(20);
            root.add_overlay(&popup_holder);

            // Realise (so the RGBA visual / input shape apply) without mapping the window yet.
            window.realize();
            // Unmanaged (override-redirect) so the window manager never repositions or clamps it:
            // the overlay must sit exactly on the video surface rect, including fullscreen at (0,0).
            let mut overlay_xid: Window = 0;
            if let Some(gw) = window.window() {
                gw.set_override_redirect(true);
                if let Ok(x11) = gw.clone().downcast::<gdkx11::X11Window>() {
                    overlay_xid = x11.xid();
                }
            }
            window.hide();
            let mut local = Self {
                window,
                reactions_box,
                popup_holder,
                reactions: Vec::new(),
                popup: None,
                surface,
                xlib,
                xfixes: None,
                display,
                parent_xid,
                overlay_xid,
                shown: false,
                shape_pending: true,
                geometry: (0, 0, 0, 0),
            };
            // Clicks must pass through to the video below. GTK's input shape did not stick in
            // testing, so apply an empty ShapeInput region directly through the X Shape extension.
            if let Ok(xf) = Xfixes::open() {
                let mut ev_base = 0;
                let mut err_base = 0;
                if unsafe { (xf.XFixesQueryExtension)(display, &mut ev_base, &mut err_base) } != 0 {
                    local.xfixes = Some(xf);
                }
            }
            local
        }

        /// Make the overlay window transparent to pointer input (empty input shape).
        fn apply_click_through(&self) {
            let Some(xf) = self.xfixes.as_ref() else { return };
            if self.overlay_xid == 0 || self.display.is_null() {
                return;
            }
            unsafe {
                let region = (xf.XFixesCreateRegion)(self.display, std::ptr::null_mut(), 0);
                (xf.XFixesSetWindowShapeRegion)(self.display, self.overlay_xid, SHAPE_INPUT, 0, 0, region);
                (xf.XFixesDestroyRegion)(self.display, region);
                (self.xlib.XFlush)(self.display);
            }
        }

        fn add_reaction(&mut self, kind: &str, from_name: Option<String>) {
            let emoji = emoji_for(kind);
            let name = from_name.unwrap_or_default();
            let name = name.trim();
            let name_html = glib::markup_escape_text(name);
            // Single Pango markup line: small sender name, then the colour emoji (rightmost).
            let markup = if name_html.is_empty() {
                format!("<span font_desc=\"Noto Color Emoji 22\">{emoji}</span>")
            } else {
                format!(
                    "<span font_desc=\"Vazirmatn 8.5\" foreground=\"#ffffffd9\">{name_html}</span>  <span font_desc=\"Noto Color Emoji 22\">{emoji}</span>"
                )
            };
            let label = gtk::Label::new(None);
            label.set_markup(&markup);
            label.style_context().add_class("bb-reaction");
            label.set_halign(gtk::Align::End);
            label.set_justify(gtk::Justification::Right);
            label.show();
            self.reactions_box.pack_start(&label, false, false, 0);
            self.reactions.push(ReactionItem { born: Instant::now(), widget: label });
            // Keep at most MAX_REACTIONS on screen (oldest leaves first).
            while self.reactions.len() > MAX_REACTIONS {
                let old = self.reactions.remove(0);
                self.reactions_box.remove(&old.widget);
            }
        }

        fn set_popup(&mut self, from_name: Option<String>, text: &str) {
            if let Some(old) = self.popup.take() {
                self.popup_holder.remove(&old.widget);
            }
            let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
            card.style_context().add_class("bb-chat-popup");
            card.set_halign(gtk::Align::End);

            let name_label = gtk::Label::new(None);
            name_label.style_context().add_class("bb-chat-name");
            name_label.set_xalign(1.0);
            let name = from_name.unwrap_or_default();
            let name = name.trim();
            name_label.set_text(if name.is_empty() { "پیام جدید" } else { name });
            card.pack_start(&name_label, false, false, 0);

            let text_label = gtk::Label::new(None);
            text_label.style_context().add_class("bb-chat-text");
            text_label.set_text(text);
            text_label.set_line_wrap(true);
            text_label.set_line_wrap_mode(pango::WrapMode::WordChar);
            text_label.set_max_width_chars(40);
            text_label.set_lines(2);
            text_label.set_ellipsize(pango::EllipsizeMode::End);
            text_label.set_xalign(1.0);
            text_label.set_justify(gtk::Justification::Right);
            card.pack_start(&text_label, false, false, 0);

            card.show_all();
            self.popup_holder.pack_start(&card, false, false, 0);
            self.popup = Some(PopupItem { born: Instant::now(), widget: card });
        }

        fn dismiss_popup(&mut self) {
            if let Some(old) = self.popup.take() {
                self.popup_holder.remove(&old.widget);
            }
        }

        fn opacity_for(age: f64, life: f64) -> f64 {
            if age < FADE_IN {
                (age / FADE_IN).clamp(0.0, 1.0)
            } else if age > life - FADE_OUT {
                ((life - age) / FADE_OUT).clamp(0.0, 1.0)
            } else {
                1.0
            }
        }

        fn tick(&mut self) {
            let now = Instant::now();
            // Expire reactions + update fade.
            self.reactions.retain(|r| {
                let age = now.duration_since(r.born).as_secs_f64();
                if age >= REACTION_LIFE {
                    self.reactions_box.remove(&r.widget);
                    false
                } else {
                    r.widget.set_opacity(Self::opacity_for(age, REACTION_LIFE));
                    true
                }
            });
            if let Some(p) = &self.popup {
                let age = now.duration_since(p.born).as_secs_f64();
                if age >= POPUP_LIFE {
                    self.dismiss_popup();
                } else {
                    p.widget.set_opacity(Self::opacity_for(age, POPUP_LIFE));
                }
            }

            let has_items = !self.reactions.is_empty() || self.popup.is_some();
            let rect = self.surface.visible_rect();
            let (Some((rx, ry, rw, rh)), true) = (rect, has_items) else {
                if self.shown {
                    self.window.hide();
                    self.shown = false;
                    self.shape_pending = true;
                }
                return;
            };
            if rw < 2 || rh < 2 || self.display.is_null() {
                if self.shown {
                    self.window.hide();
                    self.shown = false;
                    self.shape_pending = true;
                }
                return;
            }
            // Absolute X11 position of the webview client origin + the surface rect.
            let mut dx = 0;
            let mut dy = 0;
            let mut child: Window = 0;
            let root = unsafe { (self.xlib.XDefaultRootWindow)(self.display) };
            let ok = unsafe {
                (self.xlib.XTranslateCoordinates)(self.display, self.parent_xid, root, 0, 0, &mut dx, &mut dy, &mut child) != 0
            };
            let (ax, ay) = if ok { (dx + rx, dy + ry) } else { (rx, ry) };
            let geom = (ax, ay, rw as i32, rh as i32);
            if geom != self.geometry {
                self.window.resize(geom.2, geom.3);
                self.window.move_(geom.0, geom.1);
                self.geometry = geom;
            }
            if !self.shown {
                self.window.show_all();
                self.window.resize(geom.2, geom.3);
                self.window.move_(geom.0, geom.1);
                self.shown = true;
                self.shape_pending = true;
            }
            // Override-redirect windows are not managed, so stacking is ours to maintain: keep it
            // above the main window (clicking the main window would otherwise raise it).
            if let Some(gw) = self.window.window() {
                gw.raise();
            }
            // GTK re-applies its (empty) stored input shape when the window is mapped, so the
            // click-through shape has to be set once the X window is actually viewable.
            if self.shape_pending && self.overlay_xid != 0 && !self.display.is_null() {
                let mut attrs: x11_dl::xlib::XWindowAttributes = unsafe { std::mem::zeroed() };
                let ok = unsafe { (self.xlib.XGetWindowAttributes)(self.display, self.overlay_xid, &mut attrs) } != 0;
                if ok && attrs.map_state == 2 {
                    self.apply_click_through();
                    self.shape_pending = false;
                }
            }
        }
    }

    pub fn spawn(surface: Arc<VideoSurface>, parent_xid: u64) -> OverlayManager {
        let (tx, rx): (Sender<OverlayCmd>, Receiver<OverlayCmd>) = channel();
        let xlib: &'static Xlib = match Xlib::open() {
            Ok(x) => Box::leak(Box::new(x)),
            Err(_) => return OverlayManager { tx: Mutex::new(tx) },
        };
        let display = unsafe { (xlib.XOpenDisplay)(std::ptr::null()) };
        if display.is_null() {
            return OverlayManager { tx: Mutex::new(tx) };
        }
        let parent: Window = parent_xid as Window;
        let mut local: Option<Local> = None;
        // Runs on the GTK main loop (this constructor is called from Tauri's setup on that thread).
        let id = glib::timeout_add_local(Duration::from_millis(TICK_MS), move || {
            while let Ok(cmd) = rx.try_recv() {
                let l = local.get_or_insert_with(|| Local::new(surface.clone(), xlib, display, parent));
                match cmd {
                    OverlayCmd::Reaction { kind, from_name } => {
                        let clean: String = kind.chars().filter(|c| c.is_alphanumeric()).take(16).collect();
                        if !clean.is_empty() {
                            l.add_reaction(&clean, from_name);
                            l.tick();
                        }
                    }
                    OverlayCmd::ChatPopup { from_name, text } => {
                        l.set_popup(from_name, &text);
                        l.tick();
                    }
                    OverlayCmd::DismissChatPopup => {
                        l.dismiss_popup();
                        l.tick();
                    }
                }
            }
            if let Some(l) = local.as_mut() {
                l.tick();
            }
            glib::ControlFlow::Continue
        });
        // App-lifetime source: keep it registered for the whole process.
        std::mem::forget(id);
        OverlayManager { tx: Mutex::new(tx) }
    }
}
