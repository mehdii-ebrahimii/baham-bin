//! Media loading pipeline: classify sources, probe URLs in the background, load into libmpv,
//! build the portable descriptor (with fingerprint / background full hash) and feed the
//! session layer (host publishes MEDIA_INFO, guests report their local media).

use std::path::PathBuf;
use std::sync::Arc;

use cinema_core::media::{AudioStreamInfo, MediaDescriptor, SourceKind, VideoStreamInfo};
use cinema_core::protocol::{MediaInfoMsg, Message};
use cinema_core::manual::format_hms;
use cinema_core::security::redact_url;
use cinema_media::fingerprint::{find_external_subtitles, full_hash_file, sampled_fingerprint};
use cinema_media::mpv::{LoadRequest, PlayerStatus};
use cinema_media::source::{classify_source, probe_url, ResolvedSource};
use cinema_store::HistoryEntry;

use crate::runtime::{host, manual};
use crate::state::*;
use crate::types::*;

/// A source that finished classification/probing and is ready to be loaded.
#[derive(Clone, Debug)]
pub struct ProbedSource {
    pub source: String,
    pub resolved: ResolvedSource,
    pub display_source: String,
    pub probe: Option<cinema_media::source::ProbeReport>,
}

pub fn kind_str(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::LocalFile => "local_file",
        SourceKind::DirectUrl => "direct_url",
        SourceKind::Hls => "hls",
        SourceKind::Dash => "dash",
    }
}

pub fn file_base(display: &str) -> String {
    if display.starts_with("http://") || display.starts_with("https://") {
        let no_q = display.split(['?', '#']).next().unwrap_or(display);
        let seg = no_q.trim_end_matches('/').rsplit('/').next().unwrap_or("stream");
        if seg.is_empty() {
            "stream".into()
        } else {
            seg.to_string()
        }
    } else {
        std::path::Path::new(display)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| display.to_string())
    }
}

pub fn title_from(display: &str, _kind: SourceKind) -> String {
    let base = file_base(display);
    let stem = match base.rfind('.') {
        Some(i) if i > 0 => &base[..i],
        _ => base.as_str(),
    };
    let cleaned = stem.replace('_', " ").trim().to_string();
    if cleaned.is_empty() {
        "بدون عنوان".into()
    } else {
        cleaned.chars().take(120).collect()
    }
}

/// Classify sources and probe URLs off the runtime thread, then report back.
pub fn open_sources_async(inner: Arc<Inner>, sources: Vec<String>, autoplay: bool) {
    if sources.is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut items = Vec::new();
        for raw in sources.into_iter().take(300) {
            let raw = raw.trim().to_string();
            if raw.is_empty() {
                continue;
            }
            let resolved = match classify_source(&raw) {
                Ok(r) => r,
                Err(e) => {
                    items.push(Err(format!("منبع نامعتبر «{}»: {e}", cinema_core::security::display_basename(&raw))));
                    continue;
                }
            };
            match resolved.clone() {
                ResolvedSource::LocalFile { path, .. } => {
                    items.push(Ok(ProbedSource { source: raw.clone(), resolved, display_source: path.to_string_lossy().into_owned(), probe: None }));
                }
                ResolvedSource::Url { url, .. } => {
                    let report = probe_url(&url).await;
                    if !report.reachable {
                        let err = report.error.clone().unwrap_or_else(|| "دسترسی به نشانی ممکن نشد".into());
                        items.push(Err(format!("{}: {err}", redact_url(&url))));
                        continue;
                    }
                    items.push(Ok(ProbedSource { source: raw.clone(), resolved, display_source: redact_url(&url), probe: Some(report) }));
                }
            }
        }
        let _ = inner.central_tx.send(RuntimeEvent::Probed { items, autoplay, replace_playlist: true });
    });
}

/// Probe a single URL (playlist entry) without replacing the playlist.
pub fn probe_for_playlist(inner: Arc<Inner>, source: String) {
    tauri::async_runtime::spawn(async move {
        let item = probe_one(&source).await;
        let _ = inner.central_tx.send(RuntimeEvent::Probed { items: vec![item], autoplay: true, replace_playlist: false });
    });
}

pub async fn probe_one(raw: &str) -> Result<ProbedSource, String> {
    let raw = raw.trim().to_string();
    let resolved = classify_source(&raw).map_err(|e| format!("منبع نامعتبر: {e}"))?;
    match resolved.clone() {
        ResolvedSource::LocalFile { path, .. } => Ok(ProbedSource { source: raw, resolved, display_source: path.to_string_lossy().into_owned(), probe: None }),
        ResolvedSource::Url { url, .. } => {
            let report = probe_url(&url).await;
            if !report.reachable {
                return Err(report.error.unwrap_or_else(|| "دسترسی به نشانی ممکن نشد".into()));
            }
            Ok(ProbedSource { source: raw, resolved, display_source: redact_url(&url), probe: Some(report) })
        }
    }
}

pub fn handle_probed(inner: &Arc<Inner>, core: &mut CoreState, items: Vec<Result<ProbedSource, String>>, autoplay: bool, replace_playlist: bool) {
    let mut first_err: Option<String> = None;
    let mut ok_items: Vec<ProbedSource> = Vec::new();
    for it in items {
        match it {
            Ok(p) => ok_items.push(p),
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if ok_items.is_empty() {
        if let Some(e) = first_err {
            core.last_error = Some(e.clone());
            inner.notice("error", "open_failed", e);
            core.dirty = true;
        }
        return;
    }
    if replace_playlist {
        if core.is_in_session() {
            // In a network session the media is chosen by the host; only the first item is loaded locally.
            ok_items.truncate(1);
        }
        core.playlist = ok_items
            .iter()
            .map(|p| PlaylistEntry {
                source: p.source.clone(),
                display_source: p.display_source.clone(),
                title: title_from(&p.display_source, p.resolved.kind()),
                source_kind: kind_str(p.resolved.kind()).into(),
                duration_ms: p.probe.as_ref().and_then(|r| r.dash.as_ref().and_then(|d| d.duration_ms)),
            })
            .collect();
        core.playlist_name = None;
        core.playlist_index = 0;
    }
    let first = &ok_items[0];
    tracing::debug!("probed {} source(s); loading {}", ok_items.len(), first.display_source);
    if let Err(e) = load_probed(inner, core, first, autoplay) {
        core.last_error = Some(e.clone());
        inner.notice("error", "open_failed", e);
    }
    if let Some(e) = first_err {
        inner.notice("warning", "some_sources_failed", e);
    }
    core.dirty = true;
}

/// Load an already-classified/probed source into the engine.
pub fn load_probed(inner: &Arc<Inner>, core: &mut CoreState, p: &ProbedSource, autoplay: bool) -> Result<(), String> {
    // Opening a new movie cancels an armed/running manual contract (the contract belongs to one film).
    if core.mode == Mode::ManualSync && core.manual.state != ManualState::Idle {
        manual::cancel_silent(core);
        inner.notice("info", "manual_cancelled_by_media", "با باز شدن فیلم جدید، هم‌ترازی دستی لغو شد.");
    }
    let kind = p.resolved.kind();
    let url = p.resolved.url();
    let is_live = p.probe.as_ref().map(|r| r.is_live).unwrap_or(false);
    let seekable = p.probe.as_ref().map(|r| r.seekable).unwrap_or(true) && !is_live;
    let hls_variants = p.probe.as_ref().map(|r| r.hls_variants.clone()).unwrap_or_default();
    let now = inner.wall_ms();
    let solo_like = core.mode == Mode::Solo || core.mode == Mode::ManualSync;

    let mut start_ms: Option<f64> = None;
    let mut resume_applied: Option<f64> = None;
    if solo_like && core.prefs.resume_playback && !is_live {
        if let Some(h) = inner.store.get_history(&p.source) {
            let near_end = h.duration_ms.map(|d| d > 0.0 && h.position_ms > d - 20_000.0).unwrap_or(false);
            if !h.finished && !near_end && h.position_ms > 15_000.0 {
                start_ms = Some(h.position_ms);
                resume_applied = Some(h.position_ms);
            }
        }
    }
    let pause_at_start = !(solo_like && autoplay) || is_live;
    let title = title_from(&p.display_source, kind);
    let descriptor = MediaDescriptor {
        title: title.clone(),
        source_kind: kind,
        file_name: Some(file_base(&p.display_source)),
        ..Default::default()
    };
    let lm = LoadedMedia {
        source: p.source.clone(),
        resolved: p.resolved.clone(),
        display_source: p.display_source.clone(),
        from_remote_peer: false,
        descriptor,
        duration_ms: None,
        network: matches!(p.resolved, ResolvedSource::Url { .. }),
        seekable,
        is_live,
        hls_variants,
        hls_bitrate: None,
        probe: p.probe.clone(),
        loaded_at_ms: now,
        started: false,
        session_revision: None,
        full_hash_state: HashState::None,
        resume_applied_ms: resume_applied,
    };
    let req = LoadRequest { url, start_ms: if is_live { None } else { start_ms }, pause_at_start, kind, hls_bitrate: None };
    {
        let guard = inner.engine.lock().unwrap();
        let Some(engine) = guard.as_ref() else {
            return Err("موتور پخش در دسترس نیست؛ کتابخانهٔ libmpv را نصب کنید.".into());
        };
        engine.load(req).map_err(|e| format!("بارگذاری ناموفق: {e}"))?;
        let _ = engine.set_volume(core.prefs.volume);
        let _ = engine.set_mute(core.prefs.muted);
        let _ = engine.set_speed(if solo_like && core.mode == Mode::Solo { core.solo_rate.clamp(0.25, 4.0) } else { 1.0 });
        let _ = engine.set_audio_delay(core.prefs.audio_delay_ms);
        let _ = engine.set_sub_delay(core.prefs.sub_delay_ms);
        let _ = engine.set_subtitles_visible(core.prefs.subtitles_enabled);
    }
    core.loaded = Some(lm);
    core.resume_candidate = None;
    core.last_error = None;
    core.buffer_manager.reset();
    core.ambient_rgb = None;
    core.last_history_save_ms = now;
    core.last_engine_event_ms = now;
    core.dirty = true;
    if let Some(r) = resume_applied {
        inner.notice("info", "resume_applied", format!("پخش از {} ادامه یافت.", format_hms(r)));
    }
    Ok(())
}

/// Called once the engine reports the file as loaded (first frame available).
pub fn finalize_loaded(inner: &Arc<Inner>, core: &mut CoreState, _status: Option<&PlayerStatus>) {
    let Some((source, is_live)) = core.loaded.as_ref().filter(|l| !l.started).map(|l| (l.source.clone(), l.is_live)) else { return };
    let (desc_opt, status_opt, req_url) = inner.with_engine(|e| (e.descriptor(), Some(e.status()), e.current_request().map(|r| r.url))).unwrap_or((None, None, None));
    let Some(status) = status_opt else { return };
    if !status.loaded {
        return;
    }
    // Ignore a stale Loaded notification if the engine has already moved on to another file.
    if let (Some(u), Some(l)) = (&req_url, core.loaded.as_ref()) {
        if l.resolved.url() != *u {
            return;
        }
    }
    let now = inner.wall_ms();
    let stable = inner.host_stable_ms();

    let (local_path, display, kind, network, seekable, is_live_flag): (Option<PathBuf>, String, SourceKind, bool, bool, bool) = {
        let Some(lm) = core.loaded.as_ref() else { return };
        let p = match &lm.resolved {
            ResolvedSource::LocalFile { path, .. } => Some(path.clone()),
            _ => None,
        };
        (p, lm.display_source.clone(), lm.resolved.kind(), lm.network, lm.seekable, lm.is_live || lm.seekable == false && lm.network)
    };

    let mut desc = desc_opt.unwrap_or_default();
    desc.source_kind = kind;
    if desc.title.trim().is_empty() {
        desc.title = title_from(&display, kind);
    }
    desc.file_name = Some(file_base(&display));
    desc.duration_ms = status.duration_ms.or(desc.duration_ms);
    if desc.video.is_empty() && status.video.width > 0 {
        desc.video.push(VideoStreamInfo {
            codec: status.video.codec.clone().unwrap_or_default(),
            width: status.video.width,
            height: status.video.height,
            fps: status.video.fps,
            bitrate_bps: status.video.bitrate_bps,
        });
    }
    if desc.audio.is_empty() {
        if let Some(c) = &status.video.audio_codec {
            desc.audio.push(AudioStreamInfo { codec: c.clone(), channels: status.video.audio_channels, bitrate_bps: None });
        }
    }
    // Fast sampled fingerprint for local files (16 small reads).
    let mut want_full_hash = false;
    if let Some(path) = &local_path {
        if let Ok(fp) = sampled_fingerprint(path) {
            desc.fingerprint = Some(fp);
        }
        if core.prefs.auto_hash {
            want_full_hash = true;
        }
    }

    {
        let Some(lm) = core.loaded.as_mut() else { return };
        lm.descriptor = desc.clone();
        lm.duration_ms = status.duration_ms.or(lm.duration_ms);
        lm.started = true;
        lm.session_revision = None;
        lm.full_hash_state = if want_full_hash { HashState::Computing } else { HashState::None };
    }
    if let Some(entry) = core.playlist.iter_mut().find(|e| e.source == source) {
        entry.duration_ms = status.duration_ms;
        if entry.title.is_empty() {
            entry.title = desc.title.clone();
        }
    }

    // External subtitle files next to a local video.
    if let Some(path) = &local_path {
        let subs = find_external_subtitles(path);
        if !subs.is_empty() {
            inner.with_engine(|e| {
                for s in subs.iter().take(8) {
                    let _ = e.add_subtitle(&s.to_string_lossy(), false);
                }
            });
        }
    }

    // Per-user player preferences (tracks, delays, subtitle style).
    inner.with_engine(|e| {
        if let Some(id) = core.prefs.audio_track {
            if status.tracks.iter().any(|t| t.kind == "audio" && (!t.external) && t.id == id) {
                let _ = e.set_audio_track(Some(id));
            }
        }
        if let Some(id) = core.prefs.subtitle_track {
            if status.tracks.iter().any(|t| t.kind == "sub" && t.id == id) {
                let _ = e.set_subtitle_track(Some(id));
            }
        }
        let _ = e.set_sub_style(Some(&core.prefs.sub_font), Some(core.prefs.sub_size), Some(&core.prefs.sub_color), Some(core.prefs.sub_border), false);
    });

    // Background full hash (streaming, constant memory, never blocks the runtime).
    if want_full_hash {
        if let Some(path) = local_path {
            let tx = inner.central_tx.clone();
            let src_for_event = source.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let result = full_hash_file(&path).map_err(|e| e.to_string());
                let _ = tx.send(RuntimeEvent::HashDone { source: src_for_event, result });
            });
        }
    }

    let _ = (is_live, is_live_flag, network, seekable);

    match core.mode {
        Mode::Host => {
            let effects = core.host.as_mut().map(|h| h.authority.set_media(desc, stable));
            let rev = core.host.as_ref().map(|h| h.authority.media_revision());
            if let Some(l) = core.loaded.as_mut() {
                l.session_revision = rev;
            }
            if let Some(effects) = effects {
                host::process_host_effects(inner, core, effects, stable);
            }
        }
        Mode::Guest => {
            report_local_media(inner, core);
        }
        Mode::Solo | Mode::ManualSync => {}
    }
    if core.mode != Mode::Guest {
        let status_now = inner.with_engine(|e| e.status());
        save_history_now(inner, core, status_now.as_ref(), false);
    }
    core.last_history_save_ms = now;
    core.dirty = true;
}

pub fn handle_hash_done(inner: &Arc<Inner>, core: &mut CoreState, source: String, result: Result<String, String>) {
    let Some(l) = core.loaded.as_mut().filter(|l| l.source == source) else { return };
    match result {
        Ok(h) => {
            l.descriptor.content_hash = Some(h);
            l.full_hash_state = HashState::Done;
        }
        Err(e) => {
            l.full_hash_state = HashState::Failed;
            tracing::debug!("full hash failed: {e}");
        }
    }
    let desc = l.descriptor.clone();
    let stable = inner.host_stable_ms();
    match core.mode {
        Mode::Host => {
            let effects = core.host.as_mut().map(|h| h.authority.update_media_metadata(desc));
            if let Some(effects) = effects {
                host::process_host_effects(inner, core, effects, stable);
            }
        }
        Mode::Guest => report_local_media(inner, core),
        Mode::Solo | Mode::ManualSync => {}
    }
    core.dirty = true;
}

/// Guest side: tell the host which local media is open for the current session revision.
pub fn report_local_media(inner: &Arc<Inner>, core: &mut CoreState) {
    let Some(g) = core.guest.as_ref() else { return };
    if !g.auth_accepted {
        return;
    }
    let rev = g.media_revision;
    if rev == 0 || g.host_media.is_none() {
        return;
    }
    let Some(l) = core.loaded.as_ref().filter(|l| l.started && !l.is_live) else { return };
    let media = l.descriptor.clone();
    if let Some(l) = core.loaded.as_mut() {
        l.session_revision = Some(rev);
    }
    let Some(g) = core.guest.as_mut() else { return };
    g.ctl.send(Message::MediaInfo(MediaInfoMsg { media, revision: rev, from_host: false }));
    g.media_reported_revision = Some(rev);
    g.media_required = false;
    core.dirty = true;
    let _ = inner;
}

/// Persist watch history / resume position.
pub fn save_history_now(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&PlayerStatus>, finished: bool) {
    let now = inner.wall_ms();
    let Some(l) = core.loaded.as_ref().filter(|l| l.started && !l.is_live) else { return };
    let pos = status.map(|s| s.position_ms).unwrap_or(0.0).max(0.0);
    let dur = status.and_then(|s| s.duration_ms).or(l.duration_ms);
    let (w, h) = l.descriptor.display_resolution().unwrap_or((0, 0));
    let entry = HistoryEntry {
        source: l.source.clone(),
        title: l.title(),
        source_kind: kind_str(l.resolved.kind()).into(),
        duration_ms: dur,
        position_ms: pos,
        playback_rate: if core.mode == Mode::Solo { core.solo_rate } else { 1.0 },
        updated_at_ms: now,
        finished,
        resolution: if w > 0 && h > 0 { Some(format!("{w}x{h}")) } else { None },
        codec: l.descriptor.primary_video_codec().map(|c| c.to_string()),
    };
    if let Err(e) = inner.store.upsert_history(&entry) {
        tracing::warn!("history save failed: {e}");
    }
    core.last_history_save_ms = now;
}

/// Start playing playlist entry `index` (solo / manual only).
pub fn play_playlist_index(inner: Arc<Inner>, core: &mut CoreState, index: usize) {
    if index >= core.playlist.len() {
        return;
    }
    if core.is_in_session() {
        inner.notice("warning", "playlist_locked", "در نشست شبکه‌ای، فیلم نشست از سوی میزبان تعیین می‌شود.");
        return;
    }
    if core.mode == Mode::ManualSync {
        manual::cancel(&inner, core);
    }
    core.playlist_index = index;
    let entry = core.playlist[index].clone();
    let is_url = entry.source.starts_with("http://") || entry.source.starts_with("https://");
    if is_url {
        probe_for_playlist(inner, entry.source);
        return;
    }
    match classify_source(&entry.source) {
        Ok(resolved) => {
            let display = entry.source.clone();
            let p = ProbedSource { source: entry.source.clone(), resolved, display_source: display, probe: None };
            if let Err(e) = load_probed(&inner, core, &p, true) {
                core.last_error = Some(e.clone());
                inner.notice("error", "open_failed", e);
            }
        }
        Err(e) => {
            let msg = format!("فایل در دسترس نیست: {e}");
            core.last_error = Some(msg.clone());
            inner.notice("error", "open_failed", msg);
        }
    }
    core.dirty = true;
}
