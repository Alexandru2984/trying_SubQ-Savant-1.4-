//! Network interface inventory and throughput from `/sys/class/net` and
//! `/proc/net/dev`.
//!
//! No packet payloads, addresses (MAC/IP), or connection data are read.
//! Aggregate throughput excludes loopback and virtual interfaces so the same
//! traffic is not counted several times.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use crate::model::snapshot::{NetInfo, NetworkSample};
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// Cumulative interface counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetCounters {
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub rx_errors: u64,
    pub rx_dropped: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
    pub tx_errors: u64,
    pub tx_dropped: u64,
}

/// Parse `/proc/net/dev`.
pub fn parse_net_dev(contents: &str) -> HashMap<String, NetCounters> {
    let mut result = HashMap::new();
    for line in contents.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let values: Vec<u64> = rest
            .split_whitespace()
            .map(|field| field.parse().unwrap_or(0))
            .collect();
        if values.len() < 16 {
            continue;
        }
        result.insert(
            name.to_string(),
            NetCounters {
                rx_bytes: values[0],
                rx_packets: values[1],
                rx_errors: values[2],
                rx_dropped: values[3],
                tx_bytes: values[8],
                tx_packets: values[9],
                tx_errors: values[10],
                tx_dropped: values[11],
            },
        );
    }
    result
}

/// Derived per-interface rates.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NetRates {
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
    pub rx_packets_per_sec: f64,
    pub tx_packets_per_sec: f64,
}

/// Compute rates. Counter resets (interface recreated) yield `None`.
pub fn rates_between(
    previous: &NetCounters,
    current: &NetCounters,
    elapsed: Duration,
) -> Option<NetRates> {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0
        || current.rx_bytes < previous.rx_bytes
        || current.tx_bytes < previous.tx_bytes
        || current.rx_packets < previous.rx_packets
        || current.tx_packets < previous.tx_packets
    {
        return None;
    }
    Some(NetRates {
        rx_bytes_per_sec: (current.rx_bytes - previous.rx_bytes) as f64 / seconds,
        tx_bytes_per_sec: (current.tx_bytes - previous.tx_bytes) as f64 / seconds,
        rx_packets_per_sec: (current.rx_packets - previous.rx_packets) as f64 / seconds,
        tx_packets_per_sec: (current.tx_packets - previous.tx_packets) as f64 / seconds,
    })
}

/// Classify an interface from sysfs without reading its addresses.
pub fn interface_kind(name: &str) -> (String, bool) {
    let base = format!("/sys/class/net/{name}");
    let is_loopback = name == "lo" || read_parse::<u64>(format!("{base}/type")) == Some(772);
    if is_loopback {
        return ("loopback".to_string(), false);
    }
    let has_device = std::path::Path::new(&format!("{base}/device")).exists();
    let wireless = std::path::Path::new(&format!("{base}/wireless")).exists()
        || std::path::Path::new(&format!("{base}/phy80211")).exists();
    let kind = if wireless {
        "wifi"
    } else if has_device {
        "ethernet"
    } else if name.starts_with("wg") || name.starts_with("tun") || name.starts_with("tap") {
        "vpn"
    } else if name.starts_with("docker")
        || name.starts_with("veth")
        || name.starts_with("br-")
        || name.starts_with("virbr")
    {
        "container"
    } else if name.starts_with("bridge") || name.starts_with("virbr") {
        "bridge"
    } else {
        "virtual"
    };
    (kind.to_string(), !has_device)
}

/// Negotiated speed from sysfs. Drivers report -1 when the link is down or the
/// speed is unknown; zero and implausible values are also unavailable.
pub fn interface_speed_from(root: &Path, name: &str) -> Option<u64> {
    read_parse::<i64>(root.join(name).join("speed"))
        .filter(|speed| *speed > 0 && *speed <= 1_000_000)
        .map(|speed| speed as u64)
}

/// Collect static interface inventory (no MAC or IP addresses).
pub fn collect_network_info() -> Vec<NetInfo> {
    let mut interfaces = Vec::new();
    for name in list_dir("/sys/class/net") {
        let base = format!("/sys/class/net/{name}");
        let (kind, virtual_interface) = interface_kind(&name);
        let speed_mbps = interface_speed_from(Path::new("/sys/class/net"), &name);
        interfaces.push(NetInfo {
            name,
            kind,
            virtual_interface,
            operational_state: read_attr(format!("{base}/operstate")).ok().flatten(),
            speed_mbps,
            mtu: read_parse(format!("{base}/mtu")),
        });
    }
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    interfaces
}

/// Stateful network sampler.
#[derive(Debug, Default)]
pub struct NetworkCollector {
    previous: HashMap<String, NetCounters>,
    inventory: Vec<NetInfo>,
}

impl NetworkCollector {
    pub fn new() -> Self {
        Self {
            previous: HashMap::new(),
            inventory: collect_network_info(),
        }
    }

    pub fn sample(&mut self, elapsed: Duration) -> Vec<NetworkSample> {
        let counters = std::fs::read_to_string("/proc/net/dev")
            .map(|contents| parse_net_dev(&contents))
            .unwrap_or_default();
        let mut samples = Vec::new();
        let mut names: Vec<&String> = counters.keys().collect();
        names.sort();
        for name in names {
            let current = counters[name];
            let rates = self
                .previous
                .get(name)
                .and_then(|previous| rates_between(previous, &current, elapsed));
            self.previous.insert(name.clone(), current);
            samples.push(NetworkSample {
                name: name.clone(),
                rx_bytes_per_sec: rates.map(|r| r.rx_bytes_per_sec),
                tx_bytes_per_sec: rates.map(|r| r.tx_bytes_per_sec),
                rx_packets_per_sec: rates.map(|r| r.rx_packets_per_sec),
                tx_packets_per_sec: rates.map(|r| r.tx_packets_per_sec),
                rx_bytes_total: Some(current.rx_bytes),
                tx_bytes_total: Some(current.tx_bytes),
                rx_errors: Some(current.rx_errors),
                tx_errors: Some(current.tx_errors),
                rx_dropped: Some(current.rx_dropped),
                tx_dropped: Some(current.tx_dropped),
                speed_mbps: interface_speed_from(Path::new("/sys/class/net"), name),
            });
        }
        self.previous.retain(|name, _| counters.contains_key(name));
        samples
    }

    pub fn inventory(&self) -> &[NetInfo] {
        &self.inventory
    }

    /// Sum of rates over physical, non-loopback interfaces only.
    pub fn aggregate(&self, samples: &[NetworkSample]) -> (Option<f64>, Option<f64>) {
        let physical: Vec<&str> = self
            .inventory
            .iter()
            .filter(|info| !info.virtual_interface && info.kind != "loopback")
            .map(|info| info.name.as_str())
            .collect();
        let mut rx = 0.0;
        let mut tx = 0.0;
        let mut saw_rx = false;
        let mut saw_tx = false;
        for sample in samples {
            if !physical.contains(&sample.name.as_str()) {
                continue;
            }
            if let Some(value) = sample.rx_bytes_per_sec {
                rx += value;
                saw_rx = true;
            }
            if let Some(value) = sample.tx_bytes_per_sec {
                tx += value;
                saw_tx = true;
            }
        }
        (saw_rx.then_some(rx), saw_tx.then_some(tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET_DEV: &str = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 5000 50 0 0 0 0 0 0 5000 50 0 0 0 0 0 0
 wlan0: 100000 200 1 2 0 0 0 0 50000 100 3 4 0 0 0 0
";

    #[test]
    fn parses_net_dev_fields() {
        let parsed = parse_net_dev(NET_DEV);
        let wlan = parsed.get("wlan0").unwrap();
        assert_eq!(wlan.rx_bytes, 100_000);
        assert_eq!(wlan.rx_errors, 1);
        assert_eq!(wlan.rx_dropped, 2);
        assert_eq!(wlan.tx_bytes, 50_000);
        assert_eq!(wlan.tx_errors, 3);
        assert_eq!(wlan.tx_dropped, 4);
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn interface_speed_fixture_handles_down_and_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        for (name, speed) in [("eth0", "1000\n"), ("wlan0", "-1\n"), ("bad", "0\n")] {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("speed"), speed).unwrap();
        }
        assert_eq!(interface_speed_from(dir.path(), "eth0"), Some(1000));
        assert_eq!(interface_speed_from(dir.path(), "wlan0"), None);
        assert_eq!(interface_speed_from(dir.path(), "bad"), None);
        assert_eq!(interface_speed_from(dir.path(), "missing"), None);
    }

    #[test]
    fn utilization_requires_speed_and_uses_the_busiest_direction() {
        let sample = NetworkSample {
            speed_mbps: Some(1000),
            rx_bytes_per_sec: Some(62_500_000.0),
            tx_bytes_per_sec: Some(125_000_000.0),
            ..NetworkSample::default()
        };
        assert_eq!(sample.utilization_percent(), Some(100.0));
        let no_speed = NetworkSample {
            speed_mbps: None,
            ..sample
        };
        assert_eq!(no_speed.utilization_percent(), None);
    }

    #[test]
    fn rates_use_deltas() {
        let prev = NetCounters {
            rx_bytes: 1000,
            tx_bytes: 2000,
            rx_packets: 10,
            tx_packets: 20,
            ..Default::default()
        };
        let cur = NetCounters {
            rx_bytes: 3000,
            tx_bytes: 4000,
            rx_packets: 30,
            tx_packets: 60,
            ..Default::default()
        };
        let rates = rates_between(&prev, &cur, Duration::from_secs(2)).unwrap();
        assert_eq!(rates.rx_bytes_per_sec, 1000.0);
        assert_eq!(rates.tx_bytes_per_sec, 1000.0);
        assert_eq!(rates.rx_packets_per_sec, 10.0);
        assert_eq!(rates.tx_packets_per_sec, 20.0);
    }

    #[test]
    fn reset_and_zero_interval_are_rejected() {
        let prev = NetCounters {
            rx_bytes: 1000,
            ..Default::default()
        };
        let reset = NetCounters {
            rx_bytes: 10,
            ..Default::default()
        };
        assert!(rates_between(&prev, &reset, Duration::from_secs(1)).is_none());
        assert!(rates_between(&prev, &prev, Duration::ZERO).is_none());
    }

    #[test]
    fn malformed_lines_are_ignored() {
        assert!(parse_net_dev("bad line\neth0: 1 2 3\n").is_empty());
    }
}
