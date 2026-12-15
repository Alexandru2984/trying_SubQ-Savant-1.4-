//! Read-only RAPL/powercap energy counters with derived average power.
//!
//! Energy counters are cumulative and may wrap at `max_energy_range_uj`.
//! Power is always a derived average over a measured interval, labeled as
//! such, and overlapping domains are never summed into "total system power".

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::model::Availability;
use crate::model::snapshot::PowerDomainSample;
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// Maximum RAPL nesting depth (package → core → subzone).
const MAX_DEPTH: usize = 6;

fn is_rapl_entry(entry: &str) -> bool {
    entry.starts_with("intel-rapl") || entry.starts_with("amd-rapl")
}

/// A discovered RAPL domain: display name, sysfs id, energy (if readable),
/// wraparound range and availability of the energy counter.
type Domain = (String, String, Option<f64>, f64, Availability);

fn collect_domains_in(root: &Path, domains: &mut Vec<Domain>) {
    let mut visited = HashSet::new();
    if let Ok(canonical) = std::fs::canonicalize(root) {
        visited.insert(canonical);
    }
    walk(root, domains, &mut visited, 0);
}

fn walk(directory: &Path, domains: &mut Vec<Domain>, visited: &mut HashSet<PathBuf>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for entry in list_dir(directory) {
        if !is_rapl_entry(&entry) {
            continue;
        }
        let dir = directory.join(&entry);
        // sysfs exposes cyclic symlinks (`device`, `subsystem`), so identity is
        // tracked by canonical path and recursion is depth bounded.
        let Ok(canonical) = std::fs::canonicalize(&dir) else {
            continue;
        };
        if !visited.insert(canonical) {
            continue;
        }
        let Some(name) = read_attr(dir.join("name")).ok().flatten() else {
            walk(&dir, domains, visited, depth + 1);
            continue;
        };
        let (energy, availability) = match read_attr(dir.join("energy_uj")) {
            Ok(Some(text)) => match text.parse::<f64>() {
                Ok(value) if value.is_finite() && value >= 0.0 => {
                    (Some(value), Availability::Available)
                }
                _ => (None, Availability::InvalidReading),
            },
            Ok(None) => (None, Availability::TemporarilyUnavailable),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                (None, Availability::PermissionRestricted)
            }
            Err(_) => (None, Availability::TemporarilyUnavailable),
        };
        let max_range = read_parse::<f64>(dir.join("max_energy_range_uj")).unwrap_or(0.0);
        // The sysfs directory name is unique even when human names repeat
        // (e.g. several "core" zones across packages).
        domains.push((
            format!("{name} [{entry}]"),
            entry.clone(),
            energy,
            max_range,
            availability,
        ));
        walk(&dir, domains, visited, depth + 1);
    }
}

/// Derive average power from two energy readings in microjoules.
///
/// Returns `None` for invalid intervals, missing wraparound information, or an
/// implausible delta.
pub fn power_from_energy(
    previous_uj: f64,
    current_uj: f64,
    max_range_uj: f64,
    elapsed_seconds: f64,
) -> Option<f64> {
    if !previous_uj.is_finite()
        || !current_uj.is_finite()
        || !max_range_uj.is_finite()
        || elapsed_seconds <= 0.0
    {
        return None;
    }
    let delta = if current_uj >= previous_uj {
        current_uj - previous_uj
    } else {
        if max_range_uj <= 0.0 || max_range_uj <= previous_uj {
            return None;
        }
        (max_range_uj - previous_uj) + current_uj
    };
    if delta < 0.0 || (max_range_uj > 0.0 && delta > max_range_uj) {
        return None;
    }
    let joules = delta / 1_000_000.0;
    Some(joules / elapsed_seconds)
}

/// Stateful powercap sampler.
#[derive(Debug, Default)]
pub struct PowercapCollector {
    previous: HashMap<String, (f64, Instant)>,
}

impl PowercapCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&mut self, now: Instant) -> Vec<PowerDomainSample> {
        let mut domains = Vec::new();
        collect_domains_in(Path::new("/sys/class/powercap"), &mut domains);
        let mut samples = Vec::new();
        for (name, id, energy, max_range, availability) in domains {
            let average_power = match (energy, self.previous.get(&id)) {
                (Some(current), Some((previous, at))) => power_from_energy(
                    *previous,
                    current,
                    max_range,
                    now.duration_since(*at).as_secs_f64(),
                ),
                _ => None,
            };
            if let Some(current) = energy {
                self.previous.insert(id.clone(), (current, now));
            }
            samples.push(PowerDomainSample {
                id,
                name,
                availability,
                energy_joules_total: energy.map(|value| value / 1_000_000.0),
                average_power_w: average_power,
                max_energy_range_j: (max_range > 0.0).then_some(max_range / 1_000_000.0),
            });
        }
        samples
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyclic_sysfs_links_terminate_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let domain = dir.path().join("intel-rapl:0");
        std::fs::create_dir(&domain).unwrap();
        std::fs::write(domain.join("name"), "package-0\n").unwrap();
        std::fs::write(domain.join("energy_uj"), "1000\n").unwrap();
        let nested = domain.join("intel-rapl:0:0");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("name"), "core\n").unwrap();
        std::fs::write(nested.join("energy_uj"), "500\n").unwrap();
        // sysfs links like these are cyclic.
        std::os::unix::fs::symlink("..", nested.join("device")).unwrap();
        std::os::unix::fs::symlink("../..", nested.join("subsystem")).unwrap();
        std::os::unix::fs::symlink("..", nested.join("intel-rapl:9")).unwrap();
        let mut domains = Vec::new();
        collect_domains_in(dir.path(), &mut domains);
        assert_eq!(domains.len(), 2, "{domains:#?}");
        assert_eq!(domains[0].1, "intel-rapl:0");
        assert_eq!(domains[1].1, "intel-rapl:0:0");
    }

    #[test]
    fn derives_average_power() {
        // 10 J in 2 s = 5 W
        assert_eq!(
            power_from_energy(1_000_000.0, 11_000_000.0, 100_000_000.0, 2.0),
            Some(5.0)
        );
    }

    #[test]
    fn handles_documented_wraparound() {
        // 5 J remaining until max, then 5 J after wrap = 10 J in 2 s = 5 W
        assert_eq!(
            power_from_energy(95_000_000.0, 5_000_000.0, 100_000_000.0, 2.0),
            Some(5.0)
        );
    }

    #[test]
    fn rejects_invalid_intervals_and_missing_wrap_info() {
        assert_eq!(power_from_energy(1.0, 2.0, 100.0, 0.0), None);
        assert_eq!(power_from_energy(1.0, 2.0, 100.0, -1.0), None);
        assert_eq!(power_from_energy(95.0, 5.0, 0.0, 1.0), None);
        assert_eq!(power_from_energy(f64::NAN, 2.0, 100.0, 1.0), None);
        assert_eq!(power_from_energy(1.0, 200.0, 100.0, 1.0), None);
    }
}
