//! Explicit availability states for every measurement.
//!
//! A missing sensor must never be represented as a numerical zero. The UI and
//! exporters render these states as text instead of a value.

use serde::{Deserialize, Serialize};

/// Whether (and why not) a metric currently has a usable value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    /// A value was read successfully.
    Available,
    /// The platform or driver does not expose this measurement.
    Unsupported,
    /// The interface exists but the process may not read it.
    PermissionRestricted,
    /// The device or interface exists but could not be read this time.
    TemporarilyUnavailable,
    /// The last value is older than the acceptable freshness window.
    Stale,
    /// The device disappeared (hot-unplug, driver unload).
    DeviceDisconnected,
    /// The interface returned malformed or physically implausible data.
    InvalidReading,
    /// No sample has been taken yet.
    #[default]
    NotSampled,
    /// The user disabled this metric or group.
    Disabled,
}

impl Availability {
    /// True only when a numeric value is meaningful.
    pub fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }

    /// Short stable identifier used in exports and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unsupported => "unsupported",
            Self::PermissionRestricted => "permission_restricted",
            Self::TemporarilyUnavailable => "temporarily_unavailable",
            Self::Stale => "stale",
            Self::DeviceDisconnected => "device_disconnected",
            Self::InvalidReading => "invalid_reading",
            Self::NotSampled => "not_sampled",
            Self::Disabled => "disabled",
        }
    }
}

impl std::fmt::Display for Availability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_available_is_available() {
        assert!(Availability::Available.is_available());
        for state in [
            Availability::Unsupported,
            Availability::PermissionRestricted,
            Availability::TemporarilyUnavailable,
            Availability::Stale,
            Availability::DeviceDisconnected,
            Availability::InvalidReading,
            Availability::NotSampled,
            Availability::Disabled,
        ] {
            assert!(!state.is_available(), "{state} must not be available");
            assert_ne!(state.as_str(), "0");
        }
    }
}
