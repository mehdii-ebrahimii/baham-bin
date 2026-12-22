//! # cinema-media
//!
//! Media engine of Baham Bin. This crate knows nothing about networking, sessions or UI.
//! - `mpv` / `mpv_sys`: libmpv adapter loaded dynamically at runtime
//! - `source`: source resolution (local file, direct URL, HLS, DASH) and network probing
//! - `fingerprint`: full BLAKE3 hashes and sampled content fingerprints
//! - `buffer`: adaptive buffer analysis and cache hints

pub mod buffer;
pub mod fingerprint;
pub mod mpv;
pub mod mpv_sys;
pub mod source;

pub use mpv::{EngineEvent, LoadRequest, MpvConfig, MpvEngine, PlayerStatus, TrackInfo, VideoInfo};

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum MediaError {
    #[error("libmpv is not available: {0}")]
    LibraryUnavailable(String),
    #[error("mpv initialisation failed: {0}")]
    Init(String),
    #[error("mpv {op} failed ({code}): {message}")]
    Mpv { op: &'static str, code: i32, message: String },
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("source error: {0}")]
    Source(String),
    #[error("network error: {0}")]
    Network(String),
}

/// Convenience: check whether libmpv can be loaded on this machine.
pub fn libmpv_available() -> bool {
    mpv_sys::api().is_ok()
}

/// Create a ready-to-use engine with the given configuration and start its event thread.
pub fn create_engine(config: &MpvConfig, events: tokio::sync::mpsc::UnboundedSender<EngineEvent>) -> Result<MpvEngine, MediaError> {
    let engine = MpvEngine::create(events)?;
    engine.configure(config)?;
    let engine = engine.initialize()?;
    engine.install_input_bindings(config.input_enabled);
    Ok(engine)
}
