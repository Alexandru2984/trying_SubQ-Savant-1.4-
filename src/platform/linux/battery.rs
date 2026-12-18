//! Battery and AC-adapter information from `/sys/class/power_supply`.
//!
//! Health and remaining time are explicitly estimates. All accesses are
//! read-only; charge thresholds or power profiles are never changed.

use std::path::Path;

use crate::model::snapshot::BatterySample;
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

fn energy_wh(dir: &Path) -> Option<f64> {
    // energy_* is in microwatt-hours.
    if let Some(micro) = read_parse::<f64>(dir.join("energy_now")) {
        return Some(micro / 1_000_000.0);
    }
    // charge (microampere-hours) * voltage (microvolts) -> watt-hours.
    let charge = read_parse::<f64>(dir.join("charge_now"))?;
    let voltage = read_parse::<f64>(dir.join("voltage_now"))?;
    Some(charge * voltage / 1.0e12)
}

fn energy_full_wh(dir: &Path) -> Option<f64> {
    if let Some(micro) = read_parse::<f64>(dir.join("energy_full")) {
        return Some(micro / 1_000_000.0);
    }
    let charge = read_parse::<f64>(dir.join("charge_full"))?;
    let voltage = read_parse::<f64>(dir.join("voltage_now"))?;
    Some(charge * voltage / 1.0e12)
}

fn design_wh(dir: &Path) -> Option<f64> {
    if let Some(micro) = read_parse::<f64>(dir.join("energy_full_design")) {
        return Some(micro / 1_000_000.0);
    }
    let charge = read_parse::<f64>(dir.join("charge_full_design"))?;
    let voltage = read_parse::<f64>(dir.join("voltage_now"))?;
    Some(charge * voltage / 1.0e12)
}

fn power_w(dir: &Path) -> Option<f64> {
    if let Some(micro) = read_parse::<f64>(dir.join("power_now")) {
        return Some((micro / 1_000_000.0).abs());
    }
    let current = read_parse::<f64>(dir.join("current_now"))?;
    let voltage = read_parse::<f64>(dir.join("voltage_now"))?;
    Some((current * voltage / 1.0e12).abs())
}

/// Estimated remaining time in seconds. Clearly derived, never a guarantee.
pub fn estimate_time_remaining(
    energy_now_wh: Option<f64>,
    energy_full_wh: Option<f64>,
    power_w: Option<f64>,
    status: &str,
) -> Option<f64> {
    let power = power_w?;
    if !power.is_finite() || power < 0.05 {
        return None;
    }
    let now = energy_now_wh?;
    let hours = match status {
        "Discharging" => now / power,
        "Charging" => (energy_full_wh? - now).max(0.0) / power,
        _ => return None,
    };
    (hours.is_finite() && hours >= 0.0).then_some(hours * 3600.0)
}

fn battery_chemistry(dir: &Path) -> Option<String> {
    read_attr(dir.join("technology"))
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
}

/// Read all batteries and the AC-adapter state.
pub fn collect_batteries() -> Vec<BatterySample> {
    let supplies = list_dir("/sys/class/power_supply");
    let ac_online = supplies.iter().find_map(|name| {
        let dir = Path::new("/sys/class/power_supply").join(name);
        let kind = read_attr(dir.join("type")).ok().flatten()?;
        if kind == "Mains" || kind == "USB" || kind == "AC" {
            read_parse::<u64>(dir.join("online")).map(|value| value != 0)
        } else {
            None
        }
    });

    let mut batteries = Vec::new();
    for name in supplies {
        let dir = Path::new("/sys/class/power_supply").join(&name);
        let kind = read_attr(dir.join("type"))
            .ok()
            .flatten()
            .unwrap_or_default();
        if kind != "Battery" {
            continue;
        }
        let status = read_attr(dir.join("status"))
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unknown".to_string());
        let energy_now = energy_wh(&dir);
        let energy_full = energy_full_wh(&dir);
        let design = design_wh(&dir);
        let power = power_w(&dir);
        let capacity = read_parse::<f64>(dir.join("capacity")).or_else(|| {
            let now = energy_now?;
            let full = energy_full?;
            (full > 0.0).then_some((now / full * 100.0).clamp(0.0, 100.0))
        });
        let health = match (energy_full, design) {
            (Some(full), Some(design)) if design > 0.0 && full > 0.0 => {
                Some((full / design * 100.0).min(1000.0))
            }
            _ => None,
        };
        batteries.push(BatterySample {
            name,
            status: status.clone(),
            chemistry: battery_chemistry(&dir),
            capacity_percent: capacity,
            energy_now_wh: energy_now,
            energy_full_wh: energy_full,
            design_wh: design,
            power_w: power,
            voltage_v: read_parse::<f64>(dir.join("voltage_now")).map(|micro| micro / 1_000_000.0),
            current_a: read_parse::<f64>(dir.join("current_now")).map(|micro| micro / 1_000_000.0),
            cycle_count: read_parse(dir.join("cycle_count")),
            health_percent_estimate: health,
            time_remaining_s: estimate_time_remaining(energy_now, energy_full, power, &status),
            ac_online,
        });
    }
    batteries.sort_by(|a, b| a.name.cmp(&b.name));
    batteries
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
    fn battery_chemistry_is_optional_and_verbatim() {
        let dir = fixture(&[("technology", "Li-ion\n")]);
        assert_eq!(battery_chemistry(dir.path()), Some("Li-ion".to_string()));
        let empty = fixture(&[]);
        assert_eq!(battery_chemistry(empty.path()), None);
    }

    #[test]
    fn energy_units_are_microwatt_hours() {
        let dir = fixture(&[("energy_now", "48000000\n"), ("energy_full", "60000000\n")]);
        assert_eq!(energy_wh(dir.path()), Some(48.0));
        assert_eq!(energy_full_wh(dir.path()), Some(60.0));
    }

    #[test]
    fn charge_and_voltage_are_converted_to_energy() {
        // 4 000 000 uAh * 12 000 000 uV = 48 Wh
        let dir = fixture(&[("charge_now", "4000000\n"), ("voltage_now", "12000000\n")]);
        assert_eq!(energy_wh(dir.path()), Some(48.0));
    }

    #[test]
    fn health_is_an_estimate_from_full_and_design() {
        let dir = fixture(&[
            ("energy_full", "45000000\n"),
            ("energy_full_design", "60000000\n"),
        ]);
        let full = energy_full_wh(dir.path()).unwrap();
        let design = design_wh(dir.path()).unwrap();
        assert!((full / design * 100.0 - 75.0).abs() < 1e-9);
    }

    #[test]
    fn time_remaining_requires_positive_power() {
        assert_eq!(
            estimate_time_remaining(Some(50.0), Some(60.0), Some(10.0), "Discharging"),
            Some(5.0 * 3600.0)
        );
        assert_eq!(
            estimate_time_remaining(Some(50.0), Some(60.0), Some(10.0), "Charging"),
            Some(3600.0)
        );
        assert_eq!(
            estimate_time_remaining(Some(50.0), Some(60.0), Some(0.0), "Discharging"),
            None
        );
        assert_eq!(
            estimate_time_remaining(Some(50.0), Some(60.0), Some(10.0), "Full"),
            None
        );
        // No division by zero.
        assert_eq!(
            estimate_time_remaining(None, None, None, "Discharging"),
            None
        );
    }
}
