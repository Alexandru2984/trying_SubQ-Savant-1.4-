//! A single, self-describing measured value.

use super::{Availability, Unit};
use serde::{Deserialize, Serialize};

/// How a value was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    /// Read directly from a hardware interface at this moment.
    Instantaneous,
    /// A monotonically increasing kernel counter.
    Cumulative,
    /// Computed from counters over a monotonic time interval.
    DerivedRate,
    /// Static inventory property (model, capacity, ...).
    StaticInventory,
    /// Estimated or averaged from other measurements.
    Estimated,
    /// Reported by a vendor library such as NVML.
    VendorReported,
}

impl MetricKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Instantaneous => "instantaneous",
            Self::Cumulative => "cumulative",
            Self::DerivedRate => "derived_rate",
            Self::StaticInventory => "static_inventory",
            Self::Estimated => "estimated",
            Self::VendorReported => "vendor_reported",
        }
    }
}

/// One metric with provenance and explicit availability.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metric {
    /// Stable identifier, independent of device enumeration order.
    pub id: String,
    /// Owning device identifier, if any.
    pub device: Option<String>,
    /// Human-readable label.
    pub label: String,
    /// Interface the value came from, for provenance.
    pub source: String,
    pub unit: Unit,
    pub kind: MetricKind,
    pub availability: Availability,
    /// Present only when `availability == Available` and the reading is finite.
    pub value: Option<f64>,
    /// Unix milliseconds when the sample was taken.
    pub timestamp_ms: u64,
}

impl Metric {
    /// Build a metric from an optional reading.
    ///
    /// Non-finite values are rejected instead of being displayed as numbers.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        unit: Unit,
        kind: MetricKind,
        source: impl Into<String>,
        reading: Option<f64>,
        timestamp_ms: u64,
    ) -> Self {
        let (availability, value) = match reading {
            Some(value) if value.is_finite() => (Availability::Available, Some(value)),
            Some(_) => (Availability::InvalidReading, None),
            None => (Availability::Unsupported, None),
        };
        Self {
            id: id.into(),
            device: None,
            label: label.into(),
            source: source.into(),
            unit,
            kind,
            availability,
            value,
            timestamp_ms,
        }
    }

    /// An explicitly unavailable metric.
    pub fn unavailable(
        id: impl Into<String>,
        label: impl Into<String>,
        unit: Unit,
        kind: MetricKind,
        source: impl Into<String>,
        availability: Availability,
        timestamp_ms: u64,
    ) -> Self {
        // The group a value belongs to can be readable without this value.
        let availability = match availability {
            Availability::Available => Availability::Unsupported,
            other => other,
        };
        Self {
            id: id.into(),
            device: None,
            label: label.into(),
            source: source.into(),
            unit,
            kind,
            availability,
            value: None,
            timestamp_ms,
        }
    }

    pub fn with_device(mut self, device: impl Into<String>) -> Self {
        self.device = Some(device.into());
        self
    }

    /// Value formatted for display, or the availability state as text.
    pub fn display_value(&self) -> String {
        match (self.availability, self.value) {
            (Availability::Available, Some(value)) => self.unit.format(value),
            (state, _) => state.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_reading_is_not_zero() {
        let metric = Metric::new(
            "cpu.temp",
            "CPU temperature",
            Unit::Celsius,
            MetricKind::Instantaneous,
            "test",
            None,
            1,
        );
        assert_eq!(metric.availability, Availability::Unsupported);
        assert_eq!(metric.value, None);
        assert_ne!(metric.display_value(), "0.0 °C");
    }

    #[test]
    fn non_finite_reading_is_invalid() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let metric = Metric::new(
                "x",
                "X",
                Unit::Watts,
                MetricKind::Instantaneous,
                "test",
                Some(bad),
                1,
            );
            assert_eq!(metric.availability, Availability::InvalidReading);
            assert_eq!(metric.value, None);
        }
    }

    #[test]
    fn valid_reading_keeps_precision_until_display() {
        let metric = Metric::new(
            "x",
            "X",
            Unit::Volts,
            MetricKind::Instantaneous,
            "test",
            Some(1.234_567),
            1,
        );
        assert_eq!(metric.value, Some(1.234_567));
        assert_eq!(metric.display_value(), "1.235 V");
    }
}
