//! Read-only CPU diagnostics: topology, idle states, thermal-throttle counters
//! and kernel vulnerability status.
//!
//! Nothing here enables, disables or tunes idle states, throttling or
//! mitigations. Counters are reported exactly as the kernel exposes them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::model::Availability;
use crate::model::snapshot::{
    CoreThrottle, CpuCoreTopology, CpuIdleSample, CpuPackageTopology, CpuTopology,
    CpuVulnerability, IdleStateDefinition, IdleStateUsage, ThrottleSample,
};
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// Parse a kernel CPU list such as `0-3,8,10-11`.
pub fn parse_cpu_list(text: &str) -> Vec<u32> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',') {
        if part.is_empty() {
            continue;
        }
        match part.split_once('-') {
            Some((start, end)) => {
                if let (Ok(start), Ok(end)) = (start.parse::<u32>(), end.parse::<u32>())
                    && start <= end
                    && end - start <= 4096
                {
                    cpus.extend(start..=end);
                }
            }
            None => {
                if let Ok(value) = part.parse::<u32>() {
                    cpus.push(value);
                }
            }
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    cpus
}

fn cpu_is_online(cpu_dir: &Path) -> bool {
    // cpu0 has no `online` attribute and is always online.
    read_parse::<u64>(cpu_dir.join("online"))
        .map(|value| value != 0)
        .unwrap_or(true)
}

fn numa_node_of(cpu_dir: &Path) -> Option<u32> {
    list_dir(cpu_dir)
        .into_iter()
        .find_map(|entry| entry.strip_prefix("node").and_then(|id| id.parse().ok()))
}

/// Build package/core/thread topology from `/sys/devices/system/cpu`.
pub fn collect_topology_from(root: &Path) -> CpuTopology {
    let mut packages: BTreeMap<u32, Vec<CpuCoreTopology>> = BTreeMap::new();
    let mut offline_cpus = Vec::new();
    let core_class_cpus: Vec<(String, Vec<u32>)> = [
        ("performance", root.join("cpu_core/cpus")),
        ("efficiency", root.join("cpu_atom/cpus")),
    ]
    .into_iter()
    .filter_map(|(name, path)| {
        let cpus = parse_cpu_list(&read_attr(path).ok().flatten()?);
        (!cpus.is_empty()).then_some((name.to_string(), cpus))
    })
    .collect();

    for entry in list_dir(root) {
        let Some(cpu) = entry
            .strip_prefix("cpu")
            .and_then(|id| id.parse::<u32>().ok())
        else {
            continue;
        };
        let cpu_dir = root.join(&entry);
        if !cpu_is_online(&cpu_dir) {
            offline_cpus.push(cpu);
            continue;
        }
        let topology = cpu_dir.join("topology");
        let package = read_parse::<u32>(topology.join("physical_package_id")).unwrap_or(0);
        let core = read_parse::<u32>(topology.join("core_id")).unwrap_or(cpu);
        let siblings = read_attr(topology.join("thread_siblings_list"))
            .ok()
            .flatten()
            .map(|text| parse_cpu_list(&text))
            .filter(|siblings| !siblings.is_empty())
            .unwrap_or_else(|| vec![cpu]);
        let numa_node = numa_node_of(&cpu_dir);
        let core_class = core_class_cpus
            .iter()
            .find(|(_, cpus)| siblings.iter().any(|sibling| cpus.contains(sibling)))
            .map(|(name, _)| name.clone());

        let cores = packages.entry(package).or_default();
        match cores.iter_mut().find(|existing| existing.id == core) {
            Some(existing) => {
                for sibling in siblings {
                    if !existing.siblings.contains(&sibling) {
                        existing.siblings.push(sibling);
                    }
                }
            }
            None => cores.push(CpuCoreTopology {
                id: core,
                numa_node,
                siblings,
                core_class,
            }),
        }
    }

    let mut result = CpuTopology {
        packages: packages
            .into_iter()
            .map(|(id, mut cores)| {
                for core in &mut cores {
                    core.siblings.sort_unstable();
                }
                cores.sort_by_key(|core| core.id);
                CpuPackageTopology { id, cores }
            })
            .collect(),
        offline_cpus,
    };
    result.offline_cpus.sort_unstable();
    result
}

/// Classification of a kernel vulnerability status, for presentation only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VulnerabilityClass {
    NotAffected,
    Mitigated,
    Vulnerable,
    Unknown,
}

impl VulnerabilityClass {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::NotAffected => "cpu.vuln.not_affected",
            Self::Mitigated => "cpu.vuln.mitigated",
            Self::Vulnerable => "cpu.vuln.vulnerable",
            Self::Unknown => "cpu.vuln.unknown",
        }
    }
}

/// Classify the kernel's free-form status while preserving the original text.
pub fn classify_vulnerability(status: &str) -> VulnerabilityClass {
    let lower = status.to_ascii_lowercase();
    if lower.starts_with("not affected") {
        VulnerabilityClass::NotAffected
    } else if lower.starts_with("mitigation") || lower.starts_with("mitigated") {
        VulnerabilityClass::Mitigated
    } else if lower.starts_with("vulnerable") {
        VulnerabilityClass::Vulnerable
    } else {
        VulnerabilityClass::Unknown
    }
}

/// Read `/sys/devices/system/cpu/vulnerabilities/*`. The kernel owns these
/// files; their exact wording is preserved.
pub fn collect_vulnerabilities_from(root: &Path) -> Vec<CpuVulnerability> {
    let mut entries: Vec<CpuVulnerability> = list_dir(root)
        .into_iter()
        .filter_map(|name| {
            let status = read_attr(root.join(&name)).ok().flatten()?;
            Some(CpuVulnerability { name, status })
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// Read idle-state definitions from one CPU's cpuidle directory.
pub fn read_idle_definitions(cpu_dir: &Path) -> Vec<IdleStateDefinition> {
    let mut definitions = Vec::new();
    for entry in list_dir(cpu_dir.join("cpuidle")) {
        let Some(index) = entry
            .strip_prefix("state")
            .and_then(|id| id.parse::<u32>().ok())
        else {
            continue;
        };
        let state = cpu_dir.join("cpuidle").join(&entry);
        definitions.push(IdleStateDefinition {
            index,
            name: read_attr(state.join("name"))
                .ok()
                .flatten()
                .unwrap_or_default(),
            description: read_attr(state.join("desc")).ok().flatten(),
            exit_latency_us: read_parse(state.join("latency")),
            target_residency_us: read_parse(state.join("residency")),
            disabled: read_parse::<u64>(state.join("disable")).map(|value| value != 0),
        });
    }
    definitions.sort_by_key(|definition| definition.index);
    definitions
}

/// Residency percentage for aggregated idle time.
///
/// Idle states are mutually exclusive per logical processor, so the aggregate
/// residency is divided by the number of processors that produced a valid
/// delta and by the elapsed time.
pub fn residency_percent(
    residency_delta_us: u64,
    elapsed: Duration,
    processors: u64,
) -> Option<f64> {
    let elapsed_us = elapsed.as_micros() as f64;
    if elapsed_us <= 0.0 || processors == 0 {
        return None;
    }
    Some((residency_delta_us as f64 / (elapsed_us * processors as f64) * 100.0).clamp(0.0, 100.0))
}

/// Stateful idle-state collector.
pub struct IdleStateCollector {
    root: PathBuf,
    previous: HashMap<(u32, u32), (u64, u64)>,
}

impl IdleStateCollector {
    pub fn new() -> Self {
        Self::with_root(PathBuf::from("/sys/devices/system/cpu"))
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            previous: HashMap::new(),
        }
    }

    pub fn definitions(&self) -> Vec<IdleStateDefinition> {
        read_idle_definitions(&self.root.join("cpu0"))
    }

    pub fn sample(&mut self, elapsed: Duration) -> CpuIdleSample {
        let driver = read_attr(self.root.join("cpuidle/current_driver"))
            .ok()
            .flatten();
        let definitions = self.definitions();
        if definitions.is_empty() {
            return CpuIdleSample {
                driver,
                states: Vec::new(),
            };
        }
        let online: Vec<u32> = list_dir(&self.root)
            .into_iter()
            .filter_map(|entry| {
                entry
                    .strip_prefix("cpu")
                    .and_then(|id| id.parse::<u32>().ok())
            })
            .filter(|cpu| cpu_is_online(&self.root.join(format!("cpu{cpu}"))))
            .collect();

        let mut states = Vec::new();
        for definition in definitions {
            let mut residency_delta = 0u64;
            let mut usage_delta = 0u64;
            let mut valid = 0u64;
            for cpu in &online {
                let state = self
                    .root
                    .join(format!("cpu{cpu}/cpuidle/state{}", definition.index));
                let Some(time) = read_parse::<u64>(state.join("time")) else {
                    continue;
                };
                let usage = read_parse::<u64>(state.join("usage")).unwrap_or(0);
                if let Some((previous_time, previous_usage)) =
                    self.previous.get(&(*cpu, definition.index)).copied()
                    && time >= previous_time
                    && usage >= previous_usage
                {
                    residency_delta += time - previous_time;
                    usage_delta += usage - previous_usage;
                    valid += 1;
                }
                self.previous
                    .insert((*cpu, definition.index), (time, usage));
            }
            // Forget hot-unplugged processors.
            self.previous.retain(|(cpu, _), _| online.contains(cpu));
            states.push(IdleStateUsage {
                index: definition.index,
                name: definition.name,
                exit_latency_us: definition.exit_latency_us,
                target_residency_us: definition.target_residency_us,
                usage_delta: (valid > 0).then_some(usage_delta),
                residency_delta_us: (valid > 0).then_some(residency_delta),
                residency_percent: residency_percent(residency_delta, elapsed, valid),
            });
        }
        CpuIdleSample { driver, states }
    }
}

impl Default for IdleStateCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse `cpufreq/stats/time_in_state`: `frequency_khz ticks` per line.
/// The kernel reports ticks in 10 ms units.
pub fn parse_time_in_state(contents: &str) -> std::collections::BTreeMap<u64, u64> {
    let mut values = std::collections::BTreeMap::new();
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let (Some(frequency), Some(ticks)) = (fields.next(), fields.next()) else {
            continue;
        };
        if let (Ok(frequency), Ok(ticks)) = (frequency.parse::<u64>(), ticks.parse::<u64>())
            && frequency > 0
        {
            values.insert(frequency, ticks);
        }
    }
    values
}

/// One tick of cpufreq statistics is 10 ms.
pub const FREQUENCY_TICK_MS: f64 = 10.0;

/// Average residency across processors with valid deltas.
pub fn frequency_residency_percent(
    delta_ticks: u64,
    elapsed: Duration,
    processors: u64,
) -> Option<f64> {
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    if elapsed_ms <= 0.0 || processors == 0 {
        return None;
    }
    Some(
        (delta_ticks as f64 * FREQUENCY_TICK_MS / (elapsed_ms * processors as f64) * 100.0)
            .clamp(0.0, 100.0),
    )
}

/// Stateful frequency-residency collector.
#[derive(Debug, Default)]
pub struct FrequencyResidencyCollector {
    previous: HashMap<(u32, u64), u64>,
}

impl FrequencyResidencyCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&mut self, elapsed: Duration) -> Vec<crate::model::snapshot::FrequencyResidency> {
        let mut totals: BTreeMap<u64, u64> = BTreeMap::new();
        let mut deltas: BTreeMap<u64, u64> = BTreeMap::new();
        let mut processors = 0u64;
        let mut current_keys = Vec::new();
        for entry in list_dir("/sys/devices/system/cpu") {
            let Some(cpu) = entry
                .strip_prefix("cpu")
                .and_then(|id| id.parse::<u32>().ok())
            else {
                continue;
            };
            let time_in_state = self.time_in_state_path(cpu);
            let Ok(contents) = std::fs::read_to_string(&time_in_state) else {
                continue;
            };
            let parsed = parse_time_in_state(&contents);
            if parsed.is_empty() {
                continue;
            }
            processors += 1;
            for (frequency, ticks) in parsed {
                current_keys.push((cpu, frequency));
                *totals.entry(frequency).or_default() += ticks;
                if let Some(previous) = self.previous.get(&(cpu, frequency)).copied()
                    && ticks >= previous
                {
                    *deltas.entry(frequency).or_default() += ticks - previous;
                }
                self.previous.insert((cpu, frequency), ticks);
            }
        }
        self.previous.retain(|key, _| current_keys.contains(key));
        let mut result: Vec<crate::model::snapshot::FrequencyResidency> = totals
            .keys()
            .map(|frequency| {
                let delta = deltas.get(frequency).copied();
                crate::model::snapshot::FrequencyResidency {
                    frequency_hz: *frequency as f64 * 1000.0,
                    residency_percent: delta
                        .and_then(|ticks| frequency_residency_percent(ticks, elapsed, processors)),
                    delta_ms: delta.map(|ticks| ticks as f64 * FREQUENCY_TICK_MS),
                }
            })
            .collect();
        result.sort_by(|a, b| {
            b.residency_percent
                .unwrap_or(-1.0)
                .total_cmp(&a.residency_percent.unwrap_or(-1.0))
        });
        result
    }

    fn time_in_state_path(&self, cpu: u32) -> PathBuf {
        let direct = PathBuf::from(format!(
            "/sys/devices/system/cpu/cpu{cpu}/cpufreq/stats/time_in_state"
        ));
        if direct.exists() {
            direct
        } else {
            PathBuf::from(format!(
                "/sys/devices/system/cpu/cpufreq/policy{cpu}/stats/time_in_state"
            ))
        }
    }
}

/// Stateful thermal-throttle counter collector.
pub struct ThrottleCollector {
    root: PathBuf,
    previous_core: HashMap<u32, u64>,
    previous_package: Option<u64>,
}

impl Default for ThrottleCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl ThrottleCollector {
    pub fn new() -> Self {
        Self::with_root(PathBuf::from("/sys/devices/system/cpu"))
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            previous_core: HashMap::new(),
            previous_package: None,
        }
    }

    pub fn sample(&mut self) -> ThrottleSample {
        let mut per_core = Vec::new();
        for entry in list_dir(&self.root) {
            let Some(cpu) = entry
                .strip_prefix("cpu")
                .and_then(|id| id.parse::<u32>().ok())
            else {
                continue;
            };
            let Some(count) = read_parse::<u64>(
                self.root
                    .join(&entry)
                    .join("thermal_throttle/core_throttle_count"),
            ) else {
                continue;
            };
            let delta = self
                .previous_core
                .get(&cpu)
                .and_then(|previous| (count >= *previous).then_some(count - previous));
            self.previous_core.insert(cpu, count);
            per_core.push(CoreThrottle {
                id: cpu,
                count,
                delta,
            });
        }
        per_core.sort_by_key(|core| core.id);
        let package_count = read_parse::<u64>(
            self.root
                .join("cpu0/thermal_throttle/package_throttle_count"),
        );
        let package_delta = package_count
            .zip(self.previous_package)
            .and_then(|(current, previous)| (current >= previous).then_some(current - previous));
        self.previous_package = package_count;
        let availability = if per_core.is_empty() && package_count.is_none() {
            Availability::Unsupported
        } else {
            Availability::Available
        };
        ThrottleSample {
            per_core,
            package_count,
            package_delta,
            availability,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, name: &str, value: &str) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, value).unwrap();
    }

    #[test]
    fn default_collectors_read_the_running_system() {
        let system = Path::new("/sys/devices/system/cpu");
        assert_eq!(ThrottleCollector::default().root, system);
        assert_eq!(IdleStateCollector::default().root, system);
    }

    #[test]
    fn cpu_lists_parse_ranges_and_are_sorted() {
        assert_eq!(parse_cpu_list("0-3,8,10-11"), vec![0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_cpu_list("5"), vec![5]);
        assert_eq!(parse_cpu_list(""), Vec::<u32>::new());
        assert_eq!(parse_cpu_list("garbage,1-2"), vec![1, 2]);
        assert_eq!(parse_cpu_list("3-1"), Vec::<u32>::new());
    }

    #[test]
    fn topology_groups_packages_cores_and_threads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (cpu, package, core, siblings, online, node) in [
            (0u32, 0u32, 0u32, "0-1", "1", 0u32),
            (1, 0, 0, "0-1", "1", 0),
            (2, 0, 1, "2", "1", 0),
            (3, 0, 2, "3", "0", 0),
            (4, 1, 0, "4-5", "1", 1),
            (5, 1, 0, "4-5", "1", 1),
        ] {
            let cpu_dir = root.join(format!("cpu{cpu}"));
            write(
                &cpu_dir,
                "topology/physical_package_id",
                &package.to_string(),
            );
            write(&cpu_dir, "topology/core_id", &core.to_string());
            write(&cpu_dir, "topology/thread_siblings_list", siblings);
            write(&cpu_dir, "online", online);
            fs::create_dir_all(cpu_dir.join(format!("node{node}"))).unwrap();
        }
        let topology = collect_topology_from(root);
        assert_eq!(topology.packages.len(), 2);
        assert_eq!(topology.offline_cpus, vec![3]);
        assert_eq!(topology.packages[0].cores.len(), 2);
        assert_eq!(topology.packages[0].cores[0].siblings, vec![0, 1]);
        assert_eq!(topology.packages[0].cores[0].numa_node, Some(0));
        assert_eq!(topology.packages[1].cores[0].siblings, vec![4, 5]);
        assert_eq!(topology.packages[1].cores[0].numa_node, Some(1));
    }

    #[test]
    fn smt_disabled_and_non_contiguous_numbering() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for cpu in [0u32, 2, 6] {
            let cpu_dir = root.join(format!("cpu{cpu}"));
            write(&cpu_dir, "topology/physical_package_id", "0");
            write(&cpu_dir, "topology/core_id", &cpu.to_string());
            write(&cpu_dir, "topology/thread_siblings_list", &cpu.to_string());
        }
        let topology = collect_topology_from(root);
        assert_eq!(topology.packages[0].cores.len(), 3);
        for core in &topology.packages[0].cores {
            assert_eq!(core.siblings.len(), 1, "SMT disabled");
        }
    }

    #[test]
    fn vulnerabilities_are_preserved_and_classified() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "meltdown", "Mitigation: PTI\n");
        write(
            root,
            "spectre_v1",
            "Vulnerable: __user pointer sanitization\n",
        );
        write(root, "l1tf", "Not affected\n");
        write(root, "mds", "Unknown: no microcode\n");
        let entries = collect_vulnerabilities_from(root);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].name, "l1tf");
        assert_eq!(entries[0].status, "Not affected");
        assert_eq!(
            classify_vulnerability(&entries[0].status),
            VulnerabilityClass::NotAffected
        );
        assert_eq!(
            classify_vulnerability("Mitigation: PTI"),
            VulnerabilityClass::Mitigated
        );
        assert_eq!(
            classify_vulnerability("Vulnerable: x"),
            VulnerabilityClass::Vulnerable
        );
        assert_eq!(
            classify_vulnerability("Unknown: x"),
            VulnerabilityClass::Unknown
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "meltdown" && entry.status.contains("PTI"))
        );
    }

    #[test]
    fn idle_residency_uses_valid_deltas_and_elapsed_time() {
        assert_eq!(
            residency_percent(2_000_000, Duration::from_secs(2), 2),
            Some(50.0)
        );
        assert_eq!(residency_percent(1, Duration::ZERO, 1), None);
        assert_eq!(residency_percent(1, Duration::from_secs(1), 0), None);
        // Clamped when counters exceed the elapsed window.
        assert_eq!(
            residency_percent(10_000_000, Duration::from_secs(1), 1),
            Some(100.0)
        );
    }

    #[test]
    fn idle_collector_aggregates_and_handles_resets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "cpuidle/current_driver", "acpi_idle\n");
        for cpu in [0u32, 1] {
            let state = root.join(format!("cpu{cpu}/cpuidle/state0"));
            write(&state, "name", "C1\n");
            write(&state, "desc", "ACPI C1\n");
            write(&state, "latency", "1\n");
            write(&state, "residency", "2\n");
            write(&state, "usage", "10\n");
            write(&state, "time", "1000000\n");
            write(&state, "disable", "0\n");
        }
        let mut collector = IdleStateCollector::with_root(root.to_path_buf());
        let first = collector.sample(Duration::from_secs(2));
        assert_eq!(first.driver.as_deref(), Some("acpi_idle"));
        assert_eq!(first.states.len(), 1);
        assert_eq!(
            first.states[0].residency_percent, None,
            "first sample has no delta"
        );

        write(&root.join("cpu0/cpuidle/state0"), "time", "2000000\n");
        write(&root.join("cpu1/cpuidle/state0"), "time", "1500000\n");
        write(&root.join("cpu0/cpuidle/state0"), "usage", "20\n");
        let second = collector.sample(Duration::from_secs(2));
        // Deltas: 1 000 000 + 500 000 us over 2 s * 2 CPUs = 37.5 %.
        assert_eq!(second.states[0].residency_delta_us, Some(1_500_000));
        assert_eq!(second.states[0].residency_percent, Some(37.5));
        assert_eq!(second.states[0].usage_delta, Some(10));

        // A resetting counter is excluded, the other CPU still counts.
        write(&root.join("cpu0/cpuidle/state0"), "time", "10\n");
        write(&root.join("cpu1/cpuidle/state0"), "time", "2000000\n");
        let third = collector.sample(Duration::from_secs(2));
        assert_eq!(third.states[0].residency_delta_us, Some(500_000));
        assert_eq!(third.states[0].residency_percent, Some(25.0));
    }

    #[test]
    fn frequency_residency_parsing_and_calculation() {
        let parsed = parse_time_in_state("2400000 100\n3600000 50\nbad line\n0 5\n");
        assert_eq!(parsed.get(&2_400_000), Some(&100));
        assert_eq!(parsed.get(&3_600_000), Some(&50));
        assert_eq!(
            parsed.len(),
            2,
            "zero frequency and malformed lines ignored"
        );

        // 100 ticks of 10 ms over 2 s on one processor = 50 %.
        assert_eq!(
            frequency_residency_percent(100, Duration::from_secs(2), 1),
            Some(50.0)
        );
        // Two processors halve the average.
        assert_eq!(
            frequency_residency_percent(100, Duration::from_secs(2), 2),
            Some(25.0)
        );
        assert_eq!(frequency_residency_percent(10, Duration::ZERO, 1), None);
        assert_eq!(
            frequency_residency_percent(10, Duration::from_secs(1), 0),
            None
        );
        // Deltas larger than the window are clamped rather than reported > 100 %.
        assert_eq!(
            frequency_residency_percent(1_000_000, Duration::from_secs(1), 1),
            Some(100.0)
        );
    }

    #[test]
    fn throttle_counters_are_deltas_and_absence_is_unsupported() {
        let empty = tempfile::tempdir().unwrap();
        let mut collector = ThrottleCollector::with_root(empty.path().to_path_buf());
        let sample = collector.sample();
        assert_eq!(sample.availability, Availability::Unsupported);
        assert!(sample.per_core.is_empty());
        assert_eq!(sample.package_count, None);

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "cpu0/thermal_throttle/core_throttle_count", "5\n");
        write(root, "cpu0/thermal_throttle/package_throttle_count", "7\n");
        write(root, "cpu1/thermal_throttle/core_throttle_count", "2\n");
        let mut collector = ThrottleCollector::with_root(root.to_path_buf());
        let first = collector.sample();
        assert_eq!(first.availability, Availability::Available);
        assert_eq!(first.per_core.len(), 2);
        assert!(first.per_core.iter().all(|core| core.delta.is_none()));
        assert_eq!(first.package_count, Some(7));
        assert_eq!(first.package_delta, None);

        write(root, "cpu0/thermal_throttle/core_throttle_count", "9\n");
        write(root, "cpu0/thermal_throttle/package_throttle_count", "10\n");
        let second = collector.sample();
        let cpu0 = second.per_core.iter().find(|core| core.id == 0).unwrap();
        assert_eq!(cpu0.delta, Some(4));
        assert_eq!(second.package_delta, Some(3));
    }
}
