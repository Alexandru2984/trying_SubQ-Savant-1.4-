//! Platform-specific hardware access.
//!
//! Collectors are strictly read-only and are isolated from the UI so that
//! parsing and calculations can be tested with synthetic fixtures.

#[cfg(target_os = "linux")]
pub mod linux;
