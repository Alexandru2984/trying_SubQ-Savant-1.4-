//! Memory and swap telemetry from `/proc/meminfo`, `/proc/vmstat` and
//! `/proc/pressure/memory`.
//!
//! `MemAvailable` is used as the kernel's estimate of memory usable for new
//! work; it is never replaced with `MemFree`.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::model::snapshot::MemorySample;
use crate::platform::linux::page_size;

/// Parse `/proc/meminfo` values into bytes (the kernel reports KiB).
pub fn parse_meminfo(contents: &str) -> BTreeMap<String, u64> {
    let mut values = BTreeMap::new();
    for line in contents.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(number) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(kib) = number.parse::<u64>() {
            values.insert(key.trim().to_string(), kib.saturating_mul(1024));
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
    }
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

/// Stateful memory sampler for swap rates.
#[derive(Debug, Default)]
pub struct MemoryCollector {
    previous_swap: Option<(u64, u64)>,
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
        let sample = derive_memory_sample(&info, page, self.previous_swap, current_swap, elapsed);
        self.previous_swap = current_swap;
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
    fn pressure_parsing() {
        let text = "some avg10=1.25 avg60=0.50 avg300=0.10 total=1234\nfull avg10=0.75 avg60=0.25 avg300=0.05 total=567\n";
        assert_eq!(parse_pressure(text), (Some(1.25), Some(0.75)));
        assert_eq!(parse_pressure("garbage"), (None, None));
    }
}
