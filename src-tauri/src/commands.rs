//! Tauri commands: the only surface the webview can call. Every command validates its input;
//! playback intents go through the same authority/follower path as the native surface keys.

use tauri::State;

use cinema_core::manual::TimeContract;
use cinema_core::protocol::{BufferingPolicy, ControlMode, UserIntent};
use cinema_core::security::sanitize_display_name;
use cinema_net::tailscale::{NetcheckSummary, PingResult, TailscaleCli};
use cinema_net::TailscaleStatus;

use crate::runtime::intents::PlayerControl;
use crate::runtime::{diag, guest, host, intents, manual, media, snapshot};
use crate::state::*;
use crate::types::*;

#[tauri::command]
pub fn get_bootstrap(state: State<'_, AppState>) -> Result<Bootstrap, String> {
    let inner = state.inner.clone();
    let core = inner.core.lock().unwrap();
    Ok(snapshot::build_bootstrap(&inner, &core))
}

#[tauri::command]
pub fn open_sources(state: State<'_, AppState>, sources: Vec<String>, autoplay: Option<bool>) -> Result<(), String> {
    if sources.is_empty() {
        return Err("هیچ فایلی انتخاب نشده است.".into());
    }
    if sources.len() > 300 {
        return Err("تعداد فایل‌ها بیش از حد مجاز است.".into());
    }
    let _ = state.inner.central_tx.send(RuntimeEvent::OpenSources { sources, autoplay: autoplay.unwrap_or(true) });
    Ok(())
}

#[tauri::command]
pub fn open_url(state: State<'_, AppState>, url: String) -> Result<(), String> {
    let url = url.trim().to_string();
    if url.is_empty() {
        return Err("نشانی را وارد کنید.".into());
    }
    if url.len() > cinema_core::security::MAX_URL_LEN {
        return Err("نشانی بیش از حد طولانی است.".into());
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("فقط نشانی‌های http/https پذیرفته می‌شوند (MP4، HLS/M3U8، DASH/MPD و …).".into());
    }
    let _ = state.inner.central_tx.send(RuntimeEvent::OpenSources { sources: vec![url], autoplay: true });
    Ok(())
}

#[tauri::command]
pub fn session_intent(state: State<'_, AppState>, intent: UserIntent) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    intents::submit_intent(&inner, &mut core, intent);
    Ok(())
}

#[tauri::command]
pub fn player_control(state: State<'_, AppState>, control: String, value: Option<f64>, text: Option<String>) -> Result<(), String> {
    let v = value.unwrap_or(0.0);
    let ctl = match control.as_str() {
        "volume" => PlayerControl::SetVolume { volume: v },
        "volume_delta" => PlayerControl::AdjustVolume { delta: v },
        "mute" => PlayerControl::SetMute { muted: v != 0.0 },
        "toggle_mute" => PlayerControl::ToggleMute,
        "cycle_audio" => PlayerControl::CycleAudioTrack,
        "set_audio_track" => PlayerControl::SetAudioTrack { id: if v < 0.0 { None } else { Some(v as i64) } },
        "cycle_sub" => PlayerControl::CycleSubtitleTrack,
        "set_subtitle_track" => PlayerControl::SetSubtitleTrack { id: if v < 0.0 { None } else { Some(v as i64) } },
        "toggle_subtitles" => PlayerControl::ToggleSubtitles,
        "add_subtitle" => PlayerControl::AddSubtitle { path: text.unwrap_or_default() },
        "sub_delay" => PlayerControl::SetSubDelay { ms: v },
        "sub_delay_delta" => PlayerControl::AdjustSubDelay { delta: v },
        "audio_delay" => PlayerControl::SetAudioDelay { ms: v },
        "audio_delay_delta" => PlayerControl::AdjustAudioDelay { delta: v },
        "step_forward" => PlayerControl::StepFrame { direction: 1 },
        "step_backward" => PlayerControl::StepFrame { direction: -1 },
        "aspect" => PlayerControl::SetAspect { aspect: text.filter(|t| !t.is_empty() && t != "auto") },
        "cycle_aspect" => PlayerControl::CycleAspect,
        "zoom" => PlayerControl::SetZoom { mode: text.unwrap_or_else(|| "fit".into()) },
        "cycle_zoom" => PlayerControl::CycleZoom,
        "hls_bitrate" => PlayerControl::SetHlsBitrate { value: text.filter(|t| !t.is_empty()) },
        "seek_to" => PlayerControl::SeekTo { position_ms: v },
        other => return Err(format!("کنترل ناشناخته: {other}")),
    };
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    intents::player_control(&inner, &mut core, ctl);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Host
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub async fn host_start(state: State<'_, AppState>, opts: HostStartOptions) -> Result<(), String> {
    host::start_host_async(state.inner.clone(), opts).await
}

#[tauri::command]
pub fn host_stop(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if core.host.is_none() {
        return Err("نشست میزبانی فعال نیست.".into());
    }
    host::stop_host(&inner, &mut core, "host_closed");
    inner.notice("info", "host_stopped", "نشست میزبانی پایان یافت.");
    Ok(())
}

#[tauri::command]
pub fn host_new_invite(state: State<'_, AppState>) -> Result<InviteUi, String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::new_invite(&inner, &mut core)
}

#[tauri::command]
pub fn host_revoke_invites(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::revoke_invites(&inner, &mut core);
    Ok(())
}

#[tauri::command]
pub fn host_resolve_guest(state: State<'_, AppState>, conn_id: u64, accept: bool) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::resolve_pending(&inner, &mut core, conn_id, accept);
    Ok(())
}

#[tauri::command]
pub fn host_kick(state: State<'_, AppState>, device_id: String) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if device_id == core.device_id {
        return Err("نمی‌توانید خودتان را حذف کنید.".into());
    }
    host::kick_device(&inner, &mut core, &device_id);
    Ok(())
}

#[tauri::command]
pub fn host_set_control_mode(state: State<'_, AppState>, mode: ControlMode) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::set_control_mode(&inner, &mut core, mode);
    Ok(())
}

#[tauri::command]
pub fn host_set_buffering_policy(state: State<'_, AppState>, policy: BufferingPolicy) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::set_buffering_policy(&inner, &mut core, policy);
    Ok(())
}

#[tauri::command]
pub fn host_grant_control(state: State<'_, AppState>, device_id: String, grant: bool) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::grant_control(&inner, &mut core, &device_id, grant);
    Ok(())
}

#[tauri::command]
pub fn host_confirm_match(state: State<'_, AppState>, device_id: String, offset_ms: f64) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::confirm_match(&inner, &mut core, &device_id, offset_ms);
    Ok(())
}

/// Host action: hand the host role over to a connected guest (it has to accept first).
#[tauri::command]
pub fn host_transfer_propose(state: State<'_, AppState>, device_id: String) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::propose_transfer(&inner, &mut core, &device_id)
}

/// Host action: cancel a pending transfer proposal.
#[tauri::command]
pub fn host_transfer_cancel(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    host::cancel_transfer(&inner, &mut core);
    Ok(())
}

/// Guest action: answer an incoming host-transfer proposal.
#[tauri::command]
pub fn guest_transfer_respond(state: State<'_, AppState>, accept: bool) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    guest::respond_to_transfer(&inner, &mut core, accept)
}

// ---------------------------------------------------------------------------------------------
// Guest
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub async fn guest_join(state: State<'_, AppState>, opts: JoinOptions) -> Result<(), String> {
    guest::join_async(state.inner.clone(), opts).await
}

#[tauri::command]
pub fn guest_leave(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if core.guest.is_none() {
        return Err("نشست مهمانی فعال نیست.".into());
    }
    guest::leave(&inner, &mut core, Some("user_left".into()));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Manual Time Sync
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn manual_make_card(state: State<'_, AppState>, position_ms: Option<f64>, start_in_ms: Option<f64>, title: Option<String>) -> Result<SyncCardResult, String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::make_card(&inner, &mut core, position_ms, start_in_ms, title)
}

#[tauri::command]
pub fn manual_card(state: State<'_, AppState>) -> Result<SyncCardResult, String> {
    let inner = state.inner.clone();
    let core = inner.core.lock().unwrap();
    manual::current_card(&inner, &core)
}

#[tauri::command]
pub fn manual_apply_card(state: State<'_, AppState>, input: String) -> Result<TimeContract, String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::apply_card(&inner, &mut core, &input)
}

#[tauri::command]
pub fn manual_cancel(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::cancel(&inner, &mut core);
    Ok(())
}

#[tauri::command]
pub fn manual_join_late(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::join_late(&inner, &mut core);
    Ok(())
}

#[tauri::command]
pub fn manual_resume(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::resume_contract(&inner, &mut core);
    Ok(())
}

#[tauri::command]
pub fn manual_reschedule(state: State<'_, AppState>, start_at_utc_ms: Option<f64>) -> Result<TimeContract, String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::reschedule(&inner, &mut core, start_at_utc_ms)
}

#[tauri::command]
pub fn manual_update(state: State<'_, AppState>, position_ms: Option<f64>, rate: Option<f64>) -> Result<TimeContract, String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    manual::update_contract(&inner, &mut core, position_ms, rate)
}

// ---------------------------------------------------------------------------------------------
// Playlist & library
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn playlist_play(state: State<'_, AppState>, index: usize) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if index >= core.playlist.len() {
        return Err("آیتم پلی‌لیست وجود ندارد.".into());
    }
    media::play_playlist_index(inner.clone(), &mut core, index);
    Ok(())
}

#[tauri::command]
pub fn playlist_next(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    let next = core.playlist_index + 1;
    if next >= core.playlist.len() {
        return Err("آخرین آیتم پلی‌لیست است.".into());
    }
    media::play_playlist_index(inner.clone(), &mut core, next);
    Ok(())
}

#[tauri::command]
pub fn playlist_prev(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if core.playlist_index == 0 {
        return Err("اولین آیتم پلی‌لیست است.".into());
    }
    let prev = core.playlist_index - 1;
    media::play_playlist_index(inner.clone(), &mut core, prev);
    Ok(())
}

#[tauri::command]
pub fn playlist_remove(state: State<'_, AppState>, index: usize) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if core.is_in_session() {
        return Err("در نشست شبکه‌ای پلی‌لیست محلی قفل است.".into());
    }
    if index >= core.playlist.len() {
        return Err("آیتم پلی‌لیست وجود ندارد.".into());
    }
    core.playlist.remove(index);
    if core.playlist.is_empty() {
        core.playlist_index = 0;
        core.playlist_name = None;
        inner.with_engine(|e| e.stop());
        core.loaded = None;
        crate::runtime::sync_player_fsm(&mut core, cinema_core::statemachine::PlayerPhase::Empty);
        if core.mode == Mode::ManualSync {
            manual::cancel(&inner, &mut core);
        }
    } else if index < core.playlist_index {
        core.playlist_index -= 1;
    } else if index == core.playlist_index {
        let next = index.min(core.playlist.len() - 1);
        media::play_playlist_index(inner.clone(), &mut core, next);
    }
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn playlist_clear(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if core.is_in_session() {
        return Err("در نشست شبکه‌ای پلی‌لیست محلی قفل است.".into());
    }
    core.playlist.clear();
    core.playlist_index = 0;
    core.playlist_name = None;
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn playlist_save(state: State<'_, AppState>, name: String) -> Result<i64, String> {
    let inner = state.inner.clone();
    let core = inner.core.lock().unwrap();
    let name = sanitize_display_name(&name);
    if name.is_empty() {
        return Err("نام پلی‌لیست را وارد کنید.".into());
    }
    if core.playlist.is_empty() {
        return Err("پلی‌لیست فعلی خالی است.".into());
    }
    let now = inner.wall_ms();
    let id = inner.store.create_playlist(&name, now).map_err(|e| e.to_string())?;
    for e in &core.playlist {
        let _ = inner.store.add_playlist_item(id, &e.source, &e.title, &e.source_kind, e.duration_ms, now);
    }
    inner.notice("success", "playlist_saved", format!("پلی‌لیست «{name}» ذخیره شد ({} آیتم).", core.playlist.len()));
    Ok(id)
}

#[tauri::command]
pub fn playlist_load(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    if core.is_in_session() {
        return Err("در نشست شبکه‌ای پلی‌لیست محلی قفل است.".into());
    }
    let items = inner.store.playlist_items(id);
    if items.is_empty() {
        return Err("این پلی‌لیست خالی است.".into());
    }
    let name = inner.store.playlists().into_iter().find(|p| p.id == id).map(|p| p.name);
    core.playlist = items
        .into_iter()
        .map(|i| PlaylistEntry { source: i.source, display_source: i.title.clone(), title: i.title, source_kind: i.source_kind, duration_ms: i.duration_ms })
        .collect();
    // Playlist items from the store keep the title as display text; for the first item we play
    // by its stored source.
    core.playlist_name = name;
    core.playlist_index = 0;
    let first_source = core.playlist[0].source.clone();
    let first_title = core.playlist[0].title.clone();
    let first_kind = core.playlist[0].source_kind.clone();
    core.playlist[0].display_source = first_source.clone();
    let _ = (first_title, first_kind);
    media::play_playlist_index(inner.clone(), &mut core, 0);
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn playlist_delete(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let inner = state.inner.clone();
    let ok = inner.store.delete_playlist(id);
    if !ok {
        return Err("پلی‌لیست پیدا نشد.".into());
    }
    inner.notice("info", "playlist_deleted", "پلی‌لیست حذف شد.");
    Ok(())
}

#[tauri::command]
pub fn library_get(state: State<'_, AppState>) -> Result<LibraryUi, String> {
    let inner = state.inner.clone();
    Ok(snapshot::build_library(&inner))
}

#[tauri::command]
pub fn history_remove(state: State<'_, AppState>, source: String) -> Result<(), String> {
    let inner = state.inner.clone();
    inner.store.remove_history(&source);
    let mut core = inner.core.lock().unwrap();
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn history_clear(state: State<'_, AppState>) -> Result<(), String> {
    let inner = state.inner.clone();
    inner.store.clear_history();
    let mut core = inner.core.lock().unwrap();
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn favorite_set(state: State<'_, AppState>, source: String, favorite: bool) -> Result<(), String> {
    let inner = state.inner.clone();
    let now = inner.wall_ms();
    inner.store.set_favorite(&source, favorite, now);
    let mut core = inner.core.lock().unwrap();
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn bookmark_add(state: State<'_, AppState>, source: String, title: String, position_ms: f64, note: Option<String>) -> Result<i64, String> {
    let inner = state.inner.clone();
    let now = inner.wall_ms();
    let note = note.map(|n| n.chars().filter(|c| !c.is_control()).take(200).collect::<String>());
    let id = inner
        .store
        .add_bookmark(&source, &sanitize_display_name(&title), position_ms.max(0.0), note.as_deref().filter(|n| !n.is_empty()), now)
        .map_err(|e| e.to_string())?;
    let mut core = inner.core.lock().unwrap();
    core.dirty = true;
    Ok(id)
}

#[tauri::command]
pub fn bookmark_remove(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let inner = state.inner.clone();
    inner.store.remove_bookmark(id);
    let mut core = inner.core.lock().unwrap();
    core.dirty = true;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Preferences, device, network
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn set_prefs(state: State<'_, AppState>, prefs: Preferences) -> Result<Preferences, String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    let new = prefs.sanitize();
    let hwdec_changed = new.hwdec != core.prefs.hwdec;
    let aspect_changed = new.aspect != core.prefs.aspect;
    let zoom_changed = new.zoom != core.prefs.zoom;
    core.prefs = new.clone();
    let drift_cfg = core.prefs.drift_config();
    core.follower.drift_controller_mut().set_config(drift_cfg);
    let p = core.prefs.clone();
    inner.with_engine(move |e| {
        let _ = e.set_volume(p.volume);
        let _ = e.set_mute(p.muted);
        if hwdec_changed {
            let _ = e.set_property_string("hwdec", if p.hwdec { "auto-safe" } else { "no" });
        }
        let _ = e.set_sub_delay(p.sub_delay_ms);
        let _ = e.set_audio_delay(p.audio_delay_ms);
        let _ = e.set_subtitles_visible(p.subtitles_enabled);
        let _ = e.set_sub_style(Some(&p.sub_font), Some(p.sub_size), Some(&p.sub_color), Some(p.sub_border), false);
        if aspect_changed {
            let _ = e.set_aspect(p.aspect.as_deref());
        }
        if zoom_changed {
            let _ = e.set_zoom(&p.zoom);
        }
    });
    if core.mode == Mode::Solo {
        core.solo_rate = core.prefs.rate;
        let r = core.solo_rate;
        inner.with_engine(move |e| {
            let _ = e.set_speed(r);
        });
    }
    if core.mode == Mode::Host {
        let cd = core.prefs.network_countdown_ms;
        if let Some(h) = core.host.as_mut() {
            h.authority.config_mut().network_countdown_ms = cd;
        }
    }
    if !core.prefs.ambient_mode {
        core.ambient_rgb = None;
    }
    intents::save_prefs(&inner, &core);
    core.dirty = true;
    Ok(core.prefs.clone())
}

#[tauri::command]
pub fn set_ambient(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    let inner = state.inner.clone();
    let mut core = inner.core.lock().unwrap();
    core.prefs.ambient_mode = enabled;
    if !enabled {
        core.ambient_rgb = None;
    }
    intents::save_prefs(&inner, &core);
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn set_device_name(state: State<'_, AppState>, name: String) -> Result<String, String> {
    let inner = state.inner.clone();
    let clean = sanitize_display_name(&name);
    if clean.is_empty() {
        return Err("نام دستگاه نمی‌تواند خالی باشد.".into());
    }
    let mut core = inner.core.lock().unwrap();
    if core.is_in_session() {
        return Err("نام دستگاه را زمانی که نشستی فعال نیست تغییر دهید.".into());
    }
    core.device_name = clean.clone();
    let _ = inner.store.set_setting("device_name", &serde_json::Value::String(clean.clone()));
    core.dirty = true;
    Ok(clean)
}

#[tauri::command]
pub async fn network_overview(state: State<'_, AppState>) -> Result<NetworkUi, String> {
    let inner = state.inner.clone();
    let ts: TailscaleStatus = TailscaleCli::new().status().await;
    let interfaces = cinema_net::list_interfaces();
    let lan = cinema_net::lan_interfaces();
    let tailscale_ip = ts.self_ip.clone();
    let hint = ts.hint().to_string();
    {
        let mut core = inner.core.lock().unwrap();
        core.tailscale_status = ts.clone();
        core.interfaces = interfaces.clone();
        core.dirty = true;
    }
    Ok(NetworkUi { tailscale: ts, interfaces, lan, tailscale_ip, hint })
}

#[tauri::command]
pub async fn tailscale_ping(state: State<'_, AppState>, target: String) -> Result<PingResult, String> {
    let _ = &state;
    let cli = TailscaleCli::new();
    if !cinema_net::tailscale::is_valid_ping_target(&target) {
        return Err("نشانی مقصد برای Ping معتبر نیست (فقط IP تیل‌اسکیل یا نام MagicDNS).".into());
    }
    Ok(cli.ping(&target).await)
}

#[tauri::command]
pub async fn tailscale_netcheck(state: State<'_, AppState>) -> Result<NetcheckSummary, String> {
    let _ = &state;
    Ok(TailscaleCli::new().netcheck().await)
}

// ---------------------------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn diag_snapshot(state: State<'_, AppState>) -> Result<DiagnosticsSnapshot, String> {
    let inner = state.inner.clone();
    let core = inner.core.lock().unwrap();
    let status = inner.with_engine(|e| e.status());
    Ok(diag::build_diagnostics(&inner, &core, status.as_ref()))
}

#[tauri::command]
pub fn diag_export(state: State<'_, AppState>, path: Option<String>) -> Result<String, String> {
    let inner = state.inner.clone();
    let text = {
        let core = inner.core.lock().unwrap();
        let status = inner.with_engine(|e| e.status());
        diag::export_diagnostics(&inner, &core, status.as_ref())
    };
    match path {
        None => Ok(text),
        Some(p) => {
            let path = std::path::PathBuf::from(p.trim());
            if !path.is_absolute() {
                return Err("مسیر ذخیره باید مطلق باشد.".into());
            }
            std::fs::write(&path, text.as_bytes()).map_err(|e| format!("ذخیرهٔ فایل تشخیص ناموفق بود: {e}"))?;
            Ok(path.to_string_lossy().into_owned())
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Window / native video surface
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn set_video_surface(state: State<'_, AppState>, x: f64, y: f64, width: f64, height: f64, visible: bool, pixel_ratio: Option<f64>) -> Result<(), String> {
    let inner = state.inner.clone();
    if !(x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite()) {
        return Ok(());
    }
    // CSS pixels → physical X11 pixels. The webview's `devicePixelRatio` is authoritative: under
    // fractional desktop scaling (e.g. 105% on GNOME/Wayland + XWayland) Tauri's window
    // scale_factor reports the integer factor (1.0) while the webview really renders at 1.05;
    // trusting it left the surface ~5% too small and offset towards the top-left. The Tauri
    // scale factor stays as a fallback for callers that do not pass a ratio.
    let scale = pixel_ratio
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| s.clamp(0.5, 8.0))
        .unwrap_or_else(|| *inner.scale.lock().unwrap());
    let px = (x.max(0.0) * scale).round() as i32;
    let py = (y.max(0.0) * scale).round() as i32;
    let pw = (width.max(0.0) * scale).round().clamp(0.0, 16_384.0) as u32;
    let ph = (height.max(0.0) * scale).round().clamp(0.0, 16_384.0) as u32;
    inner.surface.set_rect(px, py, pw, ph, visible && pw >= 2 && ph >= 2);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Overlay above the native video surface (reactions / chat popups)
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn overlay_reaction(state: State<'_, AppState>, kind: String, from_name: Option<String>) -> Result<(), String> {
    let clean: String = kind.chars().filter(|c| c.is_alphanumeric()).take(16).collect();
    if clean.is_empty() {
        return Ok(());
    }
    state.inner.overlay.show_reaction(clean, from_name);
    Ok(())
}

#[tauri::command]
pub fn overlay_chat_popup(state: State<'_, AppState>, from_name: Option<String>, text: String) -> Result<(), String> {
    if let Some(clean) = cinema_core::protocol::clean_chat_text(&text) {
        state.inner.overlay.show_chat_popup(from_name, clean);
    }
    Ok(())
}

#[tauri::command]
pub fn overlay_dismiss_chat_popup(state: State<'_, AppState>) -> Result<(), String> {
    state.inner.overlay.dismiss_chat_popup();
    Ok(())
}

#[tauri::command]
pub fn set_fullscreen(state: State<'_, AppState>, fullscreen: bool) -> Result<(), String> {
    use tauri::Manager;
    let inner = state.inner.clone();
    if let Some(win) = inner.app.get_webview_window("main") {
        win.set_fullscreen(fullscreen).map_err(|e| e.to_string())?;
    }
    inner.fullscreen_hint.store(fullscreen, std::sync::atomic::Ordering::Relaxed);
    let mut core = inner.core.lock().unwrap();
    core.fullscreen = fullscreen;
    core.dirty = true;
    Ok(())
}

#[tauri::command]
pub fn set_mini_player(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    use tauri::Manager;
    let inner = state.inner.clone();
    if let Some(win) = inner.app.get_webview_window("main") {
        let _ = win.set_always_on_top(enabled);
        if enabled {
            let _ = win.set_size(tauri::LogicalSize::new(480.0, 320.0));
        } else {
            let _ = win.set_size(tauri::LogicalSize::new(1280.0, 820.0));
            let _ = win.center();
        }
    }
    let mut core = inner.core.lock().unwrap();
    core.mini_player = enabled;
    core.dirty = true;
    Ok(())
}
