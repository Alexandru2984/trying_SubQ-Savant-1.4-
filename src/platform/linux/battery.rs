//! Battery and AC-adapter information from `/sys/class/power_supply`.
//!
//! Health and remaining time are explicitly estimates. All accesses are
//! read-only; charge thresholds or power profiles are never changed.

use std::path::Path;

use crate::model::snapshot::BatterySample;
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// Charge (microampere-hours) times voltage (microvolts) in watt-hours. The
/// design voltage is preferred: the present voltage follows the charge level
/// and would make a constant capacity appear to change.
fn charge_wh(dir: &Path, name: &str) -> Option<f64> {
    let charge = read_parse::<f64>(dir.join(name))?;
    let voltage = read_parse::<f64>(dir.join("voltage_min_design"))
        .filter(|voltage| *voltage > 0.0)
        .or_else(|| read_parse::<f64>(dir.join("voltage_now")))?;
    Some(charge * voltage / 1.0e12)
}

fn energy_wh(dir: &Path) -> Option<f64> {
    // energy_* is in microwatt-hours.
    if let Some(micro) = read_parse::<f64>(dir.join("energy_now")) {
        return Some(micro / 1_000_000.0);
    }
    charge_wh(dir, "charge_now")
}

fn energy_full_wh(dir: &Path) -> Option<f64> {
    if let Some(micro) = read_parse::<f64>(dir.join("energy_full")) {
        return Some(micro / 1_000_000.0);
    }
    charge_wh(dir, "charge_full")
}

fn design_wh(dir: &Path) -> Option<f64> {
    if let Some(micro) = read_parse::<f64>(dir.join("energy_full_design")) {
        return Some(micro / 1_000_000.0);
    }
    charge_wh(dir, "charge_full_design")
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

/// Whether a supply belongs to a peripheral (a mouse, a headset, a connected
/// phone) instead of powering this computer.
fn is_peripheral(dir: &Path) -> bool {
    read_attr(dir.join("scope")).ok().flatten().as_deref() == Some("Device")
}

/// Read the batteries and the AC-adapter state of this computer.
pub fn collect_batteries() -> Vec<BatterySample> {
    collect_batteries_from(Path::new("/sys/class/power_supply"))
}

fn collect_batteries_from(root: &Path) -> Vec<BatterySample> {
    let supplies: Vec<String> = list_dir(root)
        .into_iter()
        .filter(|name| !is_peripheral(&root.join(name)))
        .collect();
    // One connected adapter is enough; a laptop may have a barrel connector
    // and several USB-C ports.
    let ac_online = supplies
        .iter()
        .filter_map(|name| {
            let dir = root.join(name);
            let kind = read_attr(dir.join("type")).ok().flatten()?;
            matches!(kind.as_str(), "Mains" | "USB" | "AC")
                .then(|| read_parse::<u64>(dir.join("online")))
                .flatten()
        })
        .map(|online| online != 0)
        .reduce(|left, right| left || right);

    let mut batteries = Vec::new();
    for name in supplies {
        let dir = root.join(&name);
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

    fn supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        fs::create_dir(root.join(name)).unwrap();
        for (file, contents) in files {
            fs::write(root.join(name).join(file), contents).unwrap();
        }
    }

    #[test]
    fn peripherals_and_idle_ports_do_not_change_the_power_source() {
        let root = tempfile::tempdir().unwrap();
        supply(root.path(), "AC", &[("type", "Mains"), ("online", "0")]);
        supply(root.path(), "usbc1", &[("type", "USB"), ("online", "1")]);
        supply(root.path(), "usbc2", &[("type", "USB"), ("online", "0")]);
        supply(
            root.path(),
            "BAT0",
            &[("type", "Battery"), ("status", "Charging")],
        );
        supply(
            root.path(),
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
            ],
        );
        let batteries = collect_batteries_from(root.path());
        assert_eq!(batteries.len(), 1);
        assert_eq!(batteries[0].name, "BAT0");
        assert_eq!(batteries[0].ac_online, Some(true));
    }

    #[test]
    fn full_capacity_does_not_follow_the_present_voltage() {
        let dir = fixture(&[
            ("charge_full", "4000000\n"),
            ("voltage_min_design", "12000000\n"),
            ("voltage_now", "13000000\n"),
        ]);
        assert_eq!(energy_full_wh(dir.path()), Some(48.0));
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
