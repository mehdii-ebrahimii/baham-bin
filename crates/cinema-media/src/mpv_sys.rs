//! Minimal dynamic bindings to the libmpv C API (mpv/client.h).
//!
//! libmpv is loaded at runtime with `libloading`, so building Baham Bin does not require
//! mpv headers or a link-time dependency, and the app reports a clear error when libmpv is
//! not installed instead of failing to start.

#![allow(non_camel_case_types)]

use std::ffi::c_void;
use std::os::raw::{c_char, c_double, c_int, c_ulong};

use libloading::Library;

use crate::MediaError;

pub enum mpv_handle {}

// mpv_format
pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;
pub const MPV_FORMAT_NODE: c_int = 6;
pub const MPV_FORMAT_NODE_ARRAY: c_int = 7;
pub const MPV_FORMAT_NODE_MAP: c_int = 8;
pub const MPV_FORMAT_BYTE_ARRAY: c_int = 9;

// mpv_event_id
pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_COMMAND_REPLY: c_int = 5;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;
pub const MPV_EVENT_QUEUE_OVERFLOW: c_int = 24;

// mpv_end_file_reason
pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;
pub const MPV_END_FILE_REASON_REDIRECT: c_int = 5;

#[repr(C)]
pub struct mpv_node {
    pub u: mpv_node_u,
    pub format: c_int,
}

#[repr(C)]
pub union mpv_node_u {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double_: c_double,
    pub list: *mut mpv_node_list,
    pub ba: *mut mpv_byte_array,
}

#[repr(C)]
pub struct mpv_node_list {
    pub num: c_int,
    pub values: *mut mpv_node,
    pub keys: *mut *mut c_char,
}

#[repr(C)]
pub struct mpv_byte_array {
    pub data: *mut c_void,
    pub size: usize,
}

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_log_message {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
    pub prefix_wrap: u64,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
pub struct mpv_event_client_message {
    pub num_args: c_int,
    pub args: *mut *mut c_char,
}

/// Function table resolved from the loaded libmpv shared library.
pub struct MpvApi {
    pub create: unsafe extern "C" fn() -> *mut mpv_handle,
    pub initialize: unsafe extern "C" fn(*mut mpv_handle) -> c_int,
    pub terminate_destroy: unsafe extern "C" fn(*mut mpv_handle),
    pub set_option_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    pub set_option: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub set_property_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    pub set_property: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub get_property: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub get_property_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> *mut c_char,
    pub free: unsafe extern "C" fn(*mut c_void),
    pub command: unsafe extern "C" fn(*mut mpv_handle, *mut *const c_char) -> c_int,
    pub command_node: unsafe extern "C" fn(*mut mpv_handle, *mut *const c_char, *mut mpv_node) -> c_int,
    pub free_node_contents: unsafe extern "C" fn(*mut mpv_node),
    pub observe_property: unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int,
    pub wait_event: unsafe extern "C" fn(*mut mpv_handle, c_double) -> *mut mpv_event,
    pub error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    pub request_log_messages: unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> c_int,
    pub client_api_version: unsafe extern "C" fn() -> c_ulong,
}

/// The loaded library handle is stored together with the API table so it stays alive for the
/// whole process lifetime (mpv handles may outlive individual engine instances).
struct LoadedApi {
    api: MpvApi,
    _library: Library,
}

static API_INIT: std::sync::OnceLock<Result<LoadedApi, String>> = std::sync::OnceLock::new();

fn library_candidates() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("CINEMA_LIBMPV_PATH") {
        if !p.trim().is_empty() {
            v.push(p);
        }
    }
    if cfg!(target_os = "windows") {
        v.extend(["mpv-2.dll", "libmpv-2.dll", "mpv-1.dll"].iter().map(|s| s.to_string()));
    } else if cfg!(target_os = "macos") {
        v.extend(
            [
                "libmpv.2.dylib",
                "libmpv.1.dylib",
                "libmpv.dylib",
                "/opt/homebrew/lib/libmpv.2.dylib",
                "/opt/homebrew/lib/libmpv.dylib",
                "/usr/local/lib/libmpv.2.dylib",
                "/usr/local/lib/libmpv.dylib",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    } else {
        v.extend(["libmpv.so.2", "libmpv.so.1", "libmpv.so"].iter().map(|s| s.to_string()));
    }
    v
}

unsafe fn load_api() -> Result<LoadedApi, String> {
    let mut last_err = String::new();
    let mut lib_opt: Option<Library> = None;
    let mut loaded_name = String::new();
    for cand in library_candidates() {
        match unsafe { Library::new(&cand) } {
            Ok(lib) => {
                loaded_name = cand;
                lib_opt = Some(lib);
                break;
            }
            Err(e) => last_err = format!("{cand}: {e}"),
        }
    }
    let lib = lib_opt.ok_or_else(|| format!("libmpv not found (last error: {last_err})"))?;

    macro_rules! sym {
        ($name:literal, $ty:ty) => {{
            let s = unsafe { lib.get::<$ty>(concat!($name, "\0").as_bytes()) }
                .map_err(|e| format!("missing symbol {}: {e}", $name))?;
            *s
        }};
    }

    let api = MpvApi {
        create: sym!("mpv_create", unsafe extern "C" fn() -> *mut mpv_handle),
        initialize: sym!("mpv_initialize", unsafe extern "C" fn(*mut mpv_handle) -> c_int),
        terminate_destroy: sym!("mpv_terminate_destroy", unsafe extern "C" fn(*mut mpv_handle)),
        set_option_string: sym!("mpv_set_option_string", unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int),
        set_option: sym!("mpv_set_option", unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int),
        set_property_string: sym!("mpv_set_property_string", unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int),
        set_property: sym!("mpv_set_property", unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int),
        get_property: sym!("mpv_get_property", unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int),
        get_property_string: sym!("mpv_get_property_string", unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> *mut c_char),
        free: sym!("mpv_free", unsafe extern "C" fn(*mut c_void)),
        command: sym!("mpv_command", unsafe extern "C" fn(*mut mpv_handle, *mut *const c_char) -> c_int),
        command_node: sym!("mpv_command_node", unsafe extern "C" fn(*mut mpv_handle, *mut *const c_char, *mut mpv_node) -> c_int),
        free_node_contents: sym!("mpv_free_node_contents", unsafe extern "C" fn(*mut mpv_node)),
        observe_property: sym!("mpv_observe_property", unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int),
        wait_event: sym!("mpv_wait_event", unsafe extern "C" fn(*mut mpv_handle, c_double) -> *mut mpv_event),
        error_string: sym!("mpv_error_string", unsafe extern "C" fn(c_int) -> *const c_char),
        request_log_messages: sym!("mpv_request_log_messages", unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> c_int),
        client_api_version: sym!("mpv_client_api_version", unsafe extern "C" fn() -> c_ulong),
    };

    let _ = loaded_name;
    Ok(LoadedApi { api, _library: lib })
}

pub fn api() -> Result<&'static MpvApi, MediaError> {
    let res = API_INIT.get_or_init(|| unsafe { load_api() });
    match res {
        Ok(loaded) => Ok(&loaded.api),
        Err(e) => Err(MediaError::LibraryUnavailable(e.clone())),
    }
}
