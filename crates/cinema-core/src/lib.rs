//! # cinema-core
//!
//! Pure, UI-free and network-free heart of Baham Bin (Private Shared Cinema):
//! - `clock`: wall/monotonic Clock Manager
//! - `protocol`: versioned, transport-independent message protocol + replay guards
//! - `state`: authoritative playback state and predictive timeline
//! - `statemachine`: explicit session and player state machines
//! - `sync`: shared clock estimation, drift control, ready barrier, scheduled commands,
//!   and the playback follower that turns authoritative state into player commands
//! - `session`: host authority (intents, permissions, barriers, buffering policy)
//! - `manual`: offline Manual Time Sync (time contract, sync code, offline timeline)
//! - `media`: media descriptors and content matching
//! - `security`: tokens, URL/SSRF validation, rate limiting, redaction
//! - `diagnostics`: rolling metrics for the diagnostics panel

pub mod clock;
pub mod diagnostics;
pub mod ids;
pub mod manual;
pub mod media;
pub mod protocol;
pub mod security;
pub mod session;
pub mod state;
pub mod statemachine;
pub mod sync;

pub use protocol::{BufferingPolicy, ControlMode, Envelope, Message, Role};
pub use state::{PlaybackPhase, PlaybackState, ScheduledCommand, TimelineSegment};
pub use statemachine::{PlayerPhase, SessionPhase};
