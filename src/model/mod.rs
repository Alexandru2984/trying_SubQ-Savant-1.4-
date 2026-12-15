//! Generic metric and snapshot models shared by collectors, UI and exporters.

pub mod availability;
pub mod devices;
pub mod metric;
pub mod snapshot;
pub mod units;

pub use availability::Availability;
pub use metric::{Metric, MetricKind};
pub use units::Unit;

/// Current Unix time in milliseconds.
pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
