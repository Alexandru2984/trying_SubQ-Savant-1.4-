//! Memory and swap telemetry from `/proc/meminfo`, `/proc/vmstat` and
//! `/proc/pressure/memory`.
//!
//! `MemAvailable` is used as the kernel's estimate of memory usable for new
//! work; it is never replaced with `MemFree`.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::model::Availability;
use crate::model::snapshot::{MemorySample, SwapDeviceSample, SwapKind};
use crate::platform::linux::edac::collect_edac;
use crate::platform::linux::page_size;

/// Parse `/proc/meminfo` values into bytes (the kernel reports KiB).
pub fn parse_meminfo(contents: &str) -> BTreeMap<String, u64> {
    let mut values = BTreeMap::new();
    for line in contents.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let Some(number) = fields.next() else {
            continue;
        };
        let unit = fields.next().unwrap_or("");
        if let Ok(value) = number.parse::<u64>() {
            // meminfo reports KiB for byte quantities, but some entries
            // (HugePages_Total, HugePages_Free, ...) are plain counts.
            let stored = if unit.eq_ignore_ascii_case("kB") {
                value.saturating_mul(1024)
            } else {
                value
            };
            values.insert(key.trim().to_string(), stored);
        }
    }
    values
}

/// Derive the sample from a meminfo table plus optional swap counters.
///
/// `swap_in_pages`/`swap_out_pages` are cumulative values from
/// `/proc/vmstat` (`pswpin`/`pswpout`).
pub fn derive_memory_sample(
    info: &BTreeMap<String, u64>,
    page_size: u64,
    previous_swap: Option<(u64, u64)>,
    current_swap: Option<(u64, u64)>,
    elapsed: Duration,
) -> MemorySample {
    let total = info.get("MemTotal").copied().unwrap_or(0);
    let free = info.get("MemFree").copied();
    let available = info.get("MemAvailable").copied().or_else(|| {
        // Pre-3.14 kernels lack MemAvailable; use the documented equivalent
        // estimate instead of MemFree alone.
        Some(
            info.get("MemFree").copied().unwrap_or(0)
                + info.get("Buffers").copied().unwrap_or(0)
                + info.get("Cached").copied().unwrap_or(0)
                + info.get("SReclaimable").copied().unwrap_or(0),
        )
    });
    let used = available.map(|available| total.saturating_sub(available));
    let cached = info
        .get("Cached")
        .copied()
        .unwrap_or(0)
        .saturating_add(info.get("SReclaimable").copied().unwrap_or(0))
        .saturating_sub(info.get("Shmem").copied().unwrap_or(0));
    let swap_total = info.get("SwapTotal").copied().unwrap_or(0);
    let swap_free = info.get("SwapFree").copied();
    let swap_used = swap_free.map(|free| swap_total.saturating_sub(free));

    let seconds = elapsed.as_secs_f64();
    let swap_rate = |previous: u64, current: u64| -> Option<f64> {
        if seconds <= 0.0 || current < previous {
            return None;
        }
        Some((current - previous) as f64 * page_size as f64 / seconds)
    };
    let (swap_in, swap_out) = match (previous_swap, current_swap) {
        (Some((prev_in, prev_out)), Some((cur_in, cur_out))) => {
            (swap_rate(prev_in, cur_in), swap_rate(prev_out, cur_out))
        }
        _ => (None, None),
    };

    let pressure = std::fs::read_to_string("/proc/pressure/memory")
        .ok()
        .map(|contents| parse_pressure(&contents))
        .unwrap_or((None, None));

    MemorySample {
        total_bytes: total,
        available_bytes: available,
        used_bytes: used,
        free_bytes: free,
        buffers_bytes: info.get("Buffers").copied(),
        cached_bytes: Some(cached),
        shared_bytes: info.get("Shmem").copied(),
        reclaimable_bytes: info.get("SReclaimable").copied(),
        swap_total_bytes: swap_total,
        swap_free_bytes: swap_free,
        swap_used_bytes: swap_used,
        swap_in_bytes_per_sec: swap_in,
        swap_out_bytes_per_sec: swap_out,
        pressure_some_avg10: pressure.0,
        pressure_full_avg10: pressure.1,
        anonymous_bytes: info.get("AnonPages").copied(),
        slab_bytes: info.get("Slab").copied(),
        hugepages_total: info.get("HugePages_Total").copied(),
        hugepages_free: info.get("HugePages_Free").copied(),
        hugepage_size_bytes: info.get("Hugepagesize").copied(),
        ..MemorySample::default()
    }
}

/// Cumulative page-fault counters from `/proc/vmstat`.
pub fn parse_vmstat_faults(contents: &str) -> (Option<u64>, Option<u64>) {
    let mut minor = None;
    let mut major = None;
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("pgfault") => minor = fields.next().and_then(|value| value.parse().ok()),
            Some("pgmajfault") => major = fields.next().and_then(|value| value.parse().ok()),
            _ => {}
        }
    }
    (minor, major)
}

/// Fault rates; counter resets and zero intervals yield `None`.
pub fn fault_rates(
    previous: Option<(u64, u64)>,
    current: Option<(u64, u64)>,
    elapsed: Duration,
) -> (Option<f64>, Option<f64>) {
    let seconds = elapsed.as_secs_f64();
    let Some(((prev_minor, prev_major), (minor, major))) = previous.zip(current) else {
        return (None, None);
    };
    if seconds <= 0.0 || minor < prev_minor || major < prev_major {
        return (None, None);
    }
    (
        Some((minor - prev_minor) as f64 / seconds),
        Some((major - prev_major) as f64 / seconds),
    )
}

/// Parse one zram `mm_stat` line (documented kernel format, all fields in
/// bytes except the miscellaneous counters).
pub fn parse_zram_mm_stat(
    name: &str,
    disksize: Option<u64>,
    contents: &str,
) -> crate::model::snapshot::ZramDevice {
    let values: Vec<u64> = contents
        .split_whitespace()
        .filter_map(|field| field.parse().ok())
        .collect();
    crate::model::snapshot::ZramDevice {
        name: name.to_string(),
        disksize_bytes: disksize,
        original_bytes: values.first().copied(),
        compressed_bytes: values.get(1).copied(),
        memory_used_bytes: values.get(2).copied(),
    }
}

fn collect_numa_memory() -> Vec<crate::model::snapshot::NumaMemory> {
    collect_numa_memory_from(std::path::Path::new("/sys/devices/system/node"))
}

fn parse_numa_distance(text: &str) -> Vec<u32> {
    text.split_whitespace()
        .take(1024)
        .filter_map(|value| value.parse::<u32>().ok())
        .filter(|value| *value <= 1000)
        .collect()
}

fn valid_cpulist(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > 512
        || !text
            .chars()
            .all(|character| character.is_ascii_digit() || character == ',' || character == '-')
    {
        return None;
    }
    Some(text.to_string())
}

fn collect_numa_memory_from(root: &std::path::Path) -> Vec<crate::model::snapshot::NumaMemory> {
    let mut nodes = Vec::new();
    for entry in crate::platform::linux::sysfs::list_dir(root) {
        let Some(node) = entry
            .strip_prefix("node")
            .and_then(|id| id.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(contents) = std::fs::read_to_string(root.join(&entry).join("meminfo")) else {
            continue;
        };
        let info = parse_meminfo(&contents);
        // Node meminfo lines are "Node N MemTotal: ..."; /proc uses "MemTotal".
        let lookup = |name: &str| {
            info.get(name).copied().or_else(|| {
                info.iter()
                    .find(|(key, _)| key.ends_with(name))
                    .map(|(_, value)| *value)
            })
        };
        if let Some(total) = lookup("MemTotal") {
            let distance =
                crate::platform::linux::sysfs::read_attr(root.join(&entry).join("distance"))
                    .ok()
                    .flatten()
                    .map(|text| parse_numa_distance(&text))
                    .unwrap_or_default();
            let cpulist =
                crate::platform::linux::sysfs::read_attr(root.join(&entry).join("cpulist"))
                    .ok()
                    .flatten()
                    .and_then(|text| valid_cpulist(&text));
            nodes.push(crate::model::snapshot::NumaMemory {
                node,
                total_bytes: total,
                free_bytes: lookup("MemFree").unwrap_or(0),
                distance,
                cpulist,
            });
        }
    }
    nodes.sort_by_key(|node| node.node);
    nodes
}

fn collect_zram() -> Vec<crate::model::snapshot::ZramDevice> {
    let mut devices = Vec::new();
    for entry in crate::platform::linux::sysfs::list_dir("/sys/class/block") {
        if !entry.starts_with("zram") {
            continue;
        }
        let base = format!("/sys/class/block/{entry}");
        let disksize = crate::platform::linux::sysfs::read_parse::<u64>(format!("{base}/disksize"));
        if let Ok(contents) = std::fs::read_to_string(format!("{base}/mm_stat")) {
            devices.push(parse_zram_mm_stat(&entry, disksize, &contents));
        }
    }
    devices
}

/// Parse `/proc/pressure/memory` into `(some avg10, full avg10)` percentages.
pub fn parse_pressure(contents: &str) -> (Option<f64>, Option<f64>) {
    let mut some = None;
    let mut full = None;
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let kind = fields.next();
        let avg10 = fields
            .find_map(|field| field.strip_prefix("avg10="))
            .and_then(|value| value.parse::<f64>().ok());
        match kind {
            Some("some") => some = avg10,
            Some("full") => full = avg10,
            _ => {}
        }
    }
    (some, full)
}

fn read_swap_pages() -> Option<(u64, u64)> {
    let contents = std::fs::read_to_string("/proc/vmstat").ok()?;
    let mut swap_in = None;
    let mut swap_out = None;
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("pswpin") => swap_in = fields.next().and_then(|value| value.parse().ok()),
            Some("pswpout") => swap_out = fields.next().and_then(|value| value.parse().ok()),
            _ => {}
        }
    }
    swap_in.zip(swap_out)
}

/// Parse `/proc/swaps`. Sizes are KiB in the kernel file and converted to bytes.
pub fn parse_swaps(contents: &str) -> Vec<SwapDeviceSample> {
    contents
        .lines()
        .skip(1)
        .take(64)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?.to_string();
            let kind = fields.next()?;
            let size_kib = fields.next()?.parse::<u64>().ok()?;
            let used_kib = fields.next()?.parse::<u64>().ok()?;
            let priority = fields.next()?.parse::<i32>().ok()?;
            let kind = if name.contains("zram") {
                SwapKind::Zram
            } else {
                match kind {
                    "partition" => SwapKind::Partition,
                    "file" => SwapKind::File,
                    _ => SwapKind::Unknown,
                }
            };
            Some(SwapDeviceSample {
                name,
                kind,
                size_bytes: size_kib.saturating_mul(1024),
                used_bytes: used_kib.saturating_mul(1024),
                priority,
                availability: Availability::Available,
                source: "/proc/swaps".to_string(),
            })
        })
        .collect()
}

fn collect_swap_devices() -> Vec<SwapDeviceSample> {
    std::fs::read_to_string("/proc/swaps")
        .map(|contents| parse_swaps(&contents))
        .unwrap_or_default()
}

/// Stateful memory sampler for swap rates and page faults.
#[derive(Debug, Default)]
pub struct MemoryCollector {
    previous_swap: Option<(u64, u64)>,
    previous_faults: Option<(u64, u64)>,
}

impl MemoryCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&mut self, elapsed: Duration) -> MemorySample {
        let page = page_size();
        let info = std::fs::read_to_string("/proc/meminfo")
            .map(|contents| parse_meminfo(&contents))
            .unwrap_or_default();
        let current_swap = read_swap_pages();
        let mut sample =
            derive_memory_sample(&info, page, self.previous_swap, current_swap, elapsed);
        self.previous_swap = current_swap;
        let current_faults = std::fs::read_to_string("/proc/vmstat")
            .ok()
            .and_then(|contents| {
                let (minor, major) = parse_vmstat_faults(&contents);
                minor.zip(major)
            });
        let (minor, major) = fault_rates(self.previous_faults, current_faults, elapsed);
        sample.minor_faults_per_sec = minor;
        sample.major_faults_per_sec = major;
        self.previous_faults = current_faults;
        sample.numa_nodes = collect_numa_memory();
        sample.zram_devices = collect_zram();
        sample.edac = collect_edac();
        sample.swap_devices = collect_swap_devices();
        sample.zswap_enabled =
            crate::platform::linux::sysfs::read_attr("/sys/module/zswap/parameters/enabled")
                .ok()
                .flatten()
                .map(|value| value.starts_with('Y') || value.starts_with('y') || value == "1");
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "\
MemTotal:       16000000 kB
MemFree:         1000000 kB
MemAvailable:    8000000 kB
Buffers:          200000 kB
Cached:          4000000 kB
SwapCached:        10000 kB
SReclaimable:     500000 kB
Shmem:            100000 kB
SwapTotal:       2000000 kB
SwapFree:        1500000 kB
";

    #[test]
    fn meminfo_is_converted_to_bytes() {
        let info = parse_meminfo(MEMINFO);
        assert_eq!(info["MemTotal"], 16_000_000 * 1024);
        assert_eq!(info["SwapFree"], 1_500_000 * 1024);
    }

    #[test]
    fn available_is_not_free_and_used_uses_available() {
        let info = parse_meminfo(MEMINFO);
        let sample = derive_memory_sample(&info, 4096, None, None, Duration::from_secs(1));
        assert_eq!(sample.available_bytes, Some(8_000_000 * 1024));
        assert_eq!(sample.free_bytes, Some(1_000_000 * 1024));
        assert_eq!(sample.used_bytes, Some(8_000_000 * 1024));
        assert_ne!(sample.used_bytes, Some(15_000_000 * 1024));
    }

    #[test]
    fn cached_excludes_shared_memory() {
        let info = parse_meminfo(MEMINFO);
        let sample = derive_memory_sample(&info, 4096, None, None, Duration::from_secs(1));
        assert_eq!(
            sample.cached_bytes,
            Some((4_000_000 + 500_000 - 100_000) * 1024)
        );
        assert_eq!(sample.reclaimable_bytes, Some(500_000 * 1024));
    }

    #[test]
    fn swap_used_and_activity() {
        let info = parse_meminfo(MEMINFO);
        let sample = derive_memory_sample(
            &info,
            4096,
            Some((100, 200)),
            Some((356, 200)),
            Duration::from_secs(2),
        );
        assert_eq!(sample.swap_used_bytes, Some(500_000 * 1024));
        assert_eq!(sample.swap_in_bytes_per_sec, Some(256.0 * 4096.0 / 2.0));
        // Counter reset is rejected instead of producing a bogus rate.
        let reset = derive_memory_sample(
            &info,
            4096,
            Some((500, 200)),
            Some((100, 200)),
            Duration::from_secs(2),
        );
        assert_eq!(reset.swap_in_bytes_per_sec, None);
    }

    #[test]
    fn extended_memory_fields_are_reported() {
        let info = parse_meminfo(
            "MemTotal: 1000 kB\nMemAvailable: 500 kB\nAnonPages: 200 kB\nSlab: 50 kB\nHugePages_Total: 4\nHugePages_Free: 2\nHugepagesize: 2048 kB\n",
        );
        let sample = derive_memory_sample(&info, 4096, None, None, Duration::from_secs(1));
        assert_eq!(sample.anonymous_bytes, Some(200 * 1024));
        assert_eq!(sample.slab_bytes, Some(50 * 1024));
        assert_eq!(sample.hugepages_total, Some(4));
        assert_eq!(sample.hugepages_free, Some(2));
        assert_eq!(sample.hugepage_size_bytes, Some(2048 * 1024));
        assert_eq!(sample.numa_nodes.len(), 0);
    }

    #[test]
    fn page_fault_rates_use_deltas_and_reject_resets() {
        let (minor, major) = parse_vmstat_faults("pgfault 1000\npgmajfault 20\n");
        assert_eq!((minor, major), (Some(1000), Some(20)));
        let rates = fault_rates(Some((500, 10)), Some((1500, 30)), Duration::from_secs(2));
        assert_eq!(rates, (Some(500.0), Some(10.0)));
        assert_eq!(
            fault_rates(Some((500, 10)), Some((100, 5)), Duration::from_secs(2)),
            (None, None)
        );
        assert_eq!(
            fault_rates(None, Some((1, 1)), Duration::from_secs(1)),
            (None, None)
        );
    }

    #[test]
    fn zram_mm_stat_is_parsed_as_documented() {
        let device = parse_zram_mm_stat("zram0", Some(1_000_000), "4096 2048 1024 0 0 0 0 0 0 0 0");
        assert_eq!(device.name, "zram0");
        assert_eq!(device.disksize_bytes, Some(1_000_000));
        assert_eq!(device.original_bytes, Some(4096));
        assert_eq!(device.compressed_bytes, Some(2048));
        assert_eq!(device.memory_used_bytes, Some(1024));
        let empty = parse_zram_mm_stat("zram1", None, "malformed");
        assert_eq!(empty.original_bytes, None);
    }

    #[test]
    fn pressure_parsing() {
        let text = "some avg10=1.25 avg60=0.50 avg300=0.10 total=1234\nfull avg10=0.75 avg60=0.25 avg300=0.05 total=567\n";
        assert_eq!(parse_pressure(text), (Some(1.25), Some(0.75)));
        assert_eq!(parse_pressure("garbage"), (None, None));
    }

    #[test]
    fn swap_devices_are_parsed_from_kib_without_summing_domains() {
        let contents = "\
Filename                                Type            Size            Used            Priority
/dev/nvme0n1p3                          partition       8388604         0               -2
/swapfile                               file            2097148         524288          0
/dev/zram0                              partition       4194300         1048575         100
malformed line
";
        let devices = parse_swaps(contents);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].kind, SwapKind::Partition);
        assert_eq!(devices[0].size_bytes, 8_388_604 * 1024);
        assert_eq!(devices[1].kind, SwapKind::File);
        assert_eq!(devices[1].priority, 0);
        assert_eq!(devices[2].kind, SwapKind::Zram);
        assert_eq!(devices[2].used_percent(), Some(25.0));
        assert_ne!(devices[0].stable_id(), devices[1].stable_id());
    }

    #[test]
    fn numa_distance_and_cpulist_come_from_the_kernel() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        for (node, distance, cpulist) in
            [("node0", "10 21\n", "0-3\n"), ("node1", "21 10\n", "4-7\n")]
        {
            let base = dir.path().join(node);
            fs::create_dir_all(&base).unwrap();
            fs::write(
                base.join("meminfo"),
                "Node 0 MemTotal: 1000 kB\nNode 0 MemFree: 500 kB\n",
            )
            .unwrap();
            fs::write(base.join("distance"), distance).unwrap();
            fs::write(base.join("cpulist"), cpulist).unwrap();
        }
        let nodes = collect_numa_memory_from(dir.path());
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].node, 0);
        assert_eq!(nodes[0].distance, vec![10, 21]);
        assert_eq!(nodes[0].cpulist.as_deref(), Some("0-3"));
        assert_eq!(nodes[1].distance, vec![21, 10]);
    }

    #[test]
    fn invalid_numa_distance_and_cpulist_are_ignored() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("node0");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("meminfo"), "MemTotal: 1000 kB\nMemFree: 500 kB\n").unwrap();
        fs::write(base.join("distance"), "10 bad 2000 -1\n").unwrap();
        fs::write(base.join("cpulist"), "bad;rm -rf\n").unwrap();
        let nodes = collect_numa_memory_from(dir.path());
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].distance, vec![10]);
        assert_eq!(nodes[0].cpulist, None);
    }
}
