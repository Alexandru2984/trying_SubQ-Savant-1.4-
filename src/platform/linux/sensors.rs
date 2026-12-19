//! Unified sensor discovery from `/sys/class/hwmon` and
//! `/sys/class/thermal`.
//!
//! hwmon reports scaled integers: millidegrees, millivolts, milliamps,
//! microwatts, microjoules, milli-percent. They are normalized here.
//! Directory numbers (`hwmon2`) are enumeration artifacts and are never used
//! as device identity.

use std::collections::HashMap;
use std::path::Path;

use crate::model::snapshot::{
    CoolingDeviceSample, SensorCategory, SensorLimit, SensorLimitKind, SensorReading,
};
use crate::model::{Availability, Unit};
use crate::platform::linux::sysfs::{list_dir, read_attr};

/// Upper and lower plausibility bounds for a sensor category, in base units.
/// Readings outside them are marked invalid instead of being clamped.
pub fn plausibility(category: SensorCategory) -> (f64, f64) {
    match category {
        SensorCategory::Temperature => (-100.0, 250.0),
        SensorCategory::Fan => (0.0, 100_000.0),
        SensorCategory::Voltage => (-100.0, 100.0),
        SensorCategory::Current => (-1_000.0, 1_000.0),
        SensorCategory::Power => (-1_000.0, 1_000.0),
        SensorCategory::Energy => (0.0, 1.0e15),
        SensorCategory::Frequency => (0.0, 100.0e9),
        SensorCategory::Utilization => (0.0, 100.0),
        SensorCategory::Humidity => (0.0, 100.0),
        SensorCategory::Other => (f64::MIN, f64::MAX),
    }
}

/// Normalize one raw hwmon value into its base unit.
pub fn normalize(category: SensorCategory, raw: f64) -> Option<(f64, Unit)> {
    if !raw.is_finite() {
        return None;
    }
    let (value, unit) = match category {
        SensorCategory::Temperature => (raw / 1000.0, Unit::Celsius),
        SensorCategory::Fan => (raw, Unit::Rpm),
        SensorCategory::Voltage => (raw / 1000.0, Unit::Volts),
        SensorCategory::Current => (raw / 1000.0, Unit::Amperes),
        SensorCategory::Power => (raw / 1_000_000.0, Unit::Watts),
        SensorCategory::Energy => (raw / 1_000_000.0, Unit::Joules),
        SensorCategory::Frequency => (raw, Unit::Hertz),
        SensorCategory::Utilization => (raw, Unit::Percent),
        SensorCategory::Humidity => (raw / 1000.0, Unit::Percent),
        SensorCategory::Other => (raw, Unit::Count),
    };
    let (low, high) = plausibility(category);
    if value.is_finite() && value >= low && value <= high {
        Some((value, unit))
    } else {
        None
    }
}

fn category_for(prefix: &str) -> Option<SensorCategory> {
    match prefix {
        "temp" => Some(SensorCategory::Temperature),
        "fan" => Some(SensorCategory::Fan),
        "in" => Some(SensorCategory::Voltage),
        "curr" => Some(SensorCategory::Current),
        "power" => Some(SensorCategory::Power),
        "energy" => Some(SensorCategory::Energy),
        "freq" => Some(SensorCategory::Frequency),
        "humidity" => Some(SensorCategory::Humidity),
        _ => None,
    }
}

fn default_label(category: SensorCategory, index: u32) -> String {
    let base = match category {
        SensorCategory::Temperature => "Temperature",
        SensorCategory::Fan => "Fan",
        SensorCategory::Voltage => "Voltage",
        SensorCategory::Current => "Current",
        SensorCategory::Power => "Power",
        SensorCategory::Energy => "Energy",
        SensorCategory::Frequency => "Frequency",
        SensorCategory::Utilization => "Utilization",
        SensorCategory::Humidity => "Humidity",
        SensorCategory::Other => "Sensor",
    };
    format!("{base} {index}")
}

fn availability_for(error: &std::io::Error) -> Availability {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        Availability::PermissionRestricted
    } else {
        Availability::TemporarilyUnavailable
    }
}

/// Stable discriminator for a hwmon chip derived from its device topology
/// (for example a PCI address or an i2c address), never from the hwmon number.
fn device_discriminator(dir: &Path) -> Option<String> {
    let link = std::fs::read_link(dir.join("device")).ok()?;
    let target = if link.is_absolute() {
        link
    } else {
        dir.join(link)
    };
    let canonical = std::fs::canonicalize(&target).unwrap_or(target);
    let text = canonical.to_string_lossy();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    Some(format!("{hash:016x}"))
}

/// Parse a hwmon attribute file name into `(prefix, index, suffix)`.
fn split_attribute(name: &str) -> Option<(&str, u32, &str)> {
    let digit_index = name.find(|c: char| c.is_ascii_digit())?;
    let (prefix, rest) = name.split_at(digit_index);
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let index: u32 = digits.parse().ok()?;
    let suffix = rest[digits.len()..].strip_prefix('_')?;
    Some((prefix, index, suffix))
}

#[derive(Debug, Default)]
pub struct HwmonChipSample {
    pub readings: Vec<SensorReading>,
    pub limits: Vec<SensorLimit>,
}

/// Collect every supported sensor and kernel-reported limit from one hwmon
/// chip directory.
pub fn collect_hwmon_chip(dir: &Path, timestamp_ms: u64) -> HwmonChipSample {
    let chip = read_attr(dir.join("name"))
        .ok()
        .flatten()
        .unwrap_or_else(|| "hwmon".to_string());
    let chip_key = match device_discriminator(dir) {
        Some(discriminator) => format!("{chip}@{discriminator}"),
        None => chip.clone(),
    };
    let mut entries = list_dir(dir);
    entries.sort();

    // Prefer averaged power when a driver exposes both average and input.
    let has_power_average = entries.iter().any(|name| {
        split_attribute(name)
            .is_some_and(|(prefix, _, suffix)| prefix == "power" && suffix == "average")
    });

    let mut readings = Vec::new();
    let mut limits = Vec::new();
    let mut seen: HashMap<String, u32> = HashMap::new();
    for entry in &entries {
        let Some((prefix, index, suffix)) = split_attribute(entry) else {
            continue;
        };
        if prefix == "power" && has_power_average && suffix == "input" {
            continue;
        }
        if suffix != "input" && !(prefix == "power" && suffix == "average") {
            continue;
        }

        // Direct percentage attributes exposed by GPU drivers.
        let (category, label_default) = if prefix == "gpu" || prefix == "mem" {
            continue;
        } else if let Some(category) = category_for(prefix) {
            (category, default_label(category, index))
        } else {
            continue;
        };

        let label = read_attr(dir.join(format!("{prefix}{index}_label")))
            .ok()
            .flatten()
            .filter(|label| !label.is_empty())
            .unwrap_or(label_default);
        let path = dir.join(entry);
        let source = path.display().to_string();
        let (availability, value, unit) = match read_attr(&path) {
            Ok(Some(text)) => match text.parse::<f64>() {
                Ok(raw) => match normalize(category, raw) {
                    Some((value, unit)) => (Availability::Available, Some(value), unit),
                    None => (Availability::InvalidReading, None, unit_for(category)),
                },
                Err(_) => (Availability::InvalidReading, None, unit_for(category)),
            },
            Ok(None) => (
                Availability::TemporarilyUnavailable,
                None,
                unit_for(category),
            ),
            Err(error) => (availability_for(&error), None, unit_for(category)),
        };
        let base_id = format!("{chip_key}:{}:{label}", category.label_key());
        let count = seen.entry(base_id.clone()).or_insert(0);
        *count += 1;
        let id = if *count == 1 {
            base_id
        } else {
            format!("{base_id}#{count}")
        };
        let sensor_id = id.clone();
        readings.push(SensorReading {
            id,
            chip: chip.clone(),
            device: Some(chip.clone()),
            label: label.clone(),
            category,
            unit,
            availability,
            value,
            source,
            timestamp_ms,
        });
        if category == SensorCategory::Temperature {
            for (suffix, kind) in [
                ("max", SensorLimitKind::Max),
                ("crit", SensorLimitKind::Critical),
            ] {
                let limit_path = dir.join(format!("{prefix}{index}_{suffix}"));
                if !limit_path.exists() {
                    continue;
                }
                let (limit_availability, limit_value) = match read_attr(&limit_path) {
                    Ok(Some(text)) => match text.parse::<f64>() {
                        Ok(raw) => match normalize(SensorCategory::Temperature, raw) {
                            Some((value, _)) => (Availability::Available, Some(value)),
                            None => (Availability::InvalidReading, None),
                        },
                        Err(_) => (Availability::InvalidReading, None),
                    },
                    Ok(None) => (Availability::TemporarilyUnavailable, None),
                    Err(error) => (availability_for(&error), None),
                };
                limits.push(SensorLimit {
                    sensor_id: sensor_id.clone(),
                    chip: chip.clone(),
                    label: label.clone(),
                    kind,
                    unit: Unit::Celsius,
                    value: limit_value,
                    availability: limit_availability,
                    source: limit_path.display().to_string(),
                    timestamp_ms,
                });
            }
        }
    }

    // GPU busy percentages have no index and a direct percent unit.
    for (attribute, label) in [
        ("gpu_busy_percent", "GPU busy"),
        ("mem_busy_percent", "Memory busy"),
    ] {
        let path = dir.join(attribute);
        if !path.exists() {
            continue;
        }
        let (availability, value) = match read_attr(&path) {
            Ok(Some(text)) => match text.parse::<f64>() {
                Ok(raw) if (0.0..=100.0).contains(&raw) => (Availability::Available, Some(raw)),
                _ => (Availability::InvalidReading, None),
            },
            Ok(None) => (Availability::TemporarilyUnavailable, None),
            Err(error) => (availability_for(&error), None),
        };
        readings.push(SensorReading {
            id: format!("{chip_key}:utilization:{label}"),
            chip: chip.clone(),
            device: Some(chip.clone()),
            label: label.to_string(),
            category: SensorCategory::Utilization,
            unit: Unit::Percent,
            availability,
            value,
            source: path.display().to_string(),
            timestamp_ms,
        });
    }
    HwmonChipSample { readings, limits }
}

fn unit_for(category: SensorCategory) -> Unit {
    match category {
        SensorCategory::Temperature => Unit::Celsius,
        SensorCategory::Fan => Unit::Rpm,
        SensorCategory::Voltage => Unit::Volts,
        SensorCategory::Current => Unit::Amperes,
        SensorCategory::Power => Unit::Watts,
        SensorCategory::Energy => Unit::Joules,
        SensorCategory::Frequency => Unit::Hertz,
        SensorCategory::Utilization | SensorCategory::Humidity => Unit::Percent,
        SensorCategory::Other => Unit::Count,
    }
}

/// Collect thermal-zone temperatures (millidegrees) without duplicating them
/// into a claimed package temperature.
pub fn collect_thermal_zones(root: &Path, timestamp_ms: u64) -> Vec<SensorReading> {
    let mut readings = Vec::new();
    for zone in list_dir(root) {
        if !zone.starts_with("thermal_zone") {
            continue;
        }
        let base = root.join(&zone);
        let zone_type = read_attr(base.join("type"))
            .ok()
            .flatten()
            .unwrap_or_else(|| zone.clone());
        let path = base.join("temp");
        let (availability, value) = match read_attr(&path) {
            Ok(Some(text)) => match text.parse::<f64>() {
                Ok(raw) => match normalize(SensorCategory::Temperature, raw) {
                    Some((value, _)) => (Availability::Available, Some(value)),
                    None => (Availability::InvalidReading, None),
                },
                Err(_) => (Availability::InvalidReading, None),
            },
            Ok(None) => (Availability::TemporarilyUnavailable, None),
            Err(error) => (availability_for(&error), None),
        };
        readings.push(SensorReading {
            id: format!("thermal:{zone_type}:{zone}"),
            chip: "thermal".to_string(),
            device: Some(zone_type.clone()),
            label: zone_type,
            category: SensorCategory::Temperature,
            unit: Unit::Celsius,
            availability,
            value,
            source: path.display().to_string(),
            timestamp_ms,
        });
    }
    readings
}

/// Ensure sensor identifiers are unique across the whole scan. Two identical
/// chips (for example two RAM modules with the same driver and label) would
/// otherwise collide in history and exports.
pub fn dedupe_ids(readings: &mut [SensorReading]) {
    let mut seen: HashMap<String, u32> = HashMap::new();
    for reading in readings.iter_mut() {
        let count = seen.entry(reading.id.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            reading.id = format!("{}#{}", reading.id, *count);
        }
    }
}

/// Thermal trip points reported by the kernel. These are device-reported
/// limits, not HardwareScope safety recommendations.
pub fn collect_thermal_limits_from(root: &Path) -> Vec<crate::model::snapshot::ThermalLimit> {
    let mut limits = Vec::new();
    for zone in list_dir(root) {
        if !zone.starts_with("thermal_zone") {
            continue;
        }
        let base = root.join(&zone);
        let zone_name = read_attr(base.join("type"))
            .ok()
            .flatten()
            .unwrap_or_else(|| zone.clone());
        let mut entries = list_dir(&base);
        entries.sort();
        for entry in entries {
            let Some(index) = entry
                .strip_prefix("trip_point_")
                .and_then(|rest| rest.strip_suffix("_temp"))
            else {
                continue;
            };
            let celsius = read_attr(base.join(&entry))
                .ok()
                .flatten()
                .and_then(|text| text.parse::<f64>().ok())
                .map(|milli| milli / 1000.0)
                .filter(|value| value.is_finite() && (-100.0..=300.0).contains(value));
            let kind = read_attr(base.join(format!("trip_point_{index}_type")))
                .ok()
                .flatten()
                .unwrap_or_else(|| format!("trip {index}"));
            limits.push(crate::model::snapshot::ThermalLimit {
                zone: zone_name.clone(),
                kind,
                celsius,
            });
        }
    }
    limits
}

#[derive(Debug, Default)]
pub struct SensorSample {
    pub readings: Vec<SensorReading>,
    pub limits: Vec<SensorLimit>,
    pub cooling_devices: Vec<CoolingDeviceSample>,
}

/// Read-only thermal cooling-device state from `/sys/class/thermal`.
pub fn collect_cooling_devices_from(root: &Path) -> Vec<CoolingDeviceSample> {
    let mut entries = list_dir(root);
    entries.sort();
    let mut devices = Vec::new();
    for entry in entries
        .into_iter()
        .filter(|entry| entry.starts_with("cooling_device"))
        .take(64)
    {
        let base = root.join(&entry);
        let mut permission_denied = false;
        let mut read_value = |name: &str| match read_attr(base.join(name)) {
            Ok(Some(text)) => text.trim().parse::<u32>().ok(),
            Ok(None) => None,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::PermissionDenied {
                    permission_denied = true;
                }
                None
            }
        };
        let kind = read_attr(base.join("type"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let max_state = read_value("max_state");
        let current_state = read_value("cur_state");
        if kind.is_empty() && max_state.is_none() && current_state.is_none() && !permission_denied {
            continue;
        }
        devices.push(CoolingDeviceSample {
            name: entry,
            kind,
            max_state,
            current_state,
            availability: if max_state.is_some() || current_state.is_some() {
                Availability::Available
            } else if permission_denied {
                Availability::PermissionRestricted
            } else {
                Availability::Unsupported
            },
            source: base.display().to_string(),
        });
    }
    devices
}

/// Stateless sensor collector (statistics are kept by the history layer).
#[derive(Debug, Default)]
pub struct SensorCollector;

impl SensorCollector {
    pub fn new() -> Self {
        Self
    }

    pub fn sample(&mut self, timestamp_ms: u64) -> SensorSample {
        let mut readings = Vec::new();
        let mut limits = Vec::new();
        let mut chips = list_dir("/sys/class/hwmon");
        // Deterministic order keeps occurrence-based identifiers stable.
        chips.sort();
        for entry in chips {
            let sample =
                collect_hwmon_chip(&Path::new("/sys/class/hwmon").join(entry), timestamp_ms);
            readings.extend(sample.readings);
            limits.extend(sample.limits);
        }
        readings.extend(collect_thermal_zones(
            Path::new("/sys/class/thermal"),
            timestamp_ms,
        ));
        dedupe_ids(&mut readings);
        let cooling_devices = collect_cooling_devices_from(Path::new("/sys/class/thermal"));
        SensorSample {
            readings,
            limits,
            cooling_devices,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, contents) in files {
            fs::write(dir.path().join(name), contents).unwrap();
        }
        dir
    }

    #[test]
    fn temperature_limits_are_bounded_and_linked_to_the_sensor() {
        let dir = fixture(&[
            ("name", "coretemp\n"),
            ("temp1_label", "Package id 0\n"),
            ("temp1_input", "55000\n"),
            ("temp1_max", "85000\n"),
            ("temp1_crit", "100000\n"),
        ]);
        let sample = collect_hwmon_chip(dir.path(), 42);
        assert_eq!(sample.readings.len(), 1);
        assert_eq!(sample.limits.len(), 2);
        assert!(
            sample
                .limits
                .iter()
                .all(|limit| limit.sensor_id == sample.readings[0].id)
        );
        let max = sample
            .limits
            .iter()
            .find(|limit| limit.kind == SensorLimitKind::Max)
            .unwrap();
        assert_eq!(max.value, Some(85.0));
        assert_eq!(max.unit, Unit::Celsius);
        let critical = sample
            .limits
            .iter()
            .find(|limit| limit.kind == SensorLimitKind::Critical)
            .unwrap();
        assert_eq!(critical.value, Some(100.0));
        assert_eq!(critical.timestamp_ms, 42);
    }

    #[test]
    fn cooling_devices_are_read_without_writes() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        for (device, kind, max, current) in [
            ("cooling_device0", "Processor", "10", "3"),
            ("cooling_device1", "Fan", "5", "0"),
        ] {
            let base = dir.path().join(device);
            fs::create_dir_all(&base).unwrap();
            fs::write(base.join("type"), kind).unwrap();
            fs::write(base.join("max_state"), max).unwrap();
            fs::write(base.join("cur_state"), current).unwrap();
        }
        let devices = collect_cooling_devices_from(dir.path());
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].kind, "Processor");
        assert_eq!(devices[0].utilization_percent(), Some(30.0));
        assert_eq!(devices[1].kind, "Fan");
        assert_eq!(devices[1].utilization_percent(), Some(0.0));
        assert_eq!(devices[0].availability, Availability::Available);
    }

    #[test]
    fn normalizes_scaled_hwmon_units() {
        assert_eq!(
            normalize(SensorCategory::Temperature, 42_500.0),
            Some((42.5, Unit::Celsius))
        );
        assert_eq!(
            normalize(SensorCategory::Voltage, 1200.0),
            Some((1.2, Unit::Volts))
        );
        assert_eq!(
            normalize(SensorCategory::Power, 15_500_000.0),
            Some((15.5, Unit::Watts))
        );
        assert_eq!(
            normalize(SensorCategory::Fan, 1800.0),
            Some((1800.0, Unit::Rpm))
        );
        assert_eq!(
            normalize(SensorCategory::Humidity, 45_000.0),
            Some((45.0, Unit::Percent))
        );
    }

    #[test]
    fn negative_temperatures_and_voltages_are_preserved() {
        assert_eq!(
            normalize(SensorCategory::Temperature, -5_000.0),
            Some((-5.0, Unit::Celsius))
        );
        assert_eq!(
            normalize(SensorCategory::Voltage, -12_000.0),
            Some((-12.0, Unit::Volts))
        );
    }

    #[test]
    fn implausible_and_non_finite_values_are_rejected() {
        assert_eq!(normalize(SensorCategory::Temperature, 999_000.0), None);
        assert_eq!(normalize(SensorCategory::Fan, -10.0), None);
        assert_eq!(normalize(SensorCategory::Utilization, 101.0), None);
        assert_eq!(normalize(SensorCategory::Temperature, f64::NAN), None);
    }

    #[test]
    fn collects_chip_with_labels_and_stable_ids() {
        let dir = fixture(&[
            ("name", "coretemp\n"),
            ("temp1_input", "45000\n"),
            ("temp1_label", "Package id 0\n"),
            ("temp2_input", "-5000\n"),
            ("fan1_input", "1200\n"),
            ("in0_input", "1200\n"),
            ("power1_average", "2500000\n"),
            ("power1_input", "9999999\n"),
            ("temp1_max", "100000\n"),
            ("temp1_crit_alarm", "0\n"),
        ]);
        let readings = collect_hwmon_chip(dir.path(), 123).readings;
        assert_eq!(readings.len(), 5, "{readings:#?}");
        let package = readings
            .iter()
            .find(|reading| reading.label == "Package id 0")
            .expect("labeled temperature");
        assert_eq!(package.value, Some(45.0));
        assert_eq!(
            package.id,
            "coretemp:sensor.category.temperature:Package id 0"
        );
        let second = readings
            .iter()
            .find(|reading| {
                reading.category == SensorCategory::Temperature && reading.label != "Package id 0"
            })
            .unwrap();
        assert_eq!(second.value, Some(-5.0));
        let power = readings
            .iter()
            .find(|r| r.category == SensorCategory::Power)
            .unwrap();
        assert_eq!(power.value, Some(2.5));
        assert!(!package.id.contains("hwmon"));
    }

    #[test]
    fn malformed_value_is_invalid_not_zero() {
        let dir = fixture(&[("name", "test\n"), ("temp1_input", "garbage\n")]);
        let readings = collect_hwmon_chip(dir.path(), 1).readings;
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].availability, Availability::InvalidReading);
        assert_eq!(readings[0].value, None);
    }

    #[test]
    fn duplicate_labels_get_unique_ids() {
        let dir = fixture(&[
            ("name", "chip\n"),
            ("temp1_input", "10000\n"),
            ("temp2_input", "20000\n"),
        ]);
        let readings = collect_hwmon_chip(dir.path(), 1).readings;
        assert_eq!(readings.len(), 2);
        assert_ne!(readings[0].id, readings[1].id);
    }

    #[test]
    fn device_topology_disambiguates_identical_chips() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        for (dir, target) in [(&left, "i2c-1/1-0050"), (&right, "i2c-1/1-0051")] {
            std::fs::write(dir.path().join("name"), "spd5118\n").unwrap();
            std::fs::write(dir.path().join("temp1_input"), "40000\n").unwrap();
            let target_dir = dir.path().join("device-target");
            std::fs::create_dir_all(&target_dir).unwrap();
            std::fs::write(target_dir.join("marker"), target).unwrap();
            std::os::unix::fs::symlink("device-target", dir.path().join("device")).unwrap();
        }
        let first = collect_hwmon_chip(left.path(), 1).readings;
        let second = collect_hwmon_chip(right.path(), 1).readings;
        assert_ne!(first[0].id, second[0].id);
        assert!(first[0].id.contains('@'));
        assert!(!first[0].id.contains("hwmon"));
        // Stable across repeated scans in a different order.
        let again = collect_hwmon_chip(left.path(), 2).readings;
        assert_eq!(first[0].id, again[0].id);
    }

    #[test]
    fn identical_chips_across_directories_get_unique_ids() {
        let mut readings: Vec<SensorReading> = ["a", "b", "c"]
            .into_iter()
            .map(|_| SensorReading {
                id: "spd5118:sensor.category.temperature:Temperature 1".to_string(),
                chip: "spd5118".to_string(),
                device: None,
                label: "Temperature 1".to_string(),
                category: SensorCategory::Temperature,
                unit: Unit::Celsius,
                availability: Availability::Available,
                value: Some(40.0),
                source: "test".to_string(),
                timestamp_ms: 0,
            })
            .collect();
        dedupe_ids(&mut readings);
        assert_eq!(
            readings[0].id,
            "spd5118:sensor.category.temperature:Temperature 1"
        );
        assert!(readings[1].id.ends_with("#2"));
        assert!(readings[2].id.ends_with("#3"));
        let unique: std::collections::HashSet<&str> =
            readings.iter().map(|reading| reading.id.as_str()).collect();
        assert_eq!(unique.len(), 3);
    }

    #[test]
    fn thermal_trip_points_are_reported_not_invented() {
        let dir = tempfile::tempdir().unwrap();
        let zone = dir.path().join("thermal_zone0");
        std::fs::create_dir_all(&zone).unwrap();
        std::fs::write(zone.join("type"), "x86_pkg_temp\n").unwrap();
        std::fs::write(zone.join("trip_point_0_temp"), "100000\n").unwrap();
        std::fs::write(zone.join("trip_point_0_type"), "critical\n").unwrap();
        std::fs::write(zone.join("trip_point_1_temp"), "85000\n").unwrap();
        std::fs::write(zone.join("trip_point_1_type"), "passive\n").unwrap();
        let limits = collect_thermal_limits_from(dir.path());
        assert_eq!(limits.len(), 2);
        assert_eq!(limits[0].zone, "x86_pkg_temp");
        assert_eq!(limits[0].kind, "critical");
        assert_eq!(limits[0].celsius, Some(100.0));
        assert_eq!(limits[1].celsius, Some(85.0));
    }

    #[test]
    fn thermal_zones_are_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let zone = dir.path().join("thermal_zone0");
        fs::create_dir(&zone).unwrap();
        fs::write(zone.join("type"), "x86_pkg_temp\n").unwrap();
        fs::write(zone.join("temp"), "48000\n").unwrap();
        let readings = collect_thermal_zones(dir.path(), 1);
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].value, Some(48.0));
        assert_eq!(readings[0].label, "x86_pkg_temp");
        assert_eq!(readings[0].source, zone.join("temp").display().to_string());
    }

    #[test]
    fn attribute_names_are_parsed_strictly() {
        assert_eq!(split_attribute("temp1_input"), Some(("temp", 1, "input")));
        assert_eq!(
            split_attribute("power12_average"),
            Some(("power", 12, "average"))
        );
        assert_eq!(split_attribute("name"), None);
        assert_eq!(split_attribute("tempX_input"), None);
    }
}
