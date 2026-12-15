//! Derived metric values and shared formatting.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn series(&self, id: &str) -> Vec<SeriesPoint> {
        let window_ms = self.settings.chart_window.seconds() * 1000;
        self.histories
            .get(id)
            .map(|history| {
                history.recent_downsampled(hardwarescope::model::unix_millis(), window_ms, 140)
            })
            .unwrap_or_default()
    }

    pub(crate) fn memory_percent(&self) -> Option<f64> {
        let memory = &self.snapshot.memory;
        if memory.total_bytes == 0 {
            return None;
        }
        memory
            .used_bytes
            .map(|used| used as f64 / memory.total_bytes as f64 * 100.0)
    }

    pub(crate) fn swap_percent(&self) -> Option<f64> {
        let memory = &self.snapshot.memory;
        if memory.swap_total_bytes == 0 {
            return None;
        }
        memory
            .swap_used_bytes
            .map(|used| used as f64 / memory.swap_total_bytes as f64 * 100.0)
    }

    pub(crate) fn cpu_temperature(&self) -> (Option<f64>, Availability) {
        let preferred = ["coretemp", "k10temp", "zenpower", "cpu_thermal", "acpitz"];
        let mut best: Option<&SensorReading> = None;
        for sensor in &self.snapshot.sensors {
            if sensor.category != SensorCategory::Temperature {
                continue;
            }
            let label = sensor.label.to_ascii_lowercase();
            let relevant = preferred.contains(&sensor.chip.as_str())
                || label.contains("package")
                || label.contains("tctl")
                || label.contains("tdie")
                || sensor.label.starts_with("x86_pkg_temp");
            if !relevant {
                continue;
            }
            if best.is_none_or(|current| {
                sensor.value.unwrap_or(f64::MIN) > current.value.unwrap_or(f64::MIN)
            }) {
                best = Some(sensor);
            }
        }
        match best {
            Some(sensor) => (sensor.value, sensor.availability),
            None => (None, Availability::Unsupported),
        }
    }

    pub(crate) fn aggregate_network(&self) -> (Option<f64>, Option<f64>) {
        self.aggregate_network_for(&self.snapshot)
    }

    pub(crate) fn aggregate_network_for(
        &self,
        snapshot: &hardwarescope::model::snapshot::Snapshot,
    ) -> (Option<f64>, Option<f64>) {
        let physical: HashSet<&str> = self
            .inventory
            .network
            .iter()
            .filter(|interface| !interface.virtual_interface && interface.kind != "loopback")
            .map(|interface| interface.name.as_str())
            .collect();
        let (mut rx, mut tx) = (0.0, 0.0);
        let (mut has_rx, mut has_tx) = (false, false);
        for sample in &snapshot.networks {
            if !physical.contains(sample.name.as_str()) {
                continue;
            }
            if let Some(value) = sample.rx_bytes_per_sec {
                rx += value;
                has_rx = true;
            }
            if let Some(value) = sample.tx_bytes_per_sec {
                tx += value;
                has_tx = true;
            }
        }
        (has_rx.then_some(rx), has_tx.then_some(tx))
    }

    pub(crate) fn storage_utilization(&self) -> Option<f64> {
        self.snapshot
            .disks
            .iter()
            .filter_map(|disk| disk.utilization_percent)
            .reduce(f64::max)
    }

    pub(crate) fn uptime_seconds(&self) -> f64 {
        let elapsed = hardwarescope::model::unix_millis()
            .saturating_sub(self.inventory.collected_at_ms) as f64
            / 1000.0;
        self.inventory.uptime_s + elapsed
    }

    pub(crate) fn freshness_text(&self, fresh: bool, sampled_at_ms: Option<u64>) -> String {
        let Some(at) = sampled_at_ms else {
            return self.tr("common.not_sampled").to_string();
        };
        let age_s = hardwarescope::model::unix_millis().saturating_sub(at) / 1000;
        let stale_after = (self.settings.sampling_interval_ms / 1000).max(1) * 3;
        let state = if fresh {
            self.tr("freshness.now")
        } else if age_s > stale_after {
            self.tr("freshness.stale")
        } else {
            self.tr("freshness.pending")
        };
        format!("{state} · {age_s}s")
    }

    pub(crate) fn temperature_text(&self, celsius: Option<f64>) -> String {
        celsius
            .map(|value| {
                format!(
                    "{:.1} {}",
                    self.settings.temperature_unit.convert(value),
                    self.settings.temperature_unit.symbol()
                )
            })
            .unwrap_or_else(|| self.tr("common.unavailable").to_string())
    }

    pub(crate) fn size_text(&self, bytes: u64) -> String {
        match self.settings.data_unit {
            hardwarescope::config::DataUnit::Binary => Unit::Bytes.format(bytes as f64),
            hardwarescope::config::DataUnit::Decimal => {
                hardwarescope::model::units::format_bytes_decimal(bytes as f64)
            }
        }
    }
}
