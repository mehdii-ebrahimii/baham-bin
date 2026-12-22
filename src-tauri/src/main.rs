// Prevents an additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // libmpv embeds video into an X11 child window (`wid`); mpv has no Wayland `wid` support.
    // On Wayland sessions we therefore run through XWayland (GDK_BACKEND=x11) unless the user
    // explicitly picked a backend. See docs/adr/0002-native-video-surface.md.
    //
    // mpv's `gpu-context=auto` probes Wayland *before* X11 (vulkan_wayland / wayland_egl come
    // before x11vk / x11egl in its context list) and its Wayland probe only checks the
    // WAYLAND_DISPLAY / WAYLAND_SOCKET environment variables. If those stayed in the environment
    // while we run on X11, mpv would ignore `wid` and open its own separate Wayland window for
    // the video (two windows: the player and the picture). Since GTK is pinned to X11 here,
    // hide Wayland from the rest of the process (mpv, GL/Vulkan probing) as well.
    #[cfg(target_os = "linux")]
    {
        let backend = std::env::var("GDK_BACKEND").ok();
        let first_backend = backend.as_deref().and_then(|b| b.split(',').map(str::trim).find(|s| !s.is_empty()));
        let has_x11 = std::env::var_os("DISPLAY").is_some();
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("WAYLAND_SOCKET").is_some();
        let use_x11 = match first_backend {
            // Default policy: Wayland session + XWayland display -> XWayland.
            None => has_x11 && has_wayland,
            Some("x11") => has_x11,
            _ => false,
        };
        if use_x11 {
            if backend.is_none() {
                std::env::set_var("GDK_BACKEND", "x11");
            }
            std::env::remove_var("WAYLAND_DISPLAY");
            std::env::remove_var("WAYLAND_SOCKET");
        }
    }
    baham_bin_lib::run();
}
