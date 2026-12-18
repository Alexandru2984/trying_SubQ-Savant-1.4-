//! HardwareScope core library: hardware discovery, telemetry, history,
//! benchmarking and reporting, independent of the graphical interface.

pub mod alerts;
pub mod analytics;
pub mod backup;
pub mod bench_suite;
pub mod benchmark;
pub mod config;
pub mod correlation;
pub mod destination;
pub mod diagnostics;
pub mod export;
#[cfg(feature = "gpu-compute")]
pub mod gpu_compute;
pub mod history;
pub mod i18n;
pub mod inventory;
pub mod metrics;
pub mod model;
pub mod platform;
pub mod process_history;
pub mod profile_lock;
pub mod report;
pub mod sampling;
pub mod snapshot;
pub mod storage;
pub mod text;
pub mod tray;
pub mod ui_state;

/// Application version as declared in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
