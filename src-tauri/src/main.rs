// Prevents an additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// On Linux, if no system libmpv is installed but `scripts/fetch-libmpv.sh` extracted a private
/// copy (`~/.local/share/baham-bin/libmpv/usr/lib/...`), put its directory on LD_LIBRARY_PATH and
/// point CINEMA_LIBMPV_PATH at it, then re-exec once. The dynamic linker reads LD_LIBRARY_PATH only
/// at process start, so it cannot be set from inside the running process before dlopen.
#[cfg(target_os = "linux")]
fn auto_configure_private_libmpv() {
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};

    if std::env::var_os("CINEMA_LIBMPV_PATH").is_some_and(|v| !v.is_empty()) {
        return;
    }
    if std::env::var_os("BAHAM_LIBMPV_REEXEC").is_some() {
        return;
    }
    let system_candidates = [
        "/usr/lib/x86_64-linux-gnu/libmpv.so.2",
        "/usr/lib/aarch64-linux-gnu/libmpv.so.2",
        "/usr/lib64/libmpv.so.2",
        "/usr/lib/libmpv.so.2",
        "/usr/local/lib/libmpv.so.2",
    ];
    if system_candidates.iter().any(|p| Path::new(p).exists()) {
        return;
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let Some(data_home) = data_home else { return };
    let base = data_home.join("baham-bin/libmpv");
    let mut found: Option<(PathBuf, PathBuf)> = None;
    'outer: for sub in ["usr/lib/x86_64-linux-gnu", "usr/lib/aarch64-linux-gnu", "usr/lib"] {
        for name in ["libmpv.so.2", "libmpv.so.1"] {
            let dir = base.join(sub);
            let lib = dir.join(name);
            if lib.exists() {
                found = Some((dir, lib));
                break 'outer;
            }
        }
    }
    let Some((dir, lib)) = found else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    let mut ld = dir.to_string_lossy().into_owned();
    if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
        if !existing.is_empty() {
            ld.push(':');
            ld.push_str(&existing.to_string_lossy());
        }
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1));
    cmd.env("LD_LIBRARY_PATH", ld);
    cmd.env("CINEMA_LIBMPV_PATH", &lib);
    cmd.env("BAHAM_LIBMPV_REEXEC", "1");
    // exec only returns on failure; fall through to normal startup in that case.
    let _ = cmd.exec();
}

fn main() {
    #[cfg(target_os = "linux")]
    auto_configure_private_libmpv();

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
