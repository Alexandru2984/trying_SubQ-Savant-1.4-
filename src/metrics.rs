//! Flatten a snapshot into self-describing metrics for recording, reports and
//! CSV/JSON export. Process details are intentionally excluded.

use crate::model::snapshot::Snapshot;
use crate::model::{Availability, Metric, MetricKind, Unit};

fn push(metrics: &mut Vec<Metric>, metric: Metric) {
    metrics.push(metric);
}

/// Flatten one snapshot. Unavailable fields become explicitly unavailable
/// metrics, never zeros.
pub fn flatten_snapshot(snapshot: &Snapshot, timestamp_ms: u64) -> Vec<Metric> {
    let mut metrics = Vec::new();
    let cpu = &snapshot.cpu;
    push(
        &mut metrics,
        Metric::new(
            "cpu.usage.total",
            "CPU total utilization",
            Unit::Percent,
            MetricKind::DerivedRate,
            "/proc/stat",
            cpu.total_usage_percent,
            timestamp_ms,
        ),
    );
    for (id, label, value) in [
        ("cpu.usage.user", "CPU user time", cpu.user_percent),
        ("cpu.usage.system", "CPU system time", cpu.system_percent),
        ("cpu.usage.idle", "CPU idle time", cpu.idle_percent),
        ("cpu.usage.iowait", "CPU I/O wait", cpu.iowait_percent),
        ("cpu.usage.irq", "CPU IRQ time", cpu.irq_percent),
    ] {
        push(
            &mut metrics,
            Metric::new(
                id,
                label,
                Unit::Percent,
                MetricKind::DerivedRate,
                "/proc/stat",
                value,
                timestamp_ms,
            ),
        );
    }
    push(
        &mut metrics,
        Metric::new(
            "cpu.frequency.average",
            "CPU average reported frequency",
            Unit::Hertz,
            MetricKind::Instantaneous,
            "/sys/devices/system/cpu/*/cpufreq/scaling_cur_freq",
            cpu.average_frequency_hz,
            timestamp_ms,
        ),
    );
    for core in &cpu.per_core {
        push(
            &mut metrics,
            Metric::new(
                format!("cpu.core.{}.usage", core.id),
                format!("Logical processor {} utilization", core.id),
                Unit::Percent,
                MetricKind::DerivedRate,
                "/proc/stat",
                core.usage_percent,
                timestamp_ms,
            ),
        );
        if let Some(frequency) = core.frequency_hz {
            push(
                &mut metrics,
                Metric::new(
                    format!("cpu.core.{}.frequency", core.id),
                    format!("Logical processor {} reported frequency", core.id),
                    Unit::Hertz,
                    MetricKind::Instantaneous,
                    "/sys/devices/system/cpu/cpufreq",
                    Some(frequency),
                    timestamp_ms,
                ),
            );
        }
    }
    push(
        &mut metrics,
        Metric::new(
            "cpu.load.1",
            "Load average (1 minute)",
            Unit::LoadAverage,
            MetricKind::Instantaneous,
            "/proc/loadavg",
            Some(cpu.load_average.one),
            timestamp_ms,
        ),
    );

    let memory = &snapshot.memory;
    for (id, label, unit, value) in [
        (
            "memory.total",
            "Memory total",
            Unit::Bytes,
            Some(memory.total_bytes as f64),
        ),
        (
            "memory.available",
            "Memory available (MemAvailable)",
            Unit::Bytes,
            memory.available_bytes.map(|value| value as f64),
        ),
        (
            "memory.used",
            "Memory used",
            Unit::Bytes,
            memory.used_bytes.map(|value| value as f64),
        ),
        (
            "memory.cached",
            "Memory cached",
            Unit::Bytes,
            memory.cached_bytes.map(|value| value as f64),
        ),
        (
            "memory.swap.used",
            "Swap used",
            Unit::Bytes,
            memory.swap_used_bytes.map(|value| value as f64),
        ),
    ] {
        push(
            &mut metrics,
            Metric::new(
                id,
                label,
                unit,
                MetricKind::Instantaneous,
                "/proc/meminfo",
                value,
                timestamp_ms,
            ),
        );
    }
    push(
        &mut metrics,
        Metric::new(
            "memory.pressure.some",
            "Memory pressure (some, 10 s average)",
            Unit::Percent,
            MetricKind::Instantaneous,
            "/proc/pressure/memory",
            memory.pressure_some_avg10,
            timestamp_ms,
        ),
    );
    for edac in memory.edac.iter().take(64) {
        for (suffix, label, value) in [
            ("corrected", "EDAC corrected errors", edac.corrected_errors),
            (
                "uncorrected",
                "EDAC uncorrected errors",
                edac.uncorrected_errors,
            ),
        ] {
            let id = format!(
                "memory.edac.{}.{suffix}",
                edac.identifier().replace(':', ".")
            );
            let availability = if edac.availability == Availability::Available && value.is_none() {
                Availability::NotSampled
            } else {
                edac.availability
            };
            let metric = match value {
                Some(value) if availability == Availability::Available => Metric::new(
                    id.as_str(),
                    label,
                    Unit::Count,
                    MetricKind::Cumulative,
                    edac.source.as_str(),
                    Some(value as f64),
                    timestamp_ms,
                ),
                _ => Metric::unavailable(
                    id.as_str(),
                    label,
                    Unit::Count,
                    MetricKind::Cumulative,
                    edac.source.as_str(),
                    availability,
                    timestamp_ms,
                ),
            };
            push(&mut metrics, metric);
        }
    }

    for cooling in &snapshot.cooling_devices {
        let id = format!("cooling.{}.utilization", cooling.name);
        let label = format!("{} utilization", cooling.kind);
        let metric = match cooling.utilization_percent() {
            Some(value) => Metric::new(
                id.as_str(),
                label,
                Unit::Percent,
                MetricKind::Instantaneous,
                cooling.source.as_str(),
                Some(value),
                timestamp_ms,
            ),
            None => Metric::unavailable(
                id.as_str(),
                label,
                Unit::Percent,
                MetricKind::Instantaneous,
                cooling.source.as_str(),
                cooling.availability,
                timestamp_ms,
            ),
        };
        push(&mut metrics, metric);
    }

    for state in snapshot
        .cpu_idle
        .states
        .iter()
        .filter(|_| snapshot.diagnostics_fresh)
    {
        let mut metric = Metric::new(
            format!("cpu.idle.{}.residency", state.index),
            format!("CPU idle {} residency", state.name),
            Unit::Percent,
            MetricKind::DerivedRate,
            "/sys/devices/system/cpu/cpu*/cpuidle",
            state.residency_percent,
            timestamp_ms,
        );
        if state.residency_percent.is_none() {
            metric.availability = Availability::NotSampled;
        }
        push(&mut metrics, metric);
    }
    if snapshot.diagnostics_fresh {
        push(
            &mut metrics,
            Metric::new(
                "cpu.throttle.package.total",
                "Package thermal throttle count",
                Unit::Count,
                MetricKind::Cumulative,
                "/sys/devices/system/cpu/cpu0/thermal_throttle",
                snapshot.throttling.package_count.map(|value| value as f64),
                timestamp_ms,
            ),
        );
        push(
            &mut metrics,
            Metric::new(
                "cpu.throttle.package.delta",
                "Package thermal throttle events in the last interval",
                Unit::Count,
                MetricKind::DerivedRate,
                "/sys/devices/system/cpu/cpu0/thermal_throttle",
                snapshot.throttling.package_delta.map(|value| value as f64),
                timestamp_ms,
            ),
        );
    }

    for disk in &snapshot.disks {
        for (suffix, label, unit, value) in [
            (
                "read",
                "read",
                Unit::BytesPerSecond,
                disk.read_bytes_per_sec,
            ),
            (
                "write",
                "write",
                Unit::BytesPerSecond,
                disk.write_bytes_per_sec,
            ),
            (
                "utilization",
                "utilization",
                Unit::Percent,
                disk.utilization_percent,
            ),
        ] {
            push(
                &mut metrics,
                Metric::new(
                    format!("disk.{}.{}", disk.name, suffix),
                    format!("Disk {} {label}", disk.name),
                    unit,
                    MetricKind::DerivedRate,
                    "/proc/diskstats",
                    value,
                    timestamp_ms,
                )
                .with_device(disk.name.clone()),
            );
        }
    }

    for network in &snapshot.networks {
        for (suffix, label, value) in [
            ("rx", "receive", network.rx_bytes_per_sec),
            ("tx", "transmit", network.tx_bytes_per_sec),
        ] {
            push(
                &mut metrics,
                Metric::new(
                    format!("network.{}.{suffix}", network.name),
                    format!("Network {} {label}", network.name),
                    Unit::BytesPerSecond,
                    MetricKind::DerivedRate,
                    "/proc/net/dev",
                    value,
                    timestamp_ms,
                )
                .with_device(network.name.clone()),
            );
        }
        let utilization = network.utilization_percent();
        let availability = if utilization.is_some() {
            Availability::Available
        } else if network.speed_mbps.is_none() {
            Availability::Unsupported
        } else {
            Availability::NotSampled
        };
        let source = format!("/sys/class/net/{}/speed", network.name);
        let metric = match utilization {
            Some(value) => Metric::new(
                format!("network.{}.utilization", network.name),
                format!("Network {} utilization", network.name),
                Unit::Percent,
                MetricKind::DerivedRate,
                source.as_str(),
                Some(value),
                timestamp_ms,
            ),
            None => Metric::unavailable(
                format!("network.{}.utilization", network.name),
                format!("Network {} utilization", network.name),
                Unit::Percent,
                MetricKind::DerivedRate,
                source.as_str(),
                availability,
                timestamp_ms,
            ),
        };
        push(&mut metrics, metric.with_device(network.name.clone()));
    }

    for sensor in &snapshot.sensors {
        let label = format!("{} · {}", sensor.chip, sensor.label);
        let mut metric = match sensor.value {
            Some(value) if sensor.availability.is_available() => Metric::new(
                sensor.id.clone(),
                label,
                sensor.unit,
                MetricKind::Instantaneous,
                &sensor.source,
                Some(value),
                timestamp_ms,
            ),
            _ => Metric::unavailable(
                sensor.id.clone(),
                label,
                sensor.unit,
                MetricKind::Instantaneous,
                &sensor.source,
                sensor.availability,
                timestamp_ms,
            ),
        };
        if let Some(device) = &sensor.device {
            metric = metric.with_device(device.clone());
        }
        metrics.push(metric);
    }

    // Stale GPU state is kept for display but must not be recorded as a new
    // observation.
    for gpu in snapshot.gpus.iter().filter(|_| snapshot.gpu_fresh) {
        for (suffix, label, unit, value) in [
            (
                "utilization",
                "utilization",
                Unit::Percent,
                gpu.utilization_percent,
            ),
            (
                "memory_utilization",
                "memory utilization",
                Unit::Percent,
                gpu.memory_utilization_percent,
            ),
            (
                "temperature",
                "temperature",
                Unit::Celsius,
                gpu.temperature_c,
            ),
            ("power", "power", Unit::Watts, gpu.power_watts),
            (
                "vram_used",
                "VRAM used",
                Unit::Bytes,
                gpu.vram_used_bytes.map(|value| value as f64),
            ),
        ] {
            let mut metric = Metric::new(
                format!("gpu.{}.{}", gpu.id, suffix),
                format!("GPU {label}"),
                unit,
                MetricKind::VendorReported,
                &gpu.source,
                value,
                timestamp_ms,
            );
            // A suspended adapter supports these readings; it is only asleep.
            if value.is_none()
                && gpu.engine_utilization.availability == Availability::TemporarilyUnavailable
            {
                metric.availability = Availability::TemporarilyUnavailable;
            }
            push(&mut metrics, metric.with_device(gpu.id.clone()));
        }
        for (suffix, label, value) in [
            (
                "encoder",
                "encoder utilization",
                gpu.engine_utilization.encoder_percent,
            ),
            (
                "decoder",
                "decoder utilization",
                gpu.engine_utilization.decoder_percent,
            ),
        ] {
            let availability = if value.is_some() {
                Availability::Available
            } else if gpu.engine_utilization.availability == Availability::Available {
                Availability::NotSampled
            } else {
                gpu.engine_utilization.availability
            };
            let source = if gpu.engine_utilization.source.is_empty() {
                gpu.source.as_str()
            } else {
                gpu.engine_utilization.source.as_str()
            };
            let metric = match value {
                Some(value) => Metric::new(
                    format!("gpu.{}.{suffix}", gpu.id),
                    format!("GPU {label}"),
                    Unit::Percent,
                    MetricKind::VendorReported,
                    source,
                    Some(value),
                    timestamp_ms,
                ),
                None => Metric::unavailable(
                    format!("gpu.{}.{suffix}", gpu.id),
                    format!("GPU {label}"),
                    Unit::Percent,
                    MetricKind::VendorReported,
                    source,
                    availability,
                    timestamp_ms,
                ),
            };
            push(&mut metrics, metric.with_device(gpu.id.clone()));
        }
        let throttle_source = if gpu.throttle.source.is_empty() {
            gpu.source.as_str()
        } else {
            gpu.throttle.source.as_str()
        };
        let active = if gpu.throttle.availability == Availability::Available {
            Some(u8::from(gpu.throttle.throttled) as f64)
        } else {
            None
        };
        let active_metric = match active {
            Some(value) => Metric::new(
                format!("gpu.{}.throttle.active", gpu.id),
                "GPU throttle active".to_string(),
                Unit::Count,
                MetricKind::VendorReported,
                throttle_source,
                Some(value),
                timestamp_ms,
            ),
            None => Metric::unavailable(
                format!("gpu.{}.throttle.active", gpu.id),
                "GPU throttle active",
                Unit::Count,
                MetricKind::VendorReported,
                throttle_source,
                gpu.throttle.availability,
                timestamp_ms,
            ),
        };
        push(&mut metrics, active_metric.with_device(gpu.id.clone()));
        if gpu.throttle.availability == Availability::Available {
            for reason in &gpu.throttle.reasons {
                push(
                    &mut metrics,
                    Metric::new(
                        format!("gpu.{}.throttle.{}", gpu.id, reason.slug()),
                        format!("GPU throttle {}", reason.slug()),
                        Unit::Count,
                        MetricKind::VendorReported,
                        throttle_source,
                        Some(1.0),
                        timestamp_ms,
                    )
                    .with_device(gpu.id.clone()),
                );
            }
        }
        for (suffix, label, value, unit, availability, source) in [
            (
                "power.limit",
                "GPU configured power limit",
                gpu.power_limits.configured_watts,
                Unit::Watts,
                gpu.power_limits.availability,
                gpu.power_limits.source.as_str(),
            ),
            (
                "power.enforced_limit",
                "GPU enforced power limit",
                gpu.power_limits.enforced_watts,
                Unit::Watts,
                gpu.power_limits.availability,
                gpu.power_limits.source.as_str(),
            ),
            (
                "temperature.slowdown_limit",
                "GPU slowdown temperature",
                gpu.thermal_limits.slowdown_c,
                Unit::Celsius,
                gpu.thermal_limits.availability,
                gpu.thermal_limits.source.as_str(),
            ),
            (
                "temperature.shutdown_limit",
                "GPU shutdown temperature",
                gpu.thermal_limits.shutdown_c,
                Unit::Celsius,
                gpu.thermal_limits.availability,
                gpu.thermal_limits.source.as_str(),
            ),
        ] {
            let source = if source.is_empty() {
                gpu.source.as_str()
            } else {
                source
            };
            let metric = match value {
                Some(value) => Metric::new(
                    format!("gpu.{}.{suffix}", gpu.id),
                    label.to_string(),
                    unit,
                    MetricKind::VendorReported,
                    source,
                    Some(value),
                    timestamp_ms,
                ),
                None => Metric::unavailable(
                    format!("gpu.{}.{suffix}", gpu.id),
                    label,
                    unit,
                    MetricKind::VendorReported,
                    source,
                    availability,
                    timestamp_ms,
                ),
            };
            push(&mut metrics, metric.with_device(gpu.id.clone()));
        }
        for (suffix, label, value) in [
            (
                "ecc.corrected_volatile",
                "GPU corrected volatile ECC",
                gpu.ecc.corrected_volatile,
            ),
            (
                "ecc.uncorrected_volatile",
                "GPU uncorrected volatile ECC",
                gpu.ecc.uncorrected_volatile,
            ),
            (
                "ecc.corrected_aggregate",
                "GPU corrected aggregate ECC",
                gpu.ecc.corrected_aggregate,
            ),
            (
                "ecc.uncorrected_aggregate",
                "GPU uncorrected aggregate ECC",
                gpu.ecc.uncorrected_aggregate,
            ),
        ] {
            let source = if gpu.ecc.source.is_empty() {
                gpu.source.as_str()
            } else {
                gpu.ecc.source.as_str()
            };
            let metric = match value {
                Some(value) => Metric::new(
                    format!("gpu.{}.{suffix}", gpu.id),
                    label,
                    Unit::Count,
                    MetricKind::VendorReported,
                    source,
                    Some(value as f64),
                    timestamp_ms,
                ),
                None => Metric::unavailable(
                    format!("gpu.{}.{suffix}", gpu.id),
                    label,
                    Unit::Count,
                    MetricKind::VendorReported,
                    source,
                    gpu.ecc.availability,
                    timestamp_ms,
                ),
            };
            push(&mut metrics, metric.with_device(gpu.id.clone()));
        }
    }

    for battery in &snapshot.batteries {
        push(
            &mut metrics,
            Metric::new(
                format!("battery.{}.charge", battery.name),
                format!("Battery {} charge", battery.name),
                Unit::Percent,
                MetricKind::Instantaneous,
                "/sys/class/power_supply",
                battery.capacity_percent,
                timestamp_ms,
            )
            .with_device(battery.name.clone()),
        );
        push(
            &mut metrics,
            Metric::new(
                format!("battery.{}.power", battery.name),
                format!("Battery {} power", battery.name),
                Unit::Watts,
                MetricKind::Instantaneous,
                "/sys/class/power_supply",
                battery.power_w,
                timestamp_ms,
            )
            .with_device(battery.name.clone()),
        );
    }

    for domain in snapshot
        .power_domains
        .iter()
        .filter(|_| snapshot.diagnostics_fresh)
    {
        push(
            &mut metrics,
            Metric::new(
                format!("powercap.{}.power", domain.id),
                format!("RAPL {} average power", domain.name),
                Unit::Watts,
                MetricKind::Estimated,
                "/sys/class/powercap",
                domain.average_power_w,
                timestamp_ms,
            )
            .with_device(domain.id.clone()),
        );
    }

    metrics
}

/// Count metrics by availability state, for summary lines.
pub fn availability_counts(metrics: &[Metric]) -> std::collections::BTreeMap<Availability, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for metric in metrics {
        *counts.entry(metric.availability).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::snapshot::{
        CpuSample, DiskSample, GpuSample, MemoryErrorSample, MemorySample, NetworkSample,
        SensorCategory, SensorReading,
    };

    #[test]
    fn a_suspended_gpu_is_temporarily_unavailable_not_unsupported() {
        let snapshot = Snapshot {
            gpu_fresh: true,
            gpus: vec![crate::model::snapshot::GpuSample {
                id: "pci:0000:01:00.0".into(),
                engine_utilization: crate::model::snapshot::GpuEngineUtilization::unavailable(
                    Availability::TemporarilyUnavailable,
                    "nvml",
                ),
                ..Default::default()
            }],
            ..Default::default()
        };
        let metrics = flatten_snapshot(&snapshot, 1);
        let power = metrics
            .iter()
            .find(|metric| metric.id == "gpu.pci:0000:01:00.0.power")
            .unwrap();
        assert_eq!(power.value, None);
        assert_eq!(power.availability, Availability::TemporarilyUnavailable);
    }

    #[test]
    fn availability_matches_the_presence_of_a_value() {
        let snapshot = Snapshot {
            gpu_fresh: true,
            gpus: vec![GpuSample {
                id: "pci:0000:01:00.0".into(),
                power_limits: crate::model::snapshot::GpuPowerLimits {
                    enforced_watts: Some(100.0),
                    availability: Availability::Available,
                    ..Default::default()
                },
                ..Default::default()
            }],
            sensors: vec![SensorReading {
                id: "fan".into(),
                chip: "chip".into(),
                device: None,
                label: "fan1".into(),
                category: SensorCategory::Fan,
                unit: Unit::Rpm,
                availability: Availability::Available,
                value: Some(1200.0),
                source: "hwmon".into(),
                timestamp_ms: 0,
            }],
            ..Default::default()
        };
        let metrics = flatten_snapshot(&snapshot, 1);
        let fan = metrics.iter().find(|metric| metric.id == "fan").unwrap();
        assert_eq!(fan.value, Some(1200.0));
        for metric in metrics {
            assert_eq!(
                metric.value.is_some(),
                metric.availability == Availability::Available,
                "{}",
                metric.id
            );
        }
    }

    #[test]
    fn flattening_keeps_unavailable_distinct_from_zero() {
        let snapshot = Snapshot {
            cpu: CpuSample::default(),
            memory: MemorySample {
                total_bytes: 1000,
                available_bytes: None,
                ..Default::default()
            },
            disks: vec![DiskSample {
                name: "nvme0n1".into(),
                read_bytes_per_sec: Some(1234.0),
                ..Default::default()
            }],
            sensors: vec![SensorReading {
                id: "chip:temp:core".into(),
                chip: "chip".into(),
                device: None,
                label: "core".into(),
                category: SensorCategory::Temperature,
                unit: Unit::Celsius,
                availability: Availability::PermissionRestricted,
                value: None,
                source: "test".into(),
                timestamp_ms: 0,
            }],
            ..Default::default()
        };
        let metrics = flatten_snapshot(&snapshot, 42);
        let cpu = metrics.iter().find(|m| m.id == "cpu.usage.total").unwrap();
        assert_eq!(cpu.availability, Availability::Unsupported);
        assert_eq!(cpu.value, None);
        let available = metrics.iter().find(|m| m.id == "memory.available").unwrap();
        assert_eq!(available.value, None);
        assert_ne!(available.value, Some(0.0));
        let sensor = metrics.iter().find(|m| m.id == "chip:temp:core").unwrap();
        assert_eq!(sensor.availability, Availability::PermissionRestricted);
        let disk = metrics
            .iter()
            .find(|m| m.id == "disk.nvme0n1.read")
            .unwrap();
        assert_eq!(disk.value, Some(1234.0));
        assert_eq!(disk.availability, Availability::Available);
    }

    #[test]
    fn edac_metrics_keep_unavailable_counters_distinct() {
        let snapshot = Snapshot {
            memory: MemorySample {
                edac: vec![
                    MemoryErrorSample {
                        controller: "mc0".to_string(),
                        dimm: Some("dimm0".to_string()),
                        label: Some("DIMM_A1".to_string()),
                        location: None,
                        memory_type: None,
                        corrected_errors: Some(2),
                        uncorrected_errors: None,
                        availability: Availability::Available,
                        source: "fixture".to_string(),
                    },
                    MemoryErrorSample {
                        controller: "mc1".to_string(),
                        dimm: None,
                        label: None,
                        location: None,
                        memory_type: None,
                        corrected_errors: None,
                        uncorrected_errors: None,
                        availability: Availability::PermissionRestricted,
                        source: "fixture".to_string(),
                    },
                ],
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        let metrics = flatten_snapshot(&snapshot, 1);
        let corrected = metrics
            .iter()
            .find(|metric| metric.id == "memory.edac.mc0.dimm0.corrected")
            .unwrap();
        assert_eq!(corrected.value, Some(2.0));
        assert_eq!(corrected.availability, Availability::Available);
        let restricted = metrics
            .iter()
            .find(|metric| metric.id == "memory.edac.mc1.corrected")
            .unwrap();
        assert_eq!(restricted.value, None);
        assert_eq!(restricted.availability, Availability::PermissionRestricted);
    }

    #[test]
    fn gpu_engine_metrics_keep_missing_engines_explicit() {
        let snapshot = Snapshot {
            gpu_fresh: true,
            gpus: vec![GpuSample {
                id: "gpu0".to_string(),
                engine_utilization: crate::model::snapshot::GpuEngineUtilization::from_values(
                    Some(10),
                    None,
                    "nvml",
                ),
                source: "nvml".to_string(),
                ..GpuSample::default()
            }],
            ..Snapshot::default()
        };
        let metrics = flatten_snapshot(&snapshot, 1);
        let encoder = metrics
            .iter()
            .find(|metric| metric.id == "gpu.gpu0.encoder")
            .unwrap();
        assert_eq!(encoder.value, Some(10.0));
        assert_eq!(encoder.availability, Availability::Available);
        let decoder = metrics
            .iter()
            .find(|metric| metric.id == "gpu.gpu0.decoder")
            .unwrap();
        assert_eq!(decoder.value, None);
        assert_eq!(decoder.availability, Availability::NotSampled);
        let power_limit = metrics
            .iter()
            .find(|metric| metric.id == "gpu.gpu0.power.limit")
            .unwrap();
        assert_eq!(power_limit.value, None);
        assert_eq!(power_limit.availability, Availability::NotSampled);
    }

    #[test]
    fn network_utilization_is_explicit_when_speed_is_missing() {
        let snapshot = Snapshot {
            networks: vec![
                NetworkSample {
                    name: "eth0".to_string(),
                    speed_mbps: Some(1000),
                    rx_bytes_per_sec: Some(125_000_000.0),
                    tx_bytes_per_sec: Some(0.0),
                    ..NetworkSample::default()
                },
                NetworkSample {
                    name: "wlan0".to_string(),
                    speed_mbps: None,
                    rx_bytes_per_sec: Some(1.0),
                    tx_bytes_per_sec: Some(1.0),
                    ..NetworkSample::default()
                },
            ],
            ..Snapshot::default()
        };
        let metrics = flatten_snapshot(&snapshot, 1);
        let eth0 = metrics
            .iter()
            .find(|metric| metric.id == "network.eth0.utilization")
            .unwrap();
        assert_eq!(eth0.value, Some(100.0));
        assert_eq!(eth0.availability, Availability::Available);
        let wlan0 = metrics
            .iter()
            .find(|metric| metric.id == "network.wlan0.utilization")
            .unwrap();
        assert_eq!(wlan0.value, None);
        assert_eq!(wlan0.availability, Availability::Unsupported);
    }

    #[test]
    fn metric_ids_are_unique_for_a_snapshot() {
        let snapshot = Snapshot::default();
        let metrics = flatten_snapshot(&snapshot, 1);
        let mut ids: Vec<&str> = metrics.iter().map(|metric| metric.id.as_str()).collect();
        ids.sort();
        let count = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), count);
    }

    #[test]
    fn availability_counts_sum_to_metric_count() {
        let snapshot = Snapshot::default();
        let metrics = flatten_snapshot(&snapshot, 1);
        let total: usize = availability_counts(&metrics).values().sum();
        assert_eq!(total, metrics.len());
    }

    #[test]
    fn stale_gpu_state_is_not_flattened_as_a_new_observation() {
        let gpu = crate::model::snapshot::GpuSample {
            id: "pci:0000:01:00.0".to_string(),
            utilization_percent: Some(42.0),
            ..Default::default()
        };
        let stale = Snapshot {
            gpus: vec![gpu.clone()],
            gpu_fresh: false,
            ..Default::default()
        };
        assert!(
            !flatten_snapshot(&stale, 1)
                .iter()
                .any(|metric| metric.id.starts_with("gpu."))
        );
        let fresh = Snapshot {
            gpus: vec![gpu],
            gpu_fresh: true,
            ..Default::default()
        };
        assert!(
            flatten_snapshot(&fresh, 1)
                .iter()
                .any(|metric| metric.id.contains("utilization"))
        );
    }
}
