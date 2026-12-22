//! # cinema-net
//!
//! Private networking for Baham Bin. Nothing in this crate controls the player directly: it
//! only moves validated protocol envelopes, manages tokens, talks to the Tailscale CLI and
//! discovers LAN interfaces.
//!
//! - `tailscale`: read-only wrapper around the installed Tailscale CLI
//! - `lan`: interface discovery and bind-address policy (never 0.0.0.0)
//! - `server`: embedded axum WebSocket sync server
//! - `client`: WebSocket client with reconnect/backoff/heartbeats

pub mod client;
pub mod lan;
pub mod server;
pub mod tailscale;

pub use client::{build_ws_url, spawn_client, validate_ws_url, ClientConfig, ClientCtl, ClientEvent, ClientHandle};
pub use lan::{is_allowed_bind_ip, lan_interfaces, list_interfaces, tailscale_interfaces, LocalInterface};
pub use server::{start_server, CredentialStatus, ServerConfig, ServerCtl, ServerEvent, ServerHandle, TokenCheck, TokenStore, DEFAULT_PORT};
pub use tailscale::{NetcheckSummary, PingResult, PingRoute, TailscaleCli, TailscaleDevice, TailscaleState, TailscaleStatus};

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum NetError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("refusing to bind: {0}")]
    BindRefused(String),
    #[error("bind failed: {0}")]
    Bind(String),
}
