//! Baham Bin — Private Shared Cinema. Tauri application entry point.

mod commands;
mod overlay;
mod runtime;
mod state;
mod surface;
mod tailscale_install;
mod types;

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::Manager;
use tokio::sync::mpsc::unbounded_channel;

use cinema_core::clock::ClockManager;
use cinema_core::ids::generate_device_id;
use cinema_core::security::sanitize_display_name;
use cinema_media::mpv::MpvConfig;
use cinema_media::create_engine;
use cinema_store::Store;

use crate::state::{AppState, CoreState, Inner, RuntimeEvent};
use crate::overlay::OverlayManager;
use crate::surface::VideoSurface;
use crate::types::Preferences;

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_env("BAHAM_LOG")
        .or_else(|_| EnvFilter::try_new("baham_bin_lib=info,cinema_net=warn,cinema_core=warn,cinema_media=warn"))
        .unwrap_or_default();
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).with_target(false).try_init();
}

fn default_device_name() -> String {
    let raw = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        });
    let cleaned = sanitize_display_name(&raw.unwrap_or_default());
    if cleaned.is_empty() {
        "دستگاه من".to_string()
    } else {
        cleaned
    }
}

pub fn run() {
    // GTK/GLib call `setlocale(LC_ALL, "")` at startup, but libmpv refuses to create a handle
    // unless LC_NUMERIC is "C" (it parses numbers with strtod). Restore it before mpv is loaded.
    #[cfg(unix)]
    unsafe {
        // Also export it so GTK's later `setlocale(LC_ALL, "")` keeps LC_NUMERIC = "C".
        let c = b"C\0";
        libc::setenv(b"LC_NUMERIC\0".as_ptr() as *const libc::c_char, c.as_ptr() as *const libc::c_char, 1);
        libc::setlocale(libc::LC_NUMERIC, c.as_ptr() as *const libc::c_char);
    }
    let pending_open: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let mut p = pending_open.lock().unwrap();
        for a in std::env::args().skip(1) {
            if !a.starts_with('-') {
                p.push(a);
            }
        }
    }
    let single_open = pending_open.clone();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(move |_app, argv, _cwd| {
            let mut p = single_open.lock().unwrap();
            for a in argv.iter().skip(1) {
                if !a.starts_with('-') {
                    p.push(a.clone());
                }
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(tailscale_install::InstallerState::new())
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap,
            commands::open_sources,
            commands::open_url,
            commands::session_intent,
            commands::player_control,
            commands::host_start,
            commands::host_stop,
            commands::host_new_invite,
            commands::host_revoke_invites,
            commands::host_resolve_guest,
            commands::host_kick,
            commands::host_set_control_mode,
            commands::host_set_buffering_policy,
            commands::host_grant_control,
            commands::host_transfer_propose,
            commands::host_transfer_cancel,
            commands::guest_transfer_respond,
            commands::host_confirm_match,
            commands::guest_join,
            commands::guest_leave,
            commands::manual_make_card,
            commands::manual_card,
            commands::manual_apply_card,
            commands::manual_cancel,
            commands::manual_join_late,
            commands::manual_resume,
            commands::manual_reschedule,
            commands::manual_update,
            commands::playlist_play,
            commands::playlist_next,
            commands::playlist_prev,
            commands::playlist_remove,
            commands::playlist_clear,
            commands::playlist_save,
            commands::playlist_load,
            commands::playlist_delete,
            commands::library_get,
            commands::history_remove,
            commands::history_clear,
            commands::favorite_set,
            commands::bookmark_add,
            commands::bookmark_remove,
            commands::set_prefs,
            commands::set_ambient,
            commands::set_device_name,
            commands::network_overview,
            commands::tailscale_ping,
            commands::tailscale_netcheck,
            tailscale_install::tailscale_install_start,
            tailscale_install::tailscale_install_status,
            tailscale_install::tailscale_login_start,
            tailscale_install::tailscale_login_cancel,
            tailscale_install::tailscale_login_open,
            commands::diag_snapshot,
            commands::diag_export,
            commands::set_video_surface,
            commands::set_fullscreen,
            commands::set_mini_player,
            commands::overlay_reaction,
            commands::overlay_chat_popup,
            commands::overlay_dismiss_chat_popup,
        ])
        .setup(move |app| {
            init_tracing();
            let handle = app.handle().clone();
            let window = app.get_webview_window("main").ok_or("main window missing")?;

            // --- Local storage (SQLite, bundled, no server) ---
            let data_dir = app.path().app_data_dir().unwrap_or_else(|_| std::env::temp_dir().join("baham-bin"));
            let _ = std::fs::create_dir_all(&data_dir);
            let store = match Store::open(&data_dir.join("baham-bin.db")) {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!("cannot open local database ({e}); falling back to in-memory store");
                    Store::open_in_memory().map_err(|e2| format!("cannot open store: {e2}"))?
                }
            };

            // --- Preferences & identity ---
            let prefs: Preferences = store
                .get_setting("prefs")
                .and_then(|v| serde_json::from_value::<Preferences>(v).ok())
                .unwrap_or_default()
                .sanitize();
            let device_id = match store.get_setting("device_id").and_then(|v| v.as_str().map(|s| s.to_string())) {
                Some(id) if id.len() >= 8 => id,
                _ => {
                    let id = generate_device_id();
                    let _ = store.set_setting("device_id", &serde_json::Value::String(id.clone()));
                    id
                }
            };
            let device_name = match store.get_setting("device_name").and_then(|v| v.as_str().map(|s| s.to_string())) {
                Some(n) if !sanitize_display_name(&n).is_empty() => sanitize_display_name(&n),
                _ => {
                    let n = default_device_name();
                    let _ = store.set_setting("device_name", &serde_json::Value::String(n.clone()));
                    n
                }
            };

            // --- Native video surface (X11 child window / HWND / NSView) ---
            let surface = Arc::new(VideoSurface::new());
            let parent_xid = surface::parent_window_id(&window);
            let wid: Option<i64> = match parent_xid {
                Some(parent) => match surface.init(parent) {
                    Ok(xid) => Some(xid as i64),
                    Err(e) => {
                        tracing::warn!("native video surface unavailable: {e}");
                        None
                    }
                },
                None => None,
            };
            // Transient overlay above the native surface (reactions / chat popups). Must be
            // created on the GTK main thread — Tauri's setup runs there.
            let overlay = Arc::new(OverlayManager::create(surface.clone(), parent_xid));
            let scale = window.scale_factor().unwrap_or(1.0);

            // --- Channels ---
            let (central_tx, central_rx) = unbounded_channel::<RuntimeEvent>();
            let (engine_tx, mut engine_rx) = unbounded_channel::<cinema_media::EngineEvent>();
            let fwd_tx = central_tx.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = engine_rx.recv().await {
                    if fwd_tx.send(RuntimeEvent::Engine(ev)).is_err() {
                        break;
                    }
                }
            });

            // --- Playback engine (libmpv, dynamic loading) ---
            let mut mpv_cfg = MpvConfig {
                wid,
                hwdec: if prefs.hwdec { "auto-safe".into() } else { "no".into() },
                ..Default::default()
            };
            if let Ok(vo) = std::env::var("CINEMA_MPV_VO") {
                if !vo.is_empty() {
                    mpv_cfg.vo = Some(vo);
                }
            }
            if let Ok(ao) = std::env::var("CINEMA_MPV_AO") {
                if !ao.is_empty() {
                    mpv_cfg.ao = Some(ao);
                }
            }
            if let Ok(hw) = std::env::var("CINEMA_MPV_HWDEC") {
                if !hw.is_empty() {
                    mpv_cfg.hwdec = hw;
                }
            }
            // GTK/GLib reset the locale during Tauri start-up; libmpv still needs LC_NUMERIC=C.
            #[cfg(unix)]
            unsafe {
                let c = b"C\0";
                libc::setlocale(libc::LC_NUMERIC, c.as_ptr() as *const libc::c_char);
            }
            let (engine, engine_error) = match create_engine(&mpv_cfg, engine_tx) {
                Ok(e) => (Some(e), None),
                Err(e) => {
                    let msg = state::build_engine_error(&e);
                    tracing::warn!("player engine unavailable: {e}");
                    (None, Some(msg))
                }
            };
            let engine_library_path = std::env::var("CINEMA_LIBMPV_PATH").ok();

            let mut core = CoreState::new(device_id, device_name, prefs);
            core.engine_available = engine.is_some();
            core.engine_error = engine_error;
            core.engine_library_path = engine_library_path;
            core.interfaces = cinema_net::list_interfaces();
            core.last_history_save_ms = 0.0;

            let inner = Arc::new(Inner {
                app: handle,
                store,
                clock: Arc::new(Mutex::new(ClockManager::system())),
                engine: Mutex::new(engine),
                surface,
                overlay,
                core: Mutex::new(core),
                central_tx,
                scale: Mutex::new(scale),
                notice_seq: AtomicU64::new(0),
                net_gen: AtomicU64::new(0),
                started: Instant::now(),
                fullscreen_hint: std::sync::atomic::AtomicBool::new(false),
                pending_osd: Mutex::new(Vec::new()),
            });

            // Track monitor scale changes so the native surface maps CSS pixels correctly.
            let inner_scale = inner.clone();
            window.on_window_event(move |event| {
                if let tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } = event {
                    if let Ok(mut s) = inner_scale.scale.lock() {
                        *s = *scale_factor;
                    }
                }
            });

            app.manage(AppState { inner: inner.clone() });
            runtime::spawn_runtime(inner.clone(), central_rx);

            // Files passed on the command line / via a second instance are opened once the UI is up.
            let open_inner = inner.clone();
            tauri::async_runtime::spawn(async move {
                let mut waited = 0u32;
                loop {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    waited += 1;
                    let mut drained = Vec::new();
                    if let Ok(mut p) = pending_open.lock() {
                        while let Some(s) = p.pop() {
                            drained.push(s);
                        }
                    }
                    if !drained.is_empty() {
                        drained.reverse();
                        let _ = open_inner.central_tx.send(RuntimeEvent::OpenSources { sources: drained, autoplay: true });
                        break;
                    }
                    if waited > 200 || open_inner.central_tx.is_closed() {
                        break;
                    }
                }
            });

            tracing::info!("Baham Bin ready (engine={}, surface_wid={:?})", inner.core.lock().unwrap().engine_available, wid);
            Ok(())
        });

    builder.run(tauri::generate_context!()).expect("error while running Baham Bin");
}
