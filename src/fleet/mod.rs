//! Optional distributed infrastructure monitoring.
//!
//! The standalone desktop application does not require any of this. A
//! headless agent collects the same telemetry as the desktop through the
//! shared collectors, and an optional self-hosted collector authenticates
//! agents, stores their telemetry and evaluates alerts.
//!
//! Security boundaries:
//! - Agents are read-only and can only submit telemetry, inventory, events and
//!   heartbeats. There is no command, shell, file or service-management channel.
//! - Collector configuration is local; agents cannot change collector state
//!   beyond registering themselves through a single-use enrollment token.
//! - The transport is TLS with server certificate verification backed by a
//!   collector-generated CA. Request bodies are additionally authenticated with
//!   a per-host HMAC-SHA256 key and an anti-replay nonce.

pub mod agent;
pub mod alerts;
pub mod benchmark_auth;
pub mod collector;
pub mod config;
pub mod correlate;
pub mod crypto;
pub mod docker;
pub mod evidence;
pub mod identity;
pub mod management;
pub mod notify;
pub mod protocol;
pub mod report;
pub mod service_health;
pub mod spool;
pub mod storage;
pub mod systemd;
pub mod transport;

pub use protocol::PROTOCOL_VERSION;

/// Version of the multi-host database schema owned by the collector.
pub const FLEET_SCHEMA_VERSION: u32 = 2;
