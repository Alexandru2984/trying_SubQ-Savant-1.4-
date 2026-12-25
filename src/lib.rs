//! HardwareScope core library: hardware discovery, telemetry, history,
//! benchmarking and reporting, independent of the graphical interface.

pub mod alerts;
pub mod analytics;
pub mod anomaly;
pub mod assistant;
pub mod backup;
pub mod baseline;
pub mod battery_state;
pub mod bench_suite;
pub mod benchmark;
pub mod campaign;
pub mod config;
pub mod configuration;
pub mod correlation;
pub mod destination;
pub mod diagnosis;
pub mod diagnostics;
pub mod doctor;
pub mod efficiency;
pub mod energy;
pub mod energy_diagnosis;
pub mod energy_evaluation;
pub mod energy_profile;
pub mod evaluation;
pub mod evidence;
pub mod exchange;
pub mod export;
pub mod file_io;
pub mod filesystem_state;
pub mod firmware;
pub mod fleet;
#[cfg(feature = "gpu-compute")]
pub mod gpu_compute;
pub mod health;
pub mod history;
pub mod hypothesis;
pub mod i18n;
pub mod incident;
pub mod inventory;
pub mod investigation;
pub mod metrics;
pub mod model;
pub mod network_state;
pub mod pcie_link;
pub mod perf;
pub mod platform;
pub mod process_history;
pub mod profile;
pub mod profile_lock;
pub mod replay;
pub mod report;
pub mod sampling;
pub mod snapshot;
pub mod storage;
pub mod system_events;
pub mod text;
pub mod thermal;
pub mod topology;
#[cfg(feature = "desktop")]
pub mod tray;
pub mod trends;
pub mod ui_state;
pub mod usb_state;

/// Application version as declared in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
