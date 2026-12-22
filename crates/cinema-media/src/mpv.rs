//! Safe wrapper around libmpv: engine lifecycle, property observers on a dedicated event
//! thread, playback control, track/subtitle management, hardware-decoding fallback and
//! ambient colour sampling.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use cinema_core::media::{AudioStreamInfo, MediaDescriptor, SourceKind, VideoStreamInfo};
use cinema_core::security::display_basename;
use cinema_core::statemachine::PlayerPhase;

use crate::mpv_sys::*;
use crate::MediaError;

// ---------------------------------------------------------------------------------------------
// Public data types
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrackInfo {
    pub id: i64,
    /// "video" | "audio" | "sub"
    pub kind: String,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub codec_description: Option<String>,
    pub selected: bool,
    pub external: bool,
    pub default: bool,
    pub forced: bool,
    pub channels: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
    pub bitrate: Option<i64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    /// Short codec name from the track list (e.g. "h264", "hevc", "av1", "vp9").
    pub codec: Option<String>,
    pub codec_description: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
    pub bitrate_bps: Option<u64>,
    pub pixel_format: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<u32>,
    pub container: Option<String>,
    pub duration_ms: Option<f64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStatus {
    pub phase: PlayerPhase,
    pub loaded: bool,
    pub loading: bool,
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
    pub paused: bool,
    pub seeking: bool,
    pub buffering: bool,
    pub buffering_percent: Option<f64>,
    pub eof_reached: bool,
    pub idle: bool,
    pub vo_configured: bool,
    pub seekable: bool,
    pub speed: f64,
    pub volume: f64,
    pub muted: bool,
    pub cache_duration_ms: Option<f64>,
    pub network: bool,
    pub tracks: Vec<TrackInfo>,
    pub video: VideoInfo,
    pub hwdec_requested: String,
    pub hwdec_current: Option<String>,
    pub hwdec_failed: bool,
    pub dropped_frames: u64,
    pub decoder_dropped_frames: u64,
    pub current_vo: Option<String>,
    pub title: Option<String>,
    pub file_format: Option<String>,
    pub stream_name: Option<String>,
    pub error: Option<String>,
    pub last_error_log: Option<String>,
    pub input_enabled: bool,
}

impl Default for PlayerStatus {
    fn default() -> Self {
        Self {
            phase: PlayerPhase::Empty,
            loaded: false,
            loading: false,
            position_ms: 0.0,
            duration_ms: None,
            paused: true,
            seeking: false,
            buffering: false,
            buffering_percent: None,
            eof_reached: false,
            idle: true,
            vo_configured: false,
            seekable: true,
            speed: 1.0,
            volume: 100.0,
            muted: false,
            cache_duration_ms: None,
            network: false,
            tracks: Vec::new(),
            video: VideoInfo::default(),
            hwdec_requested: "auto-safe".into(),
            hwdec_current: None,
            hwdec_failed: false,
            dropped_frames: 0,
            decoder_dropped_frames: 0,
            current_vo: None,
            title: None,
            file_format: None,
            stream_name: None,
            error: None,
            last_error_log: None,
            input_enabled: false,
        }
    }
}

/// High level events forwarded to the runtime. Property snapshots stay in `MpvEngine::status()`.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    /// A file finished loading and the first frame/time is available.
    Loaded { duration_ms: Option<f64> },
    PhaseChanged(PlayerPhase),
    BufferingStarted { position_ms: f64 },
    BufferingEnded { ready: bool, buffered_ms: Option<f64>, position_ms: f64 },
    Eof,
    FileError { message: String },
    HwdecFallback { from: String },
    /// Key/mouse binding on the native video surface (forwarded as a user intent by the runtime).
    ClientAction(String),
    TracksChanged,
    SeekFinished,
    StartedFile,
}

#[derive(Clone, Debug)]
pub struct LoadRequest {
    /// Local absolute path or http(s) URL. Never logged raw.
    pub url: String,
    pub start_ms: Option<f64>,
    pub pause_at_start: bool,
    pub kind: SourceKind,
    /// HLS quality selection: "auto" | "min" | "max" | bitrate.
    pub hls_bitrate: Option<String>,
}

#[derive(Clone, Debug)]
pub struct MpvConfig {
    /// Native window id to embed into (X11 XID, Win32 HWND, macOS NSView). `None` lets mpv
    /// create its own window (only useful with vo=null for tests).
    pub wid: Option<i64>,
    pub hwdec: String,
    pub vo: Option<String>,
    pub ao: Option<String>,
    pub cache_secs: f64,
    pub demuxer_max_bytes: u64,
    pub demuxer_max_back_bytes: u64,
    /// Bind mouse/keyboard on the native video surface → `EngineEvent::ClientAction`.
    pub input_enabled: bool,
    pub extra_options: Vec<(String, String)>,
}

impl Default for MpvConfig {
    fn default() -> Self {
        Self {
            wid: None,
            hwdec: "auto-safe".into(),
            vo: None,
            ao: None,
            cache_secs: 30.0,
            demuxer_max_bytes: 128 * 1024 * 1024,
            demuxer_max_back_bytes: 32 * 1024 * 1024,
            input_enabled: true,
            extra_options: Vec::new(),
        }
    }
}

/// Native์ surface key bindings installed on the mpv window. They only send `ClientAction`s;
/// the runtime converts them into user intents that go through the session authority.
const KEY_BINDINGS: &[(&str, &str)] = &[
    ("SPACE", "toggle-play"),
    ("MBTN_LEFT", "toggle-play"),
    ("MBTN_LEFT_DBL", "toggle-fullscreen"),
    ("WHEEL_UP", "seek-forward"),
    ("WHEEL_DOWN", "seek-backward"),
    ("RIGHT", "seek-forward"),
    ("LEFT", "seek-backward"),
    ("Shift+RIGHT", "seek-forward-long"),
    ("Shift+LEFT", "seek-backward-long"),
    ("UP", "volume-up"),
    ("DOWN", "volume-down"),
    ("m", "mute"),
    ("f", "toggle-fullscreen"),
    ("ESC", "exit-fullscreen"),
    ("Shift+WHEEL_UP", "seek-forward-long"),
    ("Shift+WHEEL_DOWN", "seek-backward-long"),
    // Reveal the control deck (moving the pointer over the native surface or right click).
    ("MOUSE_MOVE", "reveal"),
    ("MBTN_RIGHT", "reveal"),
    ("TAB", "reveal"),
];

// ---------------------------------------------------------------------------------------------
// Engine internals
// ---------------------------------------------------------------------------------------------

struct Inner {
    api: &'static MpvApi,
    ctx: *mut mpv_handle,
    events: UnboundedSender<EngineEvent>,
    status: Mutex<PlayerStatus>,
    current: Mutex<Option<LoadRequest>>,
    hwdec_requested: Mutex<String>,
    hwdec_fallback_used: AtomicBool,
    shutdown: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

// libmpv handles are thread-safe (all mpv_* functions may be called from any thread).
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        unsafe {
            (self.api.terminate_destroy)(self.ctx);
        }
        if let Some(h) = self.thread.lock().unwrap().take() {
            // The event thread itself may drop the last Arc (it holds a temporary strong
            // reference while handling an event). Joining ourselves would deadlock; in that
            // case the thread is already on its way out because `shutdown` is set.
            if h.thread().id() != std::thread::current().id() {
                let _ = h.join();
            }
        }
    }
}

pub struct MpvEngine {
    inner: Arc<Inner>,
}

fn cstring(s: &str) -> Result<CString, MediaError> {
    // Interior NUL bytes cannot be passed to C; replace them defensively.
    let clean: String = s.chars().map(|c| if c == '\0' { ' ' } else { c }).collect();
    CString::new(clean).map_err(|_| MediaError::InvalidArgument("string contains NUL".into()))
}

impl MpvEngine {
    /// Load libmpv (dynamic) and create an *uninitialised* handle. Call `configure` + `initialize`.
    pub fn create(events: UnboundedSender<EngineEvent>) -> Result<Self, MediaError> {
        let api = crate::mpv_sys::api()?;
        let ctx = unsafe { (api.create)() };
        if ctx.is_null() {
            return Err(MediaError::Init("mpv_create returned NULL".into()));
        }
        let inner = Arc::new(Inner {
            api,
            ctx,
            events,
            status: Mutex::new(PlayerStatus::default()),
            current: Mutex::new(None),
            hwdec_requested: Mutex::new("auto-safe".into()),
            hwdec_fallback_used: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            thread: Mutex::new(None),
        });
        Ok(Self { inner })
    }

    fn set_opt(&self, name: &str, value: &str) -> Result<(), MediaError> {
        let n = cstring(name)?;
        let v = cstring(value)?;
        let rc = unsafe { (self.inner.api.set_option_string)(self.inner.ctx, n.as_ptr(), v.as_ptr()) };
        if rc < 0 {
            return Err(MediaError::Mpv { op: "set_option", code: rc, message: self.error_text(rc) });
        }
        Ok(())
    }

    fn error_text(&self, code: i32) -> String {
        unsafe {
            let p = (self.inner.api.error_string)(code);
            if p.is_null() {
                format!("mpv error {code}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    /// Apply configuration options. Must be called before `initialize`.
    pub fn configure(&self, cfg: &MpvConfig) -> Result<(), MediaError> {
        *self.inner.hwdec_requested.lock().unwrap() = cfg.hwdec.clone();
        let mut opts: Vec<(String, String)> = vec![
            ("config".into(), "no".into()),
            ("terminal".into(), "no".into()),
            ("msg-level".into(), "all=warn".into()),
            ("input-default-bindings".into(), "no".into()),
            ("osc".into(), "no".into()),
            ("osd-level".into(), "1".into()),
            ("osd-font-size".into(), "120".into()),
            ("osd-border-size".into(), "4".into()),
            ("osd-color".into(), "#FFFFFFFF".into()),
            ("osd-border-color".into(), "#000000B0".into()),
            ("osd-align-x".into(), "center".into()),
            ("osd-align-y".into(), "center".into()),
            ("keep-open".into(), "yes".into()),
            ("idle".into(), "yes".into()),
            ("force-window".into(), "no".into()),
            ("hwdec".into(), cfg.hwdec.clone()),
            ("cache".into(), "yes".into()),
            ("cache-secs".into(), format!("{}", cfg.cache_secs)),
            ("demuxer-max-bytes".into(), cfg.demuxer_max_bytes.to_string()),
            ("demuxer-max-back-bytes".into(), cfg.demuxer_max_back_bytes.to_string()),
            ("cache-pause".into(), "yes".into()),
            ("cache-pause-wait".into(), "1.0".into()),
            ("network-timeout".into(), "15".into()),
            ("audio-pitch-correction".into(), "yes".into()),
            ("sub-auto".into(), "fuzzy".into()),
            // Subtitles belong inside the picture (bottom of the video rect, like VLC), not in
            // the black letterbox bars that surround a wider-than-video window. `sub-use-margins`
            // applies to plain-text tracks (SRT etc., converted to ASS); `sub-ass-force-margins`
            // is the equivalent switch for native ASS tracks and is off by default.
            ("sub-use-margins".into(), "no".into()),
            ("sub-ass-force-margins".into(), "no".into()),
            ("user-agent".into(), format!("BahamBin/{}", env!("CARGO_PKG_VERSION"))),
            // Reconnect for flaky HTTP(S) streams (mpv recovers from short network drops).
            ("stream-lavf-o".into(), "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5".into()),
        ];
        if let Some(vo) = &cfg.vo {
            opts.push(("vo".into(), vo.clone()));
        }
        if let Some(ao) = &cfg.ao {
            opts.push(("ao".into(), ao.clone()));
        }
        for (k, v) in &cfg.extra_options {
            opts.push((k.clone(), v.clone()));
        }
        for (k, v) in &opts {
            // Some options may be rejected by older mpv builds; only fatal ones should stop us.
            if let Err(e) = self.set_opt(k, v) {
                if matches!(k.as_str(), "vo" | "ao" | "hwdec") {
                    return Err(e);
                }
                tracing::debug!("mpv option {k} rejected: {e}");
            }
        }
        if let Some(wid) = cfg.wid {
            let name = cstring("wid")?;
            let mut val: i64 = wid;
            let rc = unsafe {
                (self.inner.api.set_option)(
                    self.inner.ctx,
                    name.as_ptr(),
                    MPV_FORMAT_INT64,
                    &mut val as *mut i64 as *mut c_void,
                )
            };
            if rc < 0 {
                return Err(MediaError::Mpv { op: "set_option(wid)", code: rc, message: self.error_text(rc) });
            }
        }
        Ok(())
    }

    /// Initialise mpv and start the event thread. Must be called once after `configure`.
    pub fn initialize(self) -> Result<Self, MediaError> {
        let rc = unsafe { (self.inner.api.initialize)(self.inner.ctx) };
        if rc < 0 {
            return Err(MediaError::Mpv { op: "initialize", code: rc, message: self.error_text(rc) });
        }
        let api = self.inner.api;
        let ctx = self.inner.ctx;
        // Ensure warnings/errors are delivered as log messages for hwdec fallback detection.
        let lvl = cstring("warn")?;
        unsafe {
            (api.request_log_messages)(ctx, lvl.as_ptr());
        }
        for name in OBSERVED_PROPERTIES {
            let n = cstring(name.0)?;
            let rc = unsafe { (api.observe_property)(ctx, name.1, n.as_ptr(), name.2) };
            if rc < 0 {
                tracing::debug!("cannot observe mpv property {}: rc={rc}", name.0);
            }
        }
        // Friendly window behaviour when embedded.
        for name in ["path", "media-title", "idle-active", "core-idle", "vo-configured", "seekable"] {
            let n = cstring(name)?;
            unsafe {
                (api.observe_property)(ctx, 900 + name.len() as u64, n.as_ptr(), MPV_FORMAT_NONE);
            }
        }

        // Spawn the event thread with a Weak reference: when the engine is dropped, Inner::drop
        // terminates mpv and the thread exits (no reference cycle).
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let handle = std::thread::Builder::new()
            .name("mpv-events".into())
            .spawn(move || event_loop(weak))
            .map_err(|e| MediaError::Init(format!("cannot spawn event thread: {e}")))?;
        *self.inner.thread.lock().unwrap() = Some(handle);
        Ok(self)
    }

    /// Install mouse/keyboard bindings on the native video surface (after initialize).
    pub fn install_input_bindings(&self, enabled: bool) {
        self.inner.status.lock().unwrap().input_enabled = enabled;
        if !enabled {
            return;
        }
        for (key, action) in KEY_BINDINGS {
            let cmd = format!("script-message cinema {action}");
            let _ = self.command(&["keybind", key, &cmd]);
        }
    }

    pub fn status(&self) -> PlayerStatus {
        self.inner.status.lock().unwrap().clone()
    }

    pub fn current_request(&self) -> Option<LoadRequest> {
        self.inner.current.lock().unwrap().clone()
    }

    pub fn hwdec_requested(&self) -> String {
        self.inner.hwdec_requested.lock().unwrap().clone()
    }

    // ---- low level helpers --------------------------------------------------------------

    fn command(&self, args: &[&str]) -> Result<(), MediaError> {
        let cs: Vec<CString> = args.iter().map(|a| cstring(a)).collect::<Result<Vec<_>, MediaError>>()?;
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { (self.inner.api.command)(self.inner.ctx, ptrs.as_mut_ptr()) };
        if rc < 0 {
            return Err(MediaError::Mpv { op: "command", code: rc, message: self.error_text(rc) });
        }
        Ok(())
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> Result<(), MediaError> {
        let n = cstring(name)?;
        let v = cstring(value)?;
        let rc = unsafe { (self.inner.api.set_property_string)(self.inner.ctx, n.as_ptr(), v.as_ptr()) };
        if rc < 0 {
            return Err(MediaError::Mpv { op: "set_property", code: rc, message: format!("{name}: {}", self.error_text(rc)) });
        }
        Ok(())
    }

    fn set_property_f64(&self, name: &str, value: f64) -> Result<(), MediaError> {
        let n = cstring(name)?;
        let mut v = value;
        let rc = unsafe {
            (self.inner.api.set_property)(self.inner.ctx, n.as_ptr(), MPV_FORMAT_DOUBLE, &mut v as *mut f64 as *mut c_void)
        };
        if rc < 0 {
            return Err(MediaError::Mpv { op: "set_property", code: rc, message: format!("{name}: {}", self.error_text(rc)) });
        }
        Ok(())
    }

    fn set_property_flag(&self, name: &str, value: bool) -> Result<(), MediaError> {
        let n = cstring(name)?;
        let mut v: c_int = if value { 1 } else { 0 };
        let rc = unsafe {
            (self.inner.api.set_property)(self.inner.ctx, n.as_ptr(), MPV_FORMAT_FLAG, &mut v as *mut c_int as *mut c_void)
        };
        if rc < 0 {
            return Err(MediaError::Mpv { op: "set_property", code: rc, message: format!("{name}: {}", self.error_text(rc)) });
        }
        Ok(())
    }

    pub fn get_property_string(&self, name: &str) -> Option<String> {
        let n = cstring(name).ok()?;
        unsafe {
            let p = (self.inner.api.get_property_string)(self.inner.ctx, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.inner.api.free)(p as *mut c_void);
            Some(s)
        }
    }

    // ---- playback API ---------------------------------------------------------------------

    /// Load a local file or URL. `pause_at_start` parks the (preloaded) player at `start_ms`.
    pub fn load(&self, req: LoadRequest) -> Result<(), MediaError> {
        self.inner.hwdec_fallback_used.store(false, Ordering::SeqCst);
        let _ = self.set_property_string("speed", "1.0");
        if let Ok(mut st) = self.inner.status.lock() {
            st.error = None;
            st.hwdec_failed = false;
            st.eof_reached = false;
        }
        self.issue_load(&req)
    }

    fn issue_load(&self, req: &LoadRequest) -> Result<(), MediaError> {
        let mut opts: Vec<String> = Vec::new();
        if let Some(start) = req.start_ms {
            opts.push(format!("start={:.3}", (start.max(0.0)) / 1000.0));
        }
        if req.pause_at_start {
            opts.push("pause=yes".into());
        }
        if let Some(q) = &req.hls_bitrate {
            opts.push(format!("hls-bitrate={q}"));
        }
        let opts_str = opts.join(",");
        *self.inner.current.lock().unwrap() = Some(req.clone());
        {
            let mut st = self.inner.status.lock().unwrap();
            st.loading = true;
            st.loaded = false;
            st.error = None;
            st.last_error_log = None;
            st.duration_ms = None;
            st.position_ms = req.start_ms.unwrap_or(0.0);
            st.network = req.kind != SourceKind::LocalFile;
            st.title = None;
            st.tracks.clear();
            st.video = VideoInfo::default();
            st.dropped_frames = 0;
            st.decoder_dropped_frames = 0;
            st.eof_reached = false;
            st.buffering = false;
            st.paused = req.pause_at_start;
        }
        if opts_str.is_empty() {
            return self.command(&["loadfile", &req.url, "replace"]);
        }
        // Modern mpv: `loadfile <url> [<flags> [<index> [<options>]]]`.
        if let Ok(()) = self.command(&["loadfile", &req.url, "replace", "-1", &opts_str]) {
            return Ok(());
        }
        // mpv < 0.38 (e.g. 0.34 shipped by Ubuntu 22.04): `loadfile <url> [<flags> [<options>]]`
        // with no playlist index argument.
        if let Ok(()) = self.command(&["loadfile", &req.url, "replace", &opts_str]) {
            return Ok(());
        }
        // Last resort: apply the per-file options as properties, then load without options.
        for opt in &opts {
            if let Some((k, v)) = opt.split_once('=') {
                let _ = self.set_property_string(k, v);
            }
        }
        self.command(&["loadfile", &req.url, "replace"])
    }

    pub fn stop(&self) {
        *self.inner.current.lock().unwrap() = None;
        let _ = self.command(&["stop"]);
        let mut st = self.inner.status.lock().unwrap();
        st.loaded = false;
        st.loading = false;
        st.tracks.clear();
        st.duration_ms = None;
        st.position_ms = 0.0;
        st.phase = PlayerPhase::Empty;
        st.error = None;
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), MediaError> {
        self.set_property_flag("pause", paused)
    }

    pub fn play(&self) -> Result<(), MediaError> {
        self.set_property_flag("pause", false)
    }

    pub fn pause(&self) -> Result<(), MediaError> {
        self.set_property_flag("pause", true)
    }

    /// Precise (frame-accurate when the source allows) absolute seek, in milliseconds.
    pub fn seek_absolute(&self, position_ms: f64, exact: bool) -> Result<(), MediaError> {
        let target = format!("{:.3}", (position_ms.max(0.0)) / 1000.0);
        let mode = if exact { "absolute+exact" } else { "absolute+keyframes" };
        self.command(&["seek", &target, mode])
    }

    pub fn seek_relative(&self, delta_ms: f64, exact: bool) -> Result<(), MediaError> {
        let target = format!("{:+.3}", delta_ms / 1000.0);
        let mode = if exact { "relative+exact" } else { "relative" };
        self.command(&["seek", &target, mode])
    }

    pub fn set_speed(&self, rate: f64) -> Result<(), MediaError> {
        let r = rate.clamp(0.25, 4.0);
        if (r - 1.0).abs() < 0.5 {
            // Keep pitch correction on for small drift corrections (mpv default is yes).
            let _ = self.set_property_string("audio-pitch-correction", "yes");
        } else {
            // Large user-selected speeds: allow pitch shift to avoid metallic artifacts.
            let _ = self.set_property_string("audio-pitch-correction", "no");
        }
        self.set_property_f64("speed", r)
    }

    /// Volume in percent (0..=100).
    pub fn set_volume(&self, volume: f64) -> Result<(), MediaError> {
        self.set_property_f64("volume", volume.clamp(0.0, 100.0))
    }

    pub fn set_mute(&self, mute: bool) -> Result<(), MediaError> {
        self.set_property_flag("mute", mute)
    }

    pub fn set_audio_track(&self, id: Option<i64>) -> Result<(), MediaError> {
        match id {
            Some(id) => self.set_property_string("aid", &id.to_string()),
            None => self.set_property_string("aid", "no"),
        }
    }

    pub fn set_subtitle_track(&self, id: Option<i64>) -> Result<(), MediaError> {
        match id {
            Some(id) => {
                self.set_property_string("sid", &id.to_string())?;
                let _ = self.set_property_string("sub-visibility", "yes");
                Ok(())
            }
            None => self.set_property_string("sid", "no"),
        }
    }

    pub fn set_subtitles_visible(&self, visible: bool) -> Result<(), MediaError> {
        self.set_property_flag("sub-visibility", visible)
    }

    pub fn add_subtitle(&self, path_or_url: &str, select: bool) -> Result<(), MediaError> {
        let flag = if select { "select" } else { "auto" };
        self.command(&["sub-add", path_or_url, flag])
    }

    pub fn set_audio_delay(&self, delay_ms: f64) -> Result<(), MediaError> {
        self.set_property_f64("audio-delay", delay_ms / 1000.0)
    }

    pub fn set_sub_delay(&self, delay_ms: f64) -> Result<(), MediaError> {
        self.set_property_f64("sub-delay", delay_ms / 1000.0)
    }

    /// Subtitle style. `font_size` is in mpv's OSD units (pixels at 720p).
    pub fn set_sub_style(&self, font: Option<&str>, font_size: Option<i64>, color: Option<&str>, border_size: Option<i64>, force_style: bool) -> Result<(), MediaError> {
        if let Some(f) = font {
            self.set_property_string("sub-font", f)?;
        }
        if let Some(s) = font_size {
            self.set_property_string("sub-font-size", &s.clamp(8, 200).to_string())?;
        }
        if let Some(c) = color {
            // Accept "#RRGGBB" and convert to mpv's "#RRGGBBAA".
            let normalized = normalize_color(c);
            self.set_property_string("sub-color", &normalized)?;
        }
        if let Some(b) = border_size {
            self.set_property_string("sub-border-size", &b.clamp(0, 20).to_string())?;
        }
        self.set_property_string("sub-ass-override", if force_style { "force" } else { "scale" })?;
        Ok(())
    }

    pub fn step_frame(&self, direction: i32) -> Result<(), MediaError> {
        if direction >= 0 {
            self.command(&["frame-step"])
        } else {
            self.command(&["frame-back-step"])
        }
    }

    /// `None` restores automatic aspect; otherwise values like "16:9", "4:3", "2.35:1".
    pub fn set_aspect(&self, aspect: Option<&str>) -> Result<(), MediaError> {
        match aspect {
            Some(a) => self.set_property_string("video-aspect-override", a),
            None => self.set_property_string("video-aspect-override", "-1"),
        }
    }

    pub fn set_zoom(&self, mode: &str) -> Result<(), MediaError> {
        // Video scaling modes expressed with mpv's panscan/zoom properties.
        match mode {
            "fit" => {
                self.set_property_f64("panscan", 0.0)?;
                self.set_property_f64("video-zoom", 0.0)?;
            }
            "fill" => {
                self.set_property_f64("panscan", 1.0)?;
                self.set_property_f64("video-zoom", 0.0)?;
            }
            "zoom" => {
                self.set_property_f64("panscan", 0.0)?;
                self.set_property_f64("video-zoom", 0.1)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// HLS quality selection at runtime ("auto", "min", "max" or bits/s).
    pub fn set_hls_bitrate(&self, value: &str) -> Result<(), MediaError> {
        self.set_property_string("hls-bitrate", value)
    }

    pub fn show_text(&self, text: &str, duration_ms: u64) {
        let dur = duration_ms.to_string();
        let _ = self.command(&["show-text", text, &dur]);
    }

    /// Turn the current frame into a one-line OSD status (used for brief in-video messages).
    pub fn show_osd_message(&self, text: &str, duration_ms: u64) {
        let dur = duration_ms.to_string();
        let _ = self.command(&["show-text", text, &dur, "1"]);
    }

    /// Load an external audio track.
    pub fn add_audio(&self, path_or_url: &str, select: bool) -> Result<(), MediaError> {
        let flag = if select { "select" } else { "auto" };
        self.command(&["audio-add", path_or_url, flag])
    }

    /// Capture a video frame and compute its average colour (for Ambient Mode). Returns
    /// `[r, g, b]`. Reads at most a few thousand samples, so it is cheap even for 4K frames.
    pub fn capture_average_color(&self) -> Option<[u8; 3]> {
        let api = self.inner.api;
        let cmd = cstring("screenshot-raw").ok()?;
        let mut ptrs = [cmd.as_ptr(), std::ptr::null()];
        let mut node: mpv_node = unsafe { std::mem::zeroed() };
        let rc = unsafe { (api.command_node)(self.inner.ctx, ptrs.as_mut_ptr(), &mut node) };
        if rc < 0 {
            return None;
        }
        let result = unsafe { parse_screenshot_node(&node) };
        unsafe { (api.free_node_contents)(&mut node) };
        result
    }

    /// Build a portable media descriptor for the currently loaded file (no paths / URLs).
    pub fn descriptor(&self) -> Option<MediaDescriptor> {
        let st = self.status();
        if !st.loaded && st.duration_ms.is_none() {
            return None;
        }
        let req = self.current_request();
        let kind = req.as_ref().map(|r| r.kind).unwrap_or(SourceKind::LocalFile);
        let title = st
            .title
            .clone()
            .or_else(|| st.stream_name.as_deref().map(|n| display_basename(n)))
            .unwrap_or_else(|| "Untitled".into());
        let file_name = if kind == SourceKind::LocalFile {
            req.as_ref().and_then(|r| r.url.rsplit(['/', '\\']).next().map(|s| s.to_string())).or_else(|| st.stream_name.clone())
        } else {
            st.stream_name.as_deref().map(|n| display_basename(n))
        };
        let duration_ms = st.duration_ms;
        Some(MediaDescriptor {
            title,
            source_kind: kind,
            file_name,
            size_bytes: None,
            duration_ms,
            container: st.video.container.clone(),
            video: if st.video.width > 0 || st.video.codec.is_some() {
                vec![VideoStreamInfo {
                    codec: st.video.codec.clone().unwrap_or_default(),
                    width: st.video.width,
                    height: st.video.height,
                    fps: st.video.fps,
                    bitrate_bps: st.video.bitrate_bps,
                }]
            } else {
                vec![]
            },
            audio: if st.video.audio_codec.is_some() {
                vec![AudioStreamInfo { codec: st.video.audio_codec.clone().unwrap_or_default(), channels: st.video.audio_channels, bitrate_bps: None }]
            } else {
                vec![]
            },
            content_hash: None,
            fingerprint: None,
        })
    }
}

fn normalize_color(c: &str) -> String {
    let hex = c.trim().trim_start_matches('#');
    match hex.len() {
        6 => format!("#{hex}FF"),
        8 => format!("#{hex}"),
        _ => "#FFFFFFFF".to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Property observers
// ---------------------------------------------------------------------------------------------

/// (property name, reply_userdata, format)
const OBSERVED_PROPERTIES: &[(&str, u64, c_int)] = &[
    ("time-pos", 1, MPV_FORMAT_DOUBLE),
    ("duration", 2, MPV_FORMAT_DOUBLE),
    ("pause", 3, MPV_FORMAT_FLAG),
    ("paused-for-cache", 4, MPV_FORMAT_FLAG),
    ("cache-buffering-state", 5, MPV_FORMAT_DOUBLE),
    ("demuxer-cache-duration", 6, MPV_FORMAT_DOUBLE),
    ("core-idle", 7, MPV_FORMAT_FLAG),
    ("eof-reached", 8, MPV_FORMAT_FLAG),
    ("seeking", 9, MPV_FORMAT_FLAG),
    ("speed", 10, MPV_FORMAT_DOUBLE),
    ("volume", 11, MPV_FORMAT_DOUBLE),
    ("mute", 12, MPV_FORMAT_FLAG),
    ("track-list", 13, MPV_FORMAT_NODE),
    ("hwdec-current", 14, MPV_FORMAT_STRING),
    ("video-params", 15, MPV_FORMAT_NODE),
    ("video-codec", 16, MPV_FORMAT_STRING),
    ("audio-codec-name", 17, MPV_FORMAT_STRING),
    ("audio-params", 18, MPV_FORMAT_NODE),
    ("file-format", 19, MPV_FORMAT_STRING),
    ("container-fps", 20, MPV_FORMAT_DOUBLE),
    ("video-bitrate", 21, MPV_FORMAT_DOUBLE),
    ("frame-drop-count", 22, MPV_FORMAT_INT64),
    ("decoder-frame-drop-count", 23, MPV_FORMAT_INT64),
    ("current-vo", 24, MPV_FORMAT_STRING),
    ("media-title", 25, MPV_FORMAT_STRING),
    ("demuxer-via-network", 26, MPV_FORMAT_FLAG),
];

// ---------------------------------------------------------------------------------------------
// Event thread
// ---------------------------------------------------------------------------------------------

fn event_loop(weak: Weak<Inner>) {
    loop {
        let Some(inner) = weak.upgrade() else { break };
        if inner.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let ev_ptr = unsafe { (inner.api.wait_event)(inner.ctx, 0.1) };
        if ev_ptr.is_null() {
            continue;
        }
        let event = unsafe { &*ev_ptr };
        if event.event_id == MPV_EVENT_NONE {
            continue;
        }
        if event.event_id == MPV_EVENT_SHUTDOWN {
            break;
        }
        handle_event(&inner, event);
    }
}

fn handle_event(inner: &Arc<Inner>, event: &mpv_event) {
    match event.event_id {
        MPV_EVENT_PROPERTY_CHANGE => {
            if event.data.is_null() {
                return;
            }
            let prop = unsafe { &*(event.data as *const mpv_event_property) };
            if prop.name.is_null() {
                return;
            }
            let name = unsafe { CStr::from_ptr(prop.name) }.to_string_lossy().into_owned();
            let val = read_property_value(prop);
            on_property(inner, &name, val);
        }
        MPV_EVENT_START_FILE => {
            {
                let mut st = inner.status.lock().unwrap();
                st.loading = true;
                st.loaded = false;
                st.position_ms = 0.0;
                st.duration_ms = None;
                st.eof_reached = false;
                st.seeking = false;
                st.buffering = false;
                st.error = None;
                st.tracks.clear();
                st.video = VideoInfo::default();
                st.phase = PlayerPhase::Loading;
            }
            let _ = inner.events.send(EngineEvent::StartedFile);
            let _ = inner.events.send(EngineEvent::PhaseChanged(PlayerPhase::Loading));
        }
        MPV_EVENT_FILE_LOADED => {
            let duration_ms;
            {
                let mut st = inner.status.lock().unwrap();
                st.loading = false;
                st.loaded = true;
                st.eof_reached = false;
                st.error = None;
                duration_ms = st.duration_ms;
                recompute_phase(inner, &mut st);
            }
            let _ = inner.events.send(EngineEvent::Loaded { duration_ms });
        }
        MPV_EVENT_END_FILE => {
            if event.data.is_null() {
                return;
            }
            let ef = unsafe { &*(event.data as *const mpv_event_end_file) };
            if ef.reason == MPV_END_FILE_REASON_ERROR {
                let msg = unsafe {
                    let p = (inner.api.error_string)(ef.error);
                    if p.is_null() {
                        format!("playback error {}", ef.error)
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                // Hardware decoding failure → automatically retry with software decoding.
                if maybe_hwdec_fallback(inner, &msg) {
                    return;
                }
                {
                    let mut st = inner.status.lock().unwrap();
                    st.loading = false;
                    st.error = Some(msg.clone());
                    st.phase = PlayerPhase::Error;
                }
                let _ = inner.events.send(EngineEvent::FileError { message: msg });
            } else if ef.reason == MPV_END_FILE_REASON_EOF {
                let pos;
                {
                    let mut st = inner.status.lock().unwrap();
                    st.eof_reached = true;
                    pos = st.position_ms;
                    let _ = pos;
                    recompute_phase(inner, &mut st);
                }
                let _ = inner.events.send(EngineEvent::Eof);
            }
        }
        MPV_EVENT_PLAYBACK_RESTART => {
            let mut st = inner.status.lock().unwrap();
            if st.seeking {
                st.seeking = false;
                drop(st);
                let _ = inner.events.send(EngineEvent::SeekFinished);
            } else {
                recompute_phase(inner, &mut st);
            }
        }
        MPV_EVENT_SEEK => {
            let mut st = inner.status.lock().unwrap();
            if !st.seeking {
                st.seeking = true;
                recompute_phase(inner, &mut st);
            }
        }
        MPV_EVENT_LOG_MESSAGE => {
            if event.data.is_null() {
                return;
            }
            let lm = unsafe { &*(event.data as *const mpv_event_log_message) };
            if lm.text.is_null() {
                return;
            }
            let text = unsafe { CStr::from_ptr(lm.text) }.to_string_lossy().into_owned();
            let lower = text.to_ascii_lowercase();
            if is_hwdec_failure_text(&lower) {
                let from = inner.hwdec_requested.lock().unwrap().clone();
                if from != "no" && !inner.hwdec_fallback_used.load(Ordering::SeqCst) {
                    {
                        let mut st = inner.status.lock().unwrap();
                        st.hwdec_failed = true;
                        st.last_error_log = Some(cinema_core::diagnostics::sanitize_diagnostic_line(&text));
                    }
                    let _ = maybe_hwdec_fallback(inner, &text);
                }
            } else if lower.contains("error") || lower.contains("failed") || lower.contains("cannot open") {
                let mut st = inner.status.lock().unwrap();
                st.last_error_log = Some(cinema_core::diagnostics::sanitize_diagnostic_line(&text));
            }
        }
        MPV_EVENT_CLIENT_MESSAGE => {
            if event.data.is_null() {
                return;
            }
            let cm = unsafe { &*(event.data as *const mpv_event_client_message) };
            if cm.num_args < 2 || cm.args.is_null() {
                return;
            }
            let mut args = Vec::with_capacity(cm.num_args as usize);
            for i in 0..cm.num_args {
                let p = unsafe { *cm.args.offset(i as isize) };
                if p.is_null() {
                    args.push(String::new());
                } else {
                    args.push(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
                }
            }
            if args[0] == "cinema" {
                let _ = inner.events.send(EngineEvent::ClientAction(args[1..].join(" ")));
            }
        }
        MPV_EVENT_QUEUE_OVERFLOW => {
            tracing::warn!("mpv event queue overflow");
        }
        _ => {}
    }
}

pub fn is_hwdec_failure_text(lower: &str) -> bool {
    let hw = lower.contains("hardware decod")
        || lower.contains("hwdec")
        || lower.contains("vaapi")
        || lower.contains("nvdec")
        || lower.contains("cuda")
        || lower.contains("vdpau")
        || lower.contains("videotoolbox")
        || lower.contains("d3d11va")
        || lower.contains("dxva");
    let bad = lower.contains("fail") || lower.contains("error") || lower.contains("not supported") || lower.contains("unavailable") || lower.contains("could not") || lower.contains("cannot");
    hw && bad
}

/// Switch to software decoding and reload the current source at the last known position.
/// Returns true when a fallback reload was issued.
fn maybe_hwdec_fallback(inner: &Arc<Inner>, reason: &str) -> bool {
    if inner.hwdec_fallback_used.swap(true, Ordering::SeqCst) {
        return false;
    }
    let from = inner.hwdec_requested.lock().unwrap().clone();
    if from == "no" {
        return false;
    }
    let Some(mut req) = inner.current.lock().unwrap().clone() else { return false };
    let (pos, paused, was_playing) = {
        let st = inner.status.lock().unwrap();
        (st.position_ms, st.paused, st.phase == PlayerPhase::Playing || st.loading)
    };
    let name = match cstring("hwdec") {
        Ok(n) => n,
        Err(_) => return false,
    };
    let val = cstring("no").unwrap();
    let rc = unsafe { (inner.api.set_property_string)(inner.ctx, name.as_ptr(), val.as_ptr()) };
    if rc < 0 {
        tracing::warn!("could not disable hwdec: rc={rc} ({reason})");
        return false;
    }
    *inner.hwdec_requested.lock().unwrap() = "no".into();
    req.start_ms = Some(pos.max(0.0));
    req.pause_at_start = paused || !was_playing;
    tracing::warn!("hardware decoding failed; falling back to software decoding ({})", cinema_core::diagnostics::sanitize_diagnostic_line(reason));
    {
        let mut st = inner.status.lock().unwrap();
        st.hwdec_failed = true;
        st.hwdec_requested = "no".into();
        st.loading = true;
        st.loaded = false;
        st.error = None;
        st.phase = PlayerPhase::Loading;
    }
    *inner.current.lock().unwrap() = Some(req.clone());
    let _ = inner.events.send(EngineEvent::HwdecFallback { from });
    let _ = inner.events.send(EngineEvent::PhaseChanged(PlayerPhase::Loading));
    let mut opts = Vec::new();
    opts.push(format!("start={:.3}", req.start_ms.unwrap_or(0.0) / 1000.0));
    if req.pause_at_start {
        opts.push("pause=yes".into());
    }
    if let Some(q) = &req.hls_bitrate {
        opts.push(format!("hls-bitrate={q}"));
    }
    // Issue loadfile directly (we are on the mpv event thread; commands are allowed here).
    let Ok(cmd) = cstring("loadfile") else { return false };
    let Ok(url) = cstring(&req.url) else { return false };
    let Ok(replace) = cstring("replace") else { return false };
    let Ok(index) = cstring("-1") else { return false };
    let opts_s = cstring(&opts.join(",")).unwrap_or_else(|_| cstring("").unwrap());
    let mut ptrs: Vec<*const c_char> = vec![cmd.as_ptr(), url.as_ptr(), replace.as_ptr(), index.as_ptr(), opts_s.as_ptr(), std::ptr::null()];
    let rc = unsafe { (inner.api.command)(inner.ctx, ptrs.as_mut_ptr()) };
    rc >= 0
}

fn read_property_value(prop: &mpv_event_property) -> PropValue {
    if prop.data.is_null() {
        return PropValue::None;
    }
    match prop.format {
        MPV_FORMAT_DOUBLE => PropValue::Double(unsafe { *(prop.data as *const f64) }),
        MPV_FORMAT_FLAG => PropValue::Flag(unsafe { *(prop.data as *const c_int) } != 0),
        MPV_FORMAT_INT64 => PropValue::Int(unsafe { *(prop.data as *const i64) }),
        MPV_FORMAT_STRING => {
            let p = unsafe { *(prop.data as *const *const c_char) };
            if p.is_null() {
                PropValue::None
            } else {
                PropValue::Str(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
            }
        }
        MPV_FORMAT_NODE => {
            let node = unsafe { &*(prop.data as *const mpv_node) };
            PropValue::Json(unsafe { node_to_json(node) })
        }
        _ => PropValue::None,
    }
}

enum PropValue {
    None,
    Double(f64),
    Flag(bool),
    Int(i64),
    Str(String),
    Json(Value),
}

fn on_property(inner: &Arc<Inner>, name: &str, val: PropValue) {
    let mut events: Vec<EngineEvent> = Vec::new();
    {
        let mut st = inner.status.lock().unwrap();
        let prev_phase = st.phase;
        let prev_buffering = st.buffering;
        match (name, val) {
            ("time-pos", PropValue::Double(v)) if v.is_finite() => st.position_ms = v * 1000.0,
            ("time-pos", _) => {}
            ("duration", PropValue::Double(v)) if v.is_finite() => {
                st.duration_ms = Some(v * 1000.0);
                st.video.duration_ms = Some(v * 1000.0);
            }
            ("pause", PropValue::Flag(b)) => st.paused = b,
            ("paused-for-cache", PropValue::Flag(b)) => st.buffering = b,
            ("cache-buffering-state", PropValue::Double(v)) => st.buffering_percent = Some(v),
            ("demuxer-cache-duration", PropValue::Double(v)) => st.cache_duration_ms = Some(v * 1000.0),
            ("core-idle", PropValue::Flag(b)) => st.idle = b,
            ("eof-reached", PropValue::Flag(b)) => st.eof_reached = b,
            ("seeking", PropValue::Flag(b)) => st.seeking = b,
            ("speed", PropValue::Double(v)) if v.is_finite() => st.speed = v,
            ("volume", PropValue::Double(v)) if v.is_finite() => st.volume = v,
            ("mute", PropValue::Flag(b)) => st.muted = b,
            ("track-list", PropValue::Json(v)) => {
                st.tracks = parse_tracks(&v);
                refresh_video_from_tracks(&mut st);
                events.push(EngineEvent::TracksChanged);
            }
            ("hwdec-current", PropValue::Str(s)) => st.hwdec_current = Some(s),
            ("video-params", PropValue::Json(v)) => {
                if let Some(w) = v.get("w").and_then(|x| x.as_u64()) {
                    st.video.width = w as u32;
                }
                if let Some(h) = v.get("h").and_then(|x| x.as_u64()) {
                    st.video.height = h as u32;
                }
                if let Some(pf) = v.get("pixelformat").and_then(|x| x.as_str()) {
                    st.video.pixel_format = Some(pf.to_string());
                }
            }
            ("video-codec", PropValue::Str(s)) => {
                if st.video.codec.is_none() {
                    st.video.codec = Some(short_codec(&s));
                }
                st.video.codec_description = Some(s);
            }
            ("audio-codec-name", PropValue::Str(s)) => st.video.audio_codec = Some(s),
            ("audio-params", PropValue::Json(v)) => {
                if let Some(c) = v.get("channel-count").and_then(|x| x.as_u64()) {
                    st.video.audio_channels = Some(c as u32);
                }
            }
            ("file-format", PropValue::Str(s)) => {
                st.video.container = Some(s.clone());
                st.file_format = Some(s);
            }
            ("container-fps", PropValue::Double(v)) if v.is_finite() && v > 0.0 => {
                if st.video.fps.is_none() {
                    st.video.fps = Some(v);
                }
            }
            ("video-bitrate", PropValue::Double(v)) if v.is_finite() && v > 0.0 => st.video.bitrate_bps = Some(v as u64),
            ("frame-drop-count", PropValue::Int(v)) if v >= 0 => st.dropped_frames = v as u64,
            ("decoder-frame-drop-count", PropValue::Int(v)) if v >= 0 => st.decoder_dropped_frames = v as u64,
            ("current-vo", PropValue::Str(s)) => st.current_vo = Some(s),
            ("media-title", PropValue::Str(s)) => st.title = Some(s),
            ("demuxer-via-network", PropValue::Flag(b)) => st.network = b,
            ("path", PropValue::Str(s)) => {
                // Keep only a redacted display name; never the raw path/URL with tokens.
                st.stream_name = Some(if s.starts_with("http://") || s.starts_with("https://") {
                    cinema_core::security::redact_url(&s)
                } else {
                    display_basename(&s)
                });
            }
            ("vo-configured", PropValue::Flag(b)) => st.vo_configured = b,
            ("seekable", PropValue::Flag(b)) => st.seekable = b,
            ("idle-active", PropValue::Flag(b)) => {
                if b {
                    st.loaded = false;
                    st.loading = false;
                }
            }
            _ => {}
        }
        recompute_phase(inner, &mut st);
        if st.buffering != prev_buffering {
            if st.buffering {
                events.push(EngineEvent::BufferingStarted { position_ms: st.position_ms });
            } else {
                let ready = st.phase == PlayerPhase::Playing || st.phase == PlayerPhase::Paused;
                events.push(EngineEvent::BufferingEnded { ready, buffered_ms: st.cache_duration_ms, position_ms: st.position_ms });
            }
        }
        if st.phase != prev_phase {
            events.push(EngineEvent::PhaseChanged(st.phase));
        }
    }
    for e in events {
        let _ = inner.events.send(e);
    }
}

/// Derive the player phase from raw mpv flags. Called with the status lock held.
fn recompute_phase(inner: &Arc<Inner>, st: &mut PlayerStatus) {
    let prev = st.phase;
    let next = if !st.loaded && !st.loading {
        if st.error.is_some() {
            PlayerPhase::Error
        } else if st.eof_reached && st.duration_ms.is_some() && !st.idle {
            PlayerPhase::Ended
        } else {
            PlayerPhase::Empty
        }
    } else if st.error.is_some() {
        PlayerPhase::Error
    } else if st.loading && !st.loaded {
        PlayerPhase::Loading
    } else if st.eof_reached {
        PlayerPhase::Ended
    } else if st.buffering || st.seeking {
        if st.seeking && !st.buffering {
            PlayerPhase::Seeking
        } else {
            PlayerPhase::Buffering
        }
    } else if st.paused {
        if st.position_ms <= 0.5 && !st.vo_configured && st.network {
            PlayerPhase::Loading
        } else {
            PlayerPhase::Paused
        }
    } else {
        PlayerPhase::Playing
    };
    if next != prev {
        st.phase = next;
        let _ = inner.events.send(EngineEvent::PhaseChanged(next));
    }
}

fn parse_tracks(v: &Value) -> Vec<TrackInfo> {
    let Some(arr) = v.as_array() else { return vec![] };
    let mut out = Vec::new();
    for t in arr {
        let kind = t.get("type").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let id = t.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
        let title = t.get("title").and_then(|x| x.as_str()).map(|s| s.to_string());
        let lang = t
            .get("lang")
            .and_then(|x| x.as_str())
            .or_else(|| t.get("metadata").and_then(|m| m.get("language")).and_then(|x| x.as_str()))
            .filter(|s| !s.is_empty() && *s != "und")
            .map(|s| s.to_string());
        let codec = t.get("codec").and_then(|x| x.as_str()).map(|s| s.to_string());
        let codec_description = t.get("codec-desc").and_then(|x| x.as_str()).map(|s| s.to_string());
        out.push(TrackInfo {
            id,
            kind,
            title,
            lang,
            codec,
            codec_description,
            selected: t.get("selected").and_then(|x| x.as_bool()).unwrap_or(false),
            external: t.get("external").and_then(|x| x.as_bool()).unwrap_or(false),
            default: t.get("default").and_then(|x| x.as_bool()).unwrap_or(false),
            forced: t.get("forced").and_then(|x| x.as_bool()).unwrap_or(false),
            channels: t.get("demux-channel-count").and_then(|x| x.as_i64()).or_else(|| t.get("audio-channels").and_then(|x| x.as_i64())),
            width: t.get("demux-w").and_then(|x| x.as_i64()),
            height: t.get("demux-h").and_then(|x| x.as_i64()),
            fps: t.get("demux-fps").and_then(|x| x.as_f64()),
            bitrate: t.get("demux-bitrate").and_then(|x| x.as_i64()),
        });
    }
    out
}

fn refresh_video_from_tracks(st: &mut PlayerStatus) {
    if let Some(v) = st.tracks.iter().find(|t| t.kind == "video" && !t.external && !t.selected) {
        let _ = v;
    }
    // Primary video track = first non-external video track (selected one preferred).
    let video = st
        .tracks
        .iter()
        .filter(|t| t.kind == "video" && !t.external)
        .max_by_key(|t| (t.selected, t.width.unwrap_or(0)));
    if let Some(v) = video {
        if st.video.codec.is_none() {
            st.video.codec = v.codec.clone();
            st.video.codec_description = v.codec_description.clone();
        }
        if st.video.width == 0 {
            st.video.width = v.width.unwrap_or(0) as u32;
            st.video.height = v.height.unwrap_or(0) as u32;
        }
        if st.video.fps.is_none() {
            st.video.fps = v.fps;
        }
        if st.video.bitrate_bps.is_none() {
            st.video.bitrate_bps = v.bitrate.map(|b| b as u64);
        }
    }
    let audio = st.tracks.iter().filter(|t| t.kind == "audio" && !t.external).max_by_key(|t| t.selected);
    if let Some(a) = audio {
        if st.video.audio_codec.is_none() {
            st.video.audio_codec = a.codec.clone();
        }
        if st.video.audio_channels.is_none() {
            st.video.audio_channels = a.channels.map(|c| c as u32);
        }
    }
}

fn short_codec(long: &str) -> String {
    let l = long.to_ascii_lowercase();
    if l.contains("hevc") || l.contains("h.265") || l.contains("h265") {
        "hevc".into()
    } else if l.contains("av1") {
        "av1".into()
    } else if l.contains("vp9") {
        "vp9".into()
    } else if l.contains("vp8") {
        "vp8".into()
    } else if l.contains("h.264") || l.contains("avc") {
        "h264".into()
    } else if l.contains("mpeg-2") || l.contains("mpeg2") {
        "mpeg2video".into()
    } else if l.contains("aac") {
        "aac".into()
    } else {
        long.split([' ', '/']).next().unwrap_or(long).to_ascii_lowercase()
    }
}

unsafe fn node_to_json(node: &mpv_node) -> Value {
    match node.format {
        MPV_FORMAT_STRING | MPV_FORMAT_NODE => {
            // A NODE-format node is a container; handled below by inspecting its list pointer.
            if node.format == MPV_FORMAT_STRING {
                let p = unsafe { node.u.string };
                if p.is_null() {
                    Value::Null
                } else {
                    Value::String(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
                }
            } else {
                let list = unsafe { node.u.list };
                if list.is_null() {
                    Value::Null
                } else {
                    unsafe { node_list_to_json(list, false) }
                }
            }
        }
        MPV_FORMAT_NODE_MAP | MPV_FORMAT_NODE_ARRAY => {
            let list = unsafe { node.u.list };
            if list.is_null() {
                Value::Null
            } else {
                unsafe { node_list_to_json(list, node.format == MPV_FORMAT_NODE_MAP) }
            }
        }
        MPV_FORMAT_FLAG => Value::Bool(unsafe { node.u.flag } != 0),
        MPV_FORMAT_INT64 => Value::Number(unsafe { node.u.int64 }.into()),
        MPV_FORMAT_DOUBLE => serde_json::Number::from_f64(unsafe { node.u.double_ }).map(Value::Number).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

unsafe fn node_list_to_json(list: *mut mpv_node_list, map: bool) -> Value {
    let l = unsafe { &*list };
    let n = l.num.max(0) as usize;
    if l.values.is_null() {
        return Value::Null;
    }
    if map {
        let mut obj = serde_json::Map::new();
        for i in 0..n {
            let val = unsafe { node_to_json(&*l.values.add(i)) };
            let key = if l.keys.is_null() {
                i.to_string()
            } else {
                let kp = unsafe { *l.keys.add(i) };
                if kp.is_null() {
                    i.to_string()
                } else {
                    unsafe { CStr::from_ptr(kp) }.to_string_lossy().into_owned()
                }
            };
            obj.insert(key, val);
        }
        Value::Object(obj)
    } else {
        let mut arr = Vec::with_capacity(n);
        for i in 0..n {
            arr.push(unsafe { node_to_json(&*l.values.add(i)) });
        }
        Value::Array(arr)
    }
}

/// Parse the `screenshot-raw` command result node and compute the average RGB colour.
unsafe fn parse_screenshot_node(node: &mpv_node) -> Option<[u8; 3]> {
    if node.format != MPV_FORMAT_NODE_MAP && node.format != MPV_FORMAT_NODE {
        return None;
    }
    let list_ptr = unsafe { node.u.list };
    if list_ptr.is_null() {
        return None;
    }
    let list = unsafe { &*list_ptr };
    if list.keys.is_null() || list.values.is_null() {
        return None;
    }
    let mut w = 0i64;
    let mut h = 0i64;
    let mut stride = 0usize;
    let mut pixfmt = String::new();
    let mut data: *const u8 = std::ptr::null();
    let mut data_len = 0usize;
    for i in 0..list.num.max(0) as usize {
        let key = unsafe { CStr::from_ptr(*list.keys.add(i)) }.to_string_lossy().into_owned();
        let v = unsafe { &*list.values.add(i) };
        match key.as_str() {
            "w" => w = unsafe { v.u.int64 },
            "h" => h = unsafe { v.u.int64 },
            "stride" => stride = unsafe { v.u.int64 }.max(0) as usize,
            "pixelformat" => {
                if v.format == MPV_FORMAT_STRING && !unsafe { v.u.string }.is_null() {
                    pixfmt = unsafe { CStr::from_ptr(v.u.string) }.to_string_lossy().into_owned();
                }
            }
            "data" => {
                if v.format == MPV_FORMAT_BYTE_ARRAY {
                    let ba = unsafe { v.u.ba };
                    if !ba.is_null() {
                        let b = unsafe { &*ba };
                        data = b.data as *const u8;
                        data_len = b.size;
                    }
                }
            }
            _ => {}
        }
    }
    if data.is_null() || w <= 0 || h <= 0 {
        return None;
    }
    let (bpp, ro, go, bo): (usize, usize, usize, usize) = match pixfmt.as_str() {
        "rgb0" => (4, 0, 1, 2),
        "bgr0" => (4, 2, 1, 0),
        "rgba" => (4, 0, 1, 2),
        "bgra" => (4, 2, 1, 0),
        "argb" => (4, 1, 2, 3),
        "abgr" => (4, 3, 2, 1),
        "0rgb" => (4, 1, 2, 3),
        "0bgr" => (4, 3, 2, 1),
        "rgb24" => (3, 0, 1, 2),
        "bgr24" => (3, 2, 1, 0),
        _ => return None,
    };
    let stride_eff = if stride >= bpp { stride } else { (w as usize) * bpp };
    if data_len < stride_eff * (h as usize - 1) + (w as usize) * bpp {
        return None;
    }
    let total = (w as usize) * (h as usize);
    let step = (total / 4096).max(1);
    let (mut sr, mut sg, mut sb, mut cnt) = (0u64, 0u64, 0u64, 0u64);
    let mut idx = 0usize;
    while idx < total {
        let x = idx % w as usize;
        let y = idx / w as usize;
        let off = y * stride_eff + x * bpp;
        unsafe {
            sr += *data.add(off + ro) as u64;
            sg += *data.add(off + go) as u64;
            sb += *data.add(off + bo) as u64;
        }
        cnt += 1;
        idx += step;
    }
    if cnt == 0 {
        None
    } else {
        Some([(sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hwdec_failure_messages_are_recognised() {
        assert!(is_hwdec_failure_text("failed to initialize a hardware decoder"));
        assert!(is_hwdec_failure_text("[ffmpeg] avcodec: could not open vaapi device"));
        assert!(is_hwdec_failure_text("hwdec: nvdec is not supported"));
        assert!(!is_hwdec_failure_text("failed to open subtitle file"));
        assert!(!is_hwdec_failure_text("error while decoding frame 100"));
        assert!(!is_hwdec_failure_text("hardware decoding enabled: vaapi"));
    }

    #[test]
    fn colors_are_normalised() {
        assert_eq!(normalize_color("#FFE066"), "#FFE066FF");
        assert_eq!(normalize_color("FFE066AA"), "#FFE066AA");
        assert_eq!(normalize_color("bogus"), "#FFFFFFFF");
    }

    #[test]
    fn short_codec_names() {
        assert_eq!(short_codec("H.264 / AVC / MPEG-4 AVC"), "h264");
        assert_eq!(short_codec("H.265 / HEVC (High Efficiency Video Coding)"), "hevc");
        assert_eq!(short_codec("AV1"), "av1");
        assert_eq!(short_codec("VP9"), "vp9");
    }
}
