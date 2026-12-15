//! Physical units and human-readable formatting.
//!
//! Values are stored in canonical base units (bytes, bytes/second, hertz,
//! degrees Celsius, watts, volts, amperes, revolutions per minute, joules,
//! seconds, percent as 0-100). Kernel interfaces that report milli/micro
//! units are normalized by the collectors before they reach this layer.

use serde::{Deserialize, Serialize};

/// Unit of a stored metric value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Percent,
    Celsius,
    Hertz,
    Watts,
    Volts,
    Amperes,
    Rpm,
    Bytes,
    BytesPerSecond,
    Joules,
    Seconds,
    Count,
    LoadAverage,
    Text,
}

impl Unit {
    /// Stable unit symbol for exports (ASCII where possible).
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Percent => "%",
            Self::Celsius => "°C",
            Self::Hertz => "Hz",
            Self::Watts => "W",
            Self::Volts => "V",
            Self::Amperes => "A",
            Self::Rpm => "RPM",
            Self::Bytes => "B",
            Self::BytesPerSecond => "B/s",
            Self::Joules => "J",
            Self::Seconds => "s",
            Self::Count => "",
            Self::LoadAverage => "",
            Self::Text => "",
        }
    }

    /// Locale-independent key used by the localization layer.
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Percent => "unit.percent",
            Self::Celsius => "unit.celsius",
            Self::Hertz => "unit.hertz",
            Self::Watts => "unit.watts",
            Self::Volts => "unit.volts",
            Self::Amperes => "unit.amperes",
            Self::Rpm => "unit.rpm",
            Self::Bytes => "unit.bytes",
            Self::BytesPerSecond => "unit.bytes_per_second",
            Self::Joules => "unit.joules",
            Self::Seconds => "unit.seconds",
            Self::Count => "unit.count",
            Self::LoadAverage => "unit.load",
            Self::Text => "unit.text",
        }
    }

    /// Format a value for display.
    ///
    /// `value` must already be in this unit's canonical base unit.
    pub fn format(self, value: f64) -> String {
        if !value.is_finite() {
            return "n/a".to_string();
        }
        match self {
            Self::Percent => format!("{value:.1} %"),
            Self::Celsius => format!("{value:.1} °C"),
            Self::Hertz => {
                if value >= 1_000_000_000.0 {
                    format!("{:.2} GHz", value / 1_000_000_000.0)
                } else if value >= 1_000_000.0 {
                    format!("{:.0} MHz", value / 1_000_000.0)
                } else if value >= 1000.0 {
                    format!("{:.2} kHz", value / 1000.0)
                } else {
                    format!("{value:.0} Hz")
                }
            }
            Self::Watts => format!("{value:.2} W"),
            Self::Volts => format!("{value:.3} V"),
            Self::Amperes => format!("{value:.2} A"),
            Self::Rpm => format!("{value:.0} RPM"),
            Self::Bytes => format_bytes(value),
            Self::BytesPerSecond => format!("{}/s", format_bytes(value)),
            Self::Joules => format!("{value:.0} J"),
            Self::Seconds => format_duration(value),
            Self::Count => format_count(value),
            Self::LoadAverage => format!("{value:.2}"),
            Self::Text => String::new(),
        }
    }
}

/// Format a byte count with binary prefixes (KiB, MiB, ...).
pub fn format_bytes(bytes: f64) -> String {
    format_bytes_scaled(bytes, 1024.0, &["B", "KiB", "MiB", "GiB", "TiB", "PiB"])
}

/// Format a byte count with decimal SI prefixes (kB, MB, ...).
pub fn format_bytes_decimal(bytes: f64) -> String {
    format_bytes_scaled(bytes, 1000.0, &["B", "kB", "MB", "GB", "TB", "PB"])
}

fn format_bytes_scaled(bytes: f64, base: f64, units: &[&str]) -> String {
    if !bytes.is_finite() {
        return "n/a".to_string();
    }
    let mut value = bytes.abs();
    let mut index = 0;
    while value >= base && index + 1 < units.len() {
        value /= base;
        index += 1;
    }
    let sign = if bytes < 0.0 { "-" } else { "" };
    if index == 0 {
        format!("{sign}{value:.0} {}", units[index])
    } else {
        format!("{sign}{value:.1} {}", units[index])
    }
}

/// Format a duration in seconds as a compact human-readable string.
pub fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "n/a".to_string();
    }
    let total = seconds.round() as u64;
    let days = total / 86_400;
    let hours = (total % 86_400) / 3_600;
    let minutes = (total % 3_600) / 60;
    let secs = total % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {secs}s")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

fn format_count(value: f64) -> String {
    let rounded = value.round();
    if (value - rounded).abs() < f64::EPSILON * 8.0 {
        format!("{rounded:.0}")
    } else {
        format!("{value:.2}")
    }
}

/// Convert a value reported in thousandths of a base unit.
pub fn from_milli(value: f64) -> f64 {
    value / 1000.0
}

/// Convert a value reported in millionths of a base unit.
pub fn from_micro(value: f64) -> f64 {
    value / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_formatting_uses_binary_prefixes() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(1023.0), "1023 B");
        assert_eq!(format_bytes(1024.0), "1.0 KiB");
        assert_eq!(format_bytes(1024.0 * 1024.0), "1.0 MiB");
        assert_eq!(format_bytes(16.0 * 1024.0 * 1024.0 * 1024.0), "16.0 GiB");
    }

    #[test]
    fn decimal_byte_formatting_uses_si_prefixes() {
        assert_eq!(format_bytes_decimal(999.0), "999 B");
        assert_eq!(format_bytes_decimal(1000.0), "1.0 kB");
        assert_eq!(format_bytes_decimal(1_000_000.0), "1.0 MB");
        assert_eq!(format_bytes_decimal(1_500_000_000.0), "1.5 GB");
        assert_eq!(format_bytes_decimal(f64::NAN), "n/a");
    }

    #[test]
    fn hertz_formatting_picks_scale() {
        assert_eq!(Unit::Hertz.format(4_200_000_000.0), "4.20 GHz");
        assert_eq!(Unit::Hertz.format(3_600_000_000.0), "3.60 GHz");
        assert_eq!(Unit::Hertz.format(800_000.0), "800.00 kHz");
        assert_eq!(Unit::Hertz.format(800_000_000.0), "800 MHz");
    }

    #[test]
    fn milli_and_micro_normalization() {
        assert_eq!(from_milli(42_500.0), 42.5);
        assert_eq!(from_micro(15_000_000.0), 15.0);
        // Negative temperatures are valid and must be preserved.
        assert_eq!(from_milli(-5_000.0), -5.0);
    }

    #[test]
    fn non_finite_values_are_not_formatted_as_numbers() {
        assert_eq!(Unit::Percent.format(f64::NAN), "n/a");
        assert_eq!(Unit::Watts.format(f64::INFINITY), "n/a");
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(59.0), "59s");
        assert_eq!(format_duration(3661.0), "1h 1m 1s");
        assert_eq!(format_duration(90_061.0), "1d 1h 1m");
        assert_eq!(format_duration(-1.0), "n/a");
    }
}
