//! CPU inventory and live telemetry from `/proc/stat`, `/proc/cpuinfo`,
//! `/proc/loadavg` and `/sys/devices/system/cpu`.
//!
//! All interfaces are read-only. The kernel exposes cumulative jiffies; rates
//! and percentages are computed from deltas, never from a single reading.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

use crate::model::snapshot::{CacheInfo, CpuCoreSample, CpuInfo, CpuSample, CpuTimes, LoadAverage};
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// Linux `USER_HZ` is 100 on mainstream architectures, so one jiffy is 10 ms.
pub const USER_HZ: f64 = 100.0;
const MS_PER_JIFFY: f64 = 1000.0 / USER_HZ;

/// Parse `/proc/stat` CPU lines into per-processor cumulative times.
///
/// Guest time is subtracted from user/nice because Linux already accounts it
/// there. Unknown or short lines are ignored rather than guessed.
pub fn parse_cpu_times(contents: &str) -> BTreeMap<String, CpuTimes> {
    let mut result = BTreeMap::new();
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let Some(key) = fields.next() else { continue };
        if key != "cpu" && !key.starts_with("cpu") {
            continue;
        }
        // A malformed field would shift every counter after it.
        let Ok(values) = fields
            .take(10)
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()
        else {
            continue;
        };
        if values.len() < 4 {
            continue;
        }
        let get = |index: usize| values.get(index).copied().unwrap_or(0) as f64 * MS_PER_JIFFY;
        let guest = get(8);
        let guest_nice = get(9);
        result.insert(
            key.to_string(),
            CpuTimes {
                user_ms: (get(0) - guest).max(0.0),
                nice_ms: (get(1) - guest_nice).max(0.0),
                system_ms: get(2),
                idle_ms: get(3),
                iowait_ms: get(4),
                irq_ms: get(5),
                softirq_ms: get(6),
                steal_ms: get(7),
                guest_ms: guest,
                guest_nice_ms: guest_nice,
            },
        );
    }
    result
}

/// Percentage breakdown of one interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UsageDelta {
    pub total_ms: f64,
    pub usage_percent: f64,
    pub user_percent: f64,
    pub system_percent: f64,
    pub idle_percent: f64,
    pub iowait_percent: f64,
    pub irq_percent: f64,
}

/// Compute utilization between two cumulative samples.
///
/// Returns `None` for the first sample, resets (counter decrease) or a
/// zero-length interval, so no fabricated value is produced.
pub fn usage_between(previous: &CpuTimes, current: &CpuTimes) -> Option<UsageDelta> {
    if current.total_ms() <= previous.total_ms() {
        return None;
    }
    let delta = |cur: f64, prev: f64| (cur - prev).max(0.0);
    let total = delta(current.total_ms(), previous.total_ms());
    if total <= 0.0 {
        return None;
    }
    let idle = delta(current.idle_ms, previous.idle_ms);
    let iowait = delta(current.iowait_ms, previous.iowait_ms);
    let user = delta(current.user_ms, previous.user_ms) + delta(current.nice_ms, previous.nice_ms);
    let system =
        delta(current.system_ms, previous.system_ms) + delta(current.steal_ms, previous.steal_ms);
    let irq =
        delta(current.irq_ms, previous.irq_ms) + delta(current.softirq_ms, previous.softirq_ms);
    let busy = (total - idle - iowait).clamp(0.0, total);
    Some(UsageDelta {
        total_ms: total,
        usage_percent: busy / total * 100.0,
        user_percent: user / total * 100.0,
        system_percent: system / total * 100.0,
        idle_percent: idle / total * 100.0,
        iowait_percent: iowait / total * 100.0,
        irq_percent: irq / total * 100.0,
    })
}

/// Parse `/proc/loadavg`. Returns `None` if the numeric prefix is malformed.
pub fn parse_loadavg(contents: &str) -> Option<LoadAverage> {
    let fields: Vec<&str> = contents.split_whitespace().collect();
    if fields.len() < 3 {
        return None;
    }
    let one = fields[0].parse().ok()?;
    let five = fields[1].parse().ok()?;
    let fifteen = fields[2].parse().ok()?;
    let (runnable, total_threads) = fields
        .get(3)
        .and_then(|field| field.split_once('/'))
        .map(|(runnable, total)| (runnable.parse().ok(), total.parse().ok()))
        .unwrap_or((None, None));
    Some(LoadAverage {
        one,
        five,
        fifteen,
        runnable,
        total_threads,
    })
}

/// Parse cumulative `ctxt` and `intr` counters from `/proc/stat`.
pub fn parse_cumulative_counters(contents: &str) -> (Option<u64>, Option<u64>) {
    let mut ctxt = None;
    let mut intr = None;
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("ctxt") => ctxt = fields.next().and_then(|value| value.parse().ok()),
            Some("intr") => intr = fields.next().and_then(|value| value.parse().ok()),
            _ => {}
        }
    }
    (ctxt, intr)
}

/// Per-interval rate of a cumulative counter.
pub fn counter_rate(previous: u64, current: u64, elapsed: Duration) -> Option<f64> {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 || current < previous {
        return None;
    }
    Some((current - previous) as f64 / seconds)
}

fn read_frequency_hz(index: u32) -> Option<f64> {
    let base = format!("/sys/devices/system/cpu/cpu{index}/cpufreq");
    let khz: f64 = read_parse(format!("{base}/scaling_cur_freq"))
        .or_else(|| read_parse(format!("{base}/cpuinfo_cur_freq")))?;
    (khz > 0.0).then_some(khz * 1000.0)
}

/// Stateful CPU sampler holding the previous counters.
#[derive(Debug, Default)]
pub struct CpuCollector {
    previous_total: Option<CpuTimes>,
    previous_per_core: HashMap<u32, CpuTimes>,
    previous_ctxt: Option<u64>,
    previous_intr: Option<u64>,
}

impl CpuCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&mut self, elapsed: Duration) -> CpuSample {
        let stat = std::fs::read_to_string("/proc/stat").unwrap_or_default();
        let times = parse_cpu_times(&stat);
        let current_total = times.get("cpu").copied();
        let usage = match (self.previous_total, current_total) {
            (Some(previous), Some(current)) => usage_between(&previous, &current),
            _ => None,
        };
        if let Some(current) = current_total {
            self.previous_total = Some(current);
        }

        let mut per_core = Vec::new();
        let mut frequencies = Vec::new();
        for (key, current) in &times {
            let Some(id) = key
                .strip_prefix("cpu")
                .and_then(|id| id.parse::<u32>().ok())
            else {
                continue;
            };
            let core_usage = self
                .previous_per_core
                .get(&id)
                .and_then(|previous| usage_between(previous, current))
                .map(|delta| delta.usage_percent);
            self.previous_per_core.insert(id, *current);
            let frequency_hz = read_frequency_hz(id);
            if let Some(frequency) = frequency_hz {
                frequencies.push(frequency);
            }
            per_core.push(CpuCoreSample {
                id,
                usage_percent: core_usage,
                frequency_hz,
            });
        }
        per_core.sort_by_key(|core| core.id);

        let average_frequency_hz = if frequencies.is_empty() {
            None
        } else {
            Some(frequencies.iter().sum::<f64>() / frequencies.len() as f64)
        };

        let load_average = std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|contents| parse_loadavg(&contents))
            .unwrap_or_default();

        let counters = parse_cumulative_counters(&stat);
        let context_switches_per_sec = counters
            .0
            .zip(self.previous_ctxt)
            .and_then(|(current, previous)| counter_rate(previous, current, elapsed));
        let interrupts_per_sec = counters
            .1
            .zip(self.previous_intr)
            .and_then(|(current, previous)| counter_rate(previous, current, elapsed));
        self.previous_ctxt = counters.0;
        self.previous_intr = counters.1;

        CpuSample {
            total_usage_percent: usage.map(|delta| delta.usage_percent),
            user_percent: usage.map(|delta| delta.user_percent),
            system_percent: usage.map(|delta| delta.system_percent),
            idle_percent: usage.map(|delta| delta.idle_percent),
            iowait_percent: usage.map(|delta| delta.iowait_percent),
            irq_percent: usage.map(|delta| delta.irq_percent),
            per_core,
            average_frequency_hz,
            load_average,
            context_switches_per_sec,
            interrupts_per_sec,
            frequency_residency: Vec::new(),
        }
    }
}

fn parse_cpuinfo_first(contents: &str) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    for line in contents.lines() {
        if line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            fields
                .entry(key.trim().to_string())
                .or_insert_with(|| value.trim().to_string());
        }
    }
    fields
}

fn parse_cache_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(text.len()),
    );
    let number: f64 = number.parse().ok()?;
    let multiplier = match unit.trim().to_ascii_uppercase().as_str() {
        "K" | "KB" => 1024.0,
        "M" | "MB" => 1024.0 * 1024.0,
        "G" | "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    Some((number * multiplier) as u64)
}

/// Collect static CPU inventory.
/// Kernel-reported frequency limits and energy-performance policy.
///
/// Advertised (hardware), configured (scaling), base and observed values stay
/// separate; none of them is treated as the others.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrequencyCapabilities {
    pub hardware_min_hz: Option<f64>,
    pub hardware_max_hz: Option<f64>,
    pub scaling_min_hz: Option<f64>,
    pub scaling_max_hz: Option<f64>,
    pub base_hz: Option<f64>,
    pub available_hz: Vec<f64>,
    pub energy_performance_preference: Option<String>,
    pub energy_performance_available: Vec<String>,
}

fn valid_frequency_hz(value: f64) -> bool {
    value.is_finite() && value > 0.0 && value <= 100.0e9
}

fn frequency_khz(root: &Path, name: &str) -> Option<f64> {
    read_parse::<f64>(root.join(name))
        .map(|khz| khz * 1000.0)
        .filter(|hz| valid_frequency_hz(*hz))
}

/// Parse cpufreq capabilities from an explicit root for deterministic tests.
pub fn collect_frequency_capabilities(root: &Path) -> FrequencyCapabilities {
    let mut available_hz: Vec<f64> = read_attr(root.join("scaling_available_frequencies"))
        .ok()
        .flatten()
        .map(|text| {
            text.split_whitespace()
                .filter_map(|value| value.parse::<f64>().ok())
                .map(|khz| khz * 1000.0)
                .filter(|hz| valid_frequency_hz(*hz))
                .collect()
        })
        .unwrap_or_default();
    available_hz.sort_by(|left, right| right.total_cmp(left));
    available_hz.dedup_by(|left, right| left.total_cmp(right).is_eq());
    available_hz.truncate(256);

    let clean = |value: String| {
        let value = value.trim().to_string();
        (!value.is_empty() && value.chars().count() <= 64 && !value.chars().any(char::is_control))
            .then_some(value)
    };
    let energy_performance_preference = read_attr(root.join("energy_performance_preference"))
        .ok()
        .flatten()
        .and_then(clean);
    let mut energy_performance_available: Vec<String> =
        read_attr(root.join("energy_performance_available_preferences"))
            .ok()
            .flatten()
            .map(|text| {
                text.split_whitespace()
                    .take(16)
                    .filter_map(|value| clean(value.to_string()))
                    .collect()
            })
            .unwrap_or_default();
    energy_performance_available.sort();
    energy_performance_available.dedup();

    FrequencyCapabilities {
        hardware_min_hz: frequency_khz(root, "cpuinfo_min_freq"),
        hardware_max_hz: frequency_khz(root, "cpuinfo_max_freq"),
        scaling_min_hz: frequency_khz(root, "scaling_min_freq"),
        scaling_max_hz: frequency_khz(root, "scaling_max_freq"),
        base_hz: frequency_khz(root, "base_frequency"),
        available_hz,
        energy_performance_preference,
        energy_performance_available,
    }
}

pub fn collect_cpu_info() -> CpuInfo {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let first = parse_cpuinfo_first(&cpuinfo);
    let logical = cpuinfo
        .lines()
        .filter(|line| line.starts_with("processor"))
        .count()
        .max(1) as u32;

    // Topology from sysfs is authoritative when present.
    let mut packages = BTreeMap::<String, BTreeMap<String, ()>>::new();
    for entry in list_dir("/sys/devices/system/cpu") {
        let Some(id) = entry
            .strip_prefix("cpu")
            .and_then(|id| id.parse::<u32>().ok())
        else {
            continue;
        };
        let base = format!("/sys/devices/system/cpu/cpu{id}/topology");
        let package = read_attr(format!("{base}/physical_package_id"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let core = read_attr(format!("{base}/core_id"))
            .ok()
            .flatten()
            .unwrap_or_else(|| id.to_string());
        packages.entry(package).or_default().insert(core, ());
    }
    let physical_packages = packages.len().max(1) as u32;
    let physical_cores: u32 = packages
        .values()
        .map(|cores| cores.len() as u32)
        .sum::<u32>()
        .max(1);
    let threads_per_core = logical / physical_cores.max(1);

    let mut caches = Vec::new();
    for index in list_dir("/sys/devices/system/cpu/cpu0/cache") {
        if !index.starts_with("index") {
            continue;
        }
        let base = format!("/sys/devices/system/cpu/cpu0/cache/{index}");
        caches.push(CacheInfo {
            level: read_parse(format!("{base}/level")).unwrap_or(0),
            kind: read_attr(format!("{base}/type"))
                .ok()
                .flatten()
                .unwrap_or_default(),
            size_bytes: read_attr(format!("{base}/size"))
                .ok()
                .flatten()
                .and_then(|size| parse_cache_size(&size)),
            shared_cpu_list: read_attr(format!("{base}/shared_cpu_list")).ok().flatten(),
        });
    }
    caches.sort_by(|a, b| a.level.cmp(&b.level).then(a.kind.cmp(&b.kind)));

    let numa_nodes = list_dir("/sys/devices/system/node")
        .iter()
        .filter_map(|entry| entry.strip_prefix("node").and_then(|id| id.parse().ok()))
        .collect();

    let flags: Vec<String> = first
        .get("flags")
        .or_else(|| first.get("Features"))
        .map(|flags| flags.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    let virtualization_supported = flags
        .iter()
        .any(|flag| matches!(flag.as_str(), "vmx" | "svm"));

    let cpufreq = "/sys/devices/system/cpu/cpu0/cpufreq";
    let frequency_driver = read_attr(format!("{cpufreq}/scaling_driver"))
        .ok()
        .flatten();
    let governor = read_attr(format!("{cpufreq}/scaling_governor"))
        .ok()
        .flatten();
    let frequency = collect_frequency_capabilities(Path::new(cpufreq));
    let min_frequency_hz = frequency.scaling_min_hz;
    let max_frequency_hz = frequency.scaling_max_hz;

    // Heterogeneous classes are reported only when the kernel explicitly
    // exposes separate PMUs; never inferred from processor numbering.
    let mut core_classes = Vec::new();
    for (path, name) in [
        ("/sys/bus/event_source/devices/cpu_core/cpus", "performance"),
        ("/sys/bus/event_source/devices/cpu_atom/cpus", "efficiency"),
    ] {
        if read_attr(path).ok().flatten().is_some() {
            core_classes.push(name.to_string());
        }
    }

    CpuInfo {
        vendor: first
            .get("vendor_id")
            .cloned()
            .or_else(|| first.get("CPU implementer").cloned()),
        model_name: first
            .get("model name")
            .cloned()
            .or_else(|| first.get("Processor").cloned()),
        architecture: std::env::consts::ARCH.to_string(),
        family: first.get("cpu family").cloned(),
        model: first.get("model").cloned(),
        stepping: first.get("stepping").cloned(),
        microcode: first.get("microcode").cloned(),
        physical_packages,
        physical_cores,
        logical_processors: logical,
        threads_per_core,
        numa_nodes,
        caches,
        flags,
        virtualization_supported,
        frequency_driver,
        governor,
        min_frequency_hz,
        max_frequency_hz,
        hardware_min_frequency_hz: frequency.hardware_min_hz,
        hardware_max_frequency_hz: frequency.hardware_max_hz,
        scaling_min_frequency_hz: frequency.scaling_min_hz,
        scaling_max_frequency_hz: frequency.scaling_max_hz,
        base_frequency_hz: frequency.base_hz,
        available_frequencies_hz: frequency.available_hz,
        energy_performance_preference: frequency.energy_performance_preference,
        energy_performance_available_preferences: frequency.energy_performance_available,
        core_classes,
        topology: crate::platform::linux::cpu_diag::collect_topology_from(Path::new(
            "/sys/devices/system/cpu",
        )),
        vulnerabilities: crate::platform::linux::cpu_diag::collect_vulnerabilities_from(Path::new(
            "/sys/devices/system/cpu/vulnerabilities",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "\
cpu  100 10 50 800 30 5 5 0 20 2
cpu0 50 5 25 400 15 2 3 0 10 1
cpu1 50 5 25 400 15 3 2 0 10 1
intr 123456 0 0
ctxt 987654
btime 1700000000
";

    #[test]
    fn parses_cumulative_times_and_subtracts_guest() {
        let times = parse_cpu_times(STAT);
        let total = times.get("cpu").unwrap();
        // user 100 - guest 20 = 80 jiffies = 800 ms
        assert_eq!(total.user_ms, 800.0);
        assert_eq!(total.guest_ms, 200.0);
        // nice 10 - guest_nice 2 = 8 jiffies = 80 ms
        assert_eq!(total.nice_ms, 80.0);
        assert_eq!(total.idle_ms, 8000.0);
        assert_eq!(times.len(), 3);
    }

    #[test]
    fn usage_is_computed_from_deltas() {
        let first = parse_cpu_times(STAT).remove("cpu").unwrap();
        let second = CpuTimes {
            user_ms: first.user_ms + 100.0,
            idle_ms: first.idle_ms + 300.0,
            ..first
        };
        let delta = usage_between(&first, &second).unwrap();
        assert_eq!(delta.total_ms, 400.0);
        assert!((delta.usage_percent - 25.0).abs() < 1e-9);
        assert!((delta.idle_percent - 75.0).abs() < 1e-9);
    }

    #[test]
    fn first_sample_and_counter_reset_are_unavailable() {
        let times = parse_cpu_times(STAT).remove("cpu").unwrap();
        assert!(usage_between(&times, &times).is_none());
        let reset = CpuTimes {
            user_ms: times.user_ms - 10.0,
            ..times
        };
        assert!(usage_between(&times, &reset).is_none());
    }

    #[test]
    fn a_malformed_counter_does_not_shift_the_others() {
        let times = parse_cpu_times("cpu 1 x 3 4 5 6 7\ncpu0 1 2 3 4 5 6 7\n");
        assert!(!times.contains_key("cpu"));
        assert_eq!(times["cpu0"].idle_ms, 40.0);
    }

    #[test]
    fn malformed_lines_are_ignored() {
        let parsed = parse_cpu_times("cpu 1 2\ncpuX nonsense\ncpu0 1 2 3 4 5 6 7 8 9 10\n");
        assert_eq!(parsed.len(), 1);
        assert!(parsed.contains_key("cpu0"));
    }

    #[test]
    fn loadavg_parsing() {
        let load = parse_loadavg("1.25 0.50 0.10 3/456 789").unwrap();
        assert_eq!(load.one, 1.25);
        assert_eq!(load.five, 0.5);
        assert_eq!(load.runnable, Some(3));
        assert_eq!(load.total_threads, Some(456));
        assert!(parse_loadavg("garbage").is_none());
    }

    #[test]
    fn cumulative_counter_rates_handle_resets() {
        let elapsed = Duration::from_secs(2);
        assert_eq!(counter_rate(100, 300, elapsed), Some(100.0));
        assert_eq!(counter_rate(300, 100, elapsed), None);
        assert_eq!(counter_rate(1, 2, Duration::ZERO), None);
    }

    #[test]
    fn cache_size_units() {
        assert_eq!(parse_cache_size("32K"), Some(32 * 1024));
        assert_eq!(parse_cache_size("1.5M"), Some(1_572_864));
        assert_eq!(parse_cache_size("512"), Some(512));
        assert_eq!(parse_cache_size("bogus"), None);
    }

    #[test]
    fn cpuinfo_only_reads_first_block() {
        let text = "processor : 0\nmodel name : Example CPU\n\nprocessor : 1\nmodel name : Other\n";
        let fields = parse_cpuinfo_first(text);
        assert_eq!(fields.get("model name").unwrap(), "Example CPU");
    }

    #[test]
    fn frequency_capabilities_keep_limits_and_preferences_distinct() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        for (name, value) in [
            ("cpuinfo_min_freq", "800000\n"),
            ("cpuinfo_max_freq", "5000000\n"),
            ("scaling_min_freq", "1200000\n"),
            ("scaling_max_freq", "4000000\n"),
            ("base_frequency", "3000000\n"),
            (
                "scaling_available_frequencies",
                "4000000 2000000 3000000 4000000\n",
            ),
            ("energy_performance_preference", "balance_power\n"),
            (
                "energy_performance_available_preferences",
                "default performance balance_power power\n",
            ),
        ] {
            fs::write(dir.path().join(name), value).unwrap();
        }
        let capabilities = collect_frequency_capabilities(dir.path());
        assert_eq!(capabilities.hardware_min_hz, Some(800_000_000.0));
        assert_eq!(capabilities.hardware_max_hz, Some(5_000_000_000.0));
        assert_eq!(capabilities.scaling_min_hz, Some(1_200_000_000.0));
        assert_eq!(capabilities.scaling_max_hz, Some(4_000_000_000.0));
        assert_eq!(capabilities.base_hz, Some(3_000_000_000.0));
        assert_eq!(
            capabilities.available_hz,
            vec![4_000_000_000.0, 3_000_000_000.0, 2_000_000_000.0]
        );
        assert_eq!(
            capabilities.energy_performance_preference.as_deref(),
            Some("balance_power")
        );
        assert_eq!(
            capabilities.energy_performance_available,
            vec!["balance_power", "default", "performance", "power"]
        );
    }

    #[test]
    fn invalid_frequency_values_are_ignored_not_zero() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("cpuinfo_max_freq"), "-1\n").unwrap();
        fs::write(dir.path().join("scaling_min_freq"), "not-a-number\n").unwrap();
        fs::write(
            dir.path().join("scaling_available_frequencies"),
            "0 -5 bogus 2000000\n",
        )
        .unwrap();
        let capabilities = collect_frequency_capabilities(dir.path());
        assert_eq!(capabilities.hardware_max_hz, None);
        assert_eq!(capabilities.scaling_min_hz, None);
        assert_eq!(capabilities.available_hz, vec![2_000_000_000.0]);
    }
}
