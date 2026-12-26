//! Cross-domain correlation observations.
//!
//! Each observation requires several independent pieces of evidence from the
//! same coherent snapshot. Thresholds are heuristic screening values, not
//! hardware safety limits, and no causal claim is made. Missing values never
//! produce an observation.

use serde::{Deserialize, Serialize};

use crate::diagnostics::DiagnosticSeverity;
use crate::model::snapshot::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Cpu,
    Memory,
    Storage,
    Network,
    Thermal,
}

impl Domain {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Storage => "Storage",
            Self::Network => "Network",
            Self::Thermal => "Thermal",
        }
    }
}

/// One explainable correlation with its supporting values.
#[derive(Debug, Clone, PartialEq)]
pub struct CorrelationObservation {
    pub id: &'static str,
    pub domains: Vec<Domain>,
    pub severity: DiagnosticSeverity,
    pub headline_key: &'static str,
    pub evidence: Vec<(String, String)>,
    pub explanation_key: &'static str,
    pub limitations_key: &'static str,
}

fn percent(value: f64) -> String {
    format!("{value:.1} %")
}

fn max_cpu_temperature(snapshot: &Snapshot) -> Option<f64> {
    snapshot
        .sensors
        .iter()
        .filter(|sensor| {
            sensor.category == crate::model::snapshot::SensorCategory::Temperature
                && matches!(
                    sensor.chip.as_str(),
                    "coretemp" | "k10temp" | "zenpower" | "cpu_thermal"
                )
        })
        .filter_map(|sensor| sensor.value)
        .reduce(f64::max)
}

fn max_storage_utilization(snapshot: &Snapshot) -> Option<f64> {
    snapshot
        .disks
        .iter()
        .filter_map(|disk| disk.utilization_percent)
        .reduce(f64::max)
}

/// Errors and drops since the previous snapshot. The kernel counts from the
/// start of the interface, so a new interface or a counter that went back says
/// nothing about this interval.
fn new_network_errors(previous: &Snapshot, snapshot: &Snapshot) -> u64 {
    let increase = |before: Option<u64>, now: Option<u64>| {
        now.zip(before)
            .map_or(0, |(now, before)| now.saturating_sub(before))
    };
    snapshot
        .networks
        .iter()
        .filter_map(|now| {
            let before = previous
                .networks
                .iter()
                .find(|interface| interface.name == now.name)?;
            Some(
                increase(before.rx_errors, now.rx_errors)
                    + increase(before.tx_errors, now.tx_errors)
                    + increase(before.rx_dropped, now.rx_dropped)
                    + increase(before.tx_dropped, now.tx_dropped),
            )
        })
        .sum()
}

/// Evidence-based cross-domain screening over one snapshot. The previous one is
/// needed for counters without a reported increase.
pub fn correlate(previous: &Snapshot, snapshot: &Snapshot) -> Vec<CorrelationObservation> {
    let mut observations = Vec::new();
    let cpu_usage = snapshot.cpu.total_usage_percent;
    let cpu_temperature = max_cpu_temperature(snapshot);
    let throttle_delta = snapshot.throttling.package_delta.unwrap_or(0)
        + snapshot
            .throttling
            .per_core
            .iter()
            .filter_map(|core| core.delta)
            .sum::<u64>();
    let memory_pressure = snapshot.memory.pressure_some_avg10;
    let swap_active = snapshot.memory.swap_in_bytes_per_sec.unwrap_or(0.0) > 0.0
        || snapshot.memory.swap_out_bytes_per_sec.unwrap_or(0.0) > 0.0;
    let storage_utilization = max_storage_utilization(snapshot);
    let iowait = snapshot.cpu.iowait_percent;

    if let (Some(usage), Some(temperature)) = (cpu_usage, cpu_temperature)
        && usage >= 85.0
        && temperature >= 80.0
        && throttle_delta > 0
    {
        observations.push(CorrelationObservation {
            id: "correlation.cpu_thermal_throttle",
            domains: vec![Domain::Cpu, Domain::Thermal],
            severity: DiagnosticSeverity::Warning,
            headline_key: "correlation.cpu_thermal_throttle",
            evidence: vec![
                ("CPU".to_string(), percent(usage)),
                (
                    "CPU temperature".to_string(),
                    crate::model::Unit::Celsius.format(temperature),
                ),
                ("Throttle delta".to_string(), throttle_delta.to_string()),
            ],
            explanation_key: "correlation.explain.cpu_thermal",
            limitations_key: "correlation.limit.counters",
        });
    }

    if let (Some(pressure), Some(utilization)) = (memory_pressure, storage_utilization)
        && pressure >= 10.0
        && swap_active
        && utilization >= 50.0
    {
        observations.push(CorrelationObservation {
            id: "correlation.memory_swap_storage",
            domains: vec![Domain::Memory, Domain::Storage],
            severity: DiagnosticSeverity::Warning,
            headline_key: "correlation.memory_swap_storage",
            evidence: vec![
                ("Memory pressure".to_string(), percent(pressure)),
                ("Swap in/out".to_string(), "active".to_string()),
                ("Storage utilization".to_string(), percent(utilization)),
            ],
            explanation_key: "correlation.explain.memory_swap",
            limitations_key: "correlation.limit.causality",
        });
    }

    if let (Some(wait), Some(utilization)) = (iowait, storage_utilization)
        && wait >= 10.0
        && utilization >= 80.0
    {
        observations.push(CorrelationObservation {
            id: "correlation.io_wait_storage",
            domains: vec![Domain::Cpu, Domain::Storage],
            severity: DiagnosticSeverity::Info,
            headline_key: "correlation.io_wait_storage",
            evidence: vec![
                ("CPU I/O wait".to_string(), percent(wait)),
                ("Storage utilization".to_string(), percent(utilization)),
            ],
            explanation_key: "correlation.explain.io_wait",
            limitations_key: "correlation.limit.causality",
        });
    }

    if let (Some(pressure), Some(usage)) = (memory_pressure, cpu_usage)
        && pressure >= 10.0
        && usage >= 80.0
    {
        observations.push(CorrelationObservation {
            id: "correlation.cpu_memory_pressure",
            domains: vec![Domain::Cpu, Domain::Memory],
            severity: DiagnosticSeverity::Info,
            headline_key: "correlation.cpu_memory_pressure",
            evidence: vec![
                ("CPU".to_string(), percent(usage)),
                ("Memory pressure".to_string(), percent(pressure)),
            ],
            explanation_key: "correlation.explain.cpu_memory",
            limitations_key: "correlation.limit.causality",
        });
    }

    let errors = new_network_errors(previous, snapshot);
    let traffic: f64 = snapshot
        .networks
        .iter()
        .filter_map(|interface| interface.rx_bytes_per_sec)
        .sum();
    if errors > 0 && traffic > 0.0 {
        observations.push(CorrelationObservation {
            id: "correlation.network_errors",
            domains: vec![Domain::Network],
            severity: DiagnosticSeverity::Info,
            headline_key: "correlation.network_errors",
            evidence: vec![
                ("Errors/drops".to_string(), errors.to_string()),
                (
                    "Receive".to_string(),
                    crate::model::Unit::BytesPerSecond.format(traffic),
                ),
            ],
            explanation_key: "correlation.explain.network",
            limitations_key: "correlation.limit.counters",
        });
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::snapshot::{
        CoreThrottle, CpuSample, DiskSample, MemorySample, NetworkSample, SensorCategory,
        SensorReading, ThrottleSample,
    };
    use crate::model::{Availability, Unit};

    fn temperature(value: Option<f64>) -> SensorReading {
        SensorReading {
            id: "k10temp:temp:Tctl".to_string(),
            chip: "k10temp".to_string(),
            device: None,
            label: "Tctl".to_string(),
            category: SensorCategory::Temperature,
            unit: Unit::Celsius,
            availability: if value.is_some() {
                Availability::Available
            } else {
                Availability::Unsupported
            },
            value,
            source: "fixture".to_string(),
            timestamp_ms: 0,
        }
    }

    /// An interface with traffic and a total of `errors` since its start.
    fn with_errors(errors: u64) -> Snapshot {
        Snapshot {
            networks: vec![NetworkSample {
                name: "eth0".to_string(),
                rx_bytes_per_sec: Some(2048.0),
                rx_errors: Some(errors),
                ..NetworkSample::default()
            }],
            ..Snapshot::default()
        }
    }

    fn busy_snapshot() -> Snapshot {
        Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(92.0),
                iowait_percent: Some(14.0),
                ..Default::default()
            },
            memory: MemorySample {
                pressure_some_avg10: Some(24.0),
                swap_in_bytes_per_sec: Some(1024.0),
                ..MemorySample::default()
            },
            disks: vec![DiskSample {
                name: "nvme0n1".to_string(),
                utilization_percent: Some(88.0),
                ..DiskSample::default()
            }],
            networks: vec![NetworkSample {
                name: "eth0".to_string(),
                rx_bytes_per_sec: Some(2048.0),
                rx_errors: Some(3),
                ..NetworkSample::default()
            }],
            sensors: vec![temperature(Some(88.0))],
            throttling: ThrottleSample {
                availability: Availability::Available,
                per_core: vec![CoreThrottle {
                    id: 0,
                    count: 5,
                    delta: Some(2),
                }],
                package_count: Some(3),
                package_delta: Some(1),
            },
            ..Snapshot::default()
        }
    }

    #[test]
    fn sustained_evidence_produces_correlations() {
        let observations = correlate(&with_errors(1), &busy_snapshot());
        let ids: Vec<&str> = observations.iter().map(|o| o.id).collect();
        for expected in [
            "correlation.cpu_thermal_throttle",
            "correlation.memory_swap_storage",
            "correlation.io_wait_storage",
            "correlation.cpu_memory_pressure",
            "correlation.network_errors",
        ] {
            assert!(ids.contains(&expected), "{expected} missing from {ids:?}");
        }
    }

    #[test]
    fn missing_evidence_produces_no_observation() {
        // High swap allocation without pressure or swap activity is not a finding.
        let snapshot = Snapshot {
            memory: MemorySample {
                pressure_some_avg10: Some(1.0),
                swap_used_bytes: Some(8 * 1024 * 1024 * 1024),
                swap_in_bytes_per_sec: Some(0.0),
                swap_out_bytes_per_sec: Some(0.0),
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        assert!(correlate(&Snapshot::default(), &snapshot).is_empty());

        // High CPU and temperature without an explicit throttle counter.
        let snapshot = Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(99.0),
                ..Default::default()
            },
            sensors: vec![temperature(Some(95.0))],
            ..Snapshot::default()
        };
        assert!(
            !correlate(&Snapshot::default(), &snapshot)
                .iter()
                .any(|o| o.id == "correlation.cpu_thermal_throttle")
        );

        // Missing temperature is unavailable, not a trigger.
        let snapshot = Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(99.0),
                ..Default::default()
            },
            sensors: vec![temperature(None)],
            throttling: ThrottleSample {
                availability: Availability::Available,
                package_delta: Some(1),
                ..ThrottleSample::default()
            },
            ..Snapshot::default()
        };
        assert!(
            !correlate(&Snapshot::default(), &snapshot)
                .iter()
                .any(|o| o.id == "correlation.cpu_thermal_throttle")
        );
    }

    #[test]
    fn thermal_evidence_is_in_degrees() {
        let snapshot = Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(99.0),
                ..Default::default()
            },
            sensors: vec![temperature(Some(95.0))],
            throttling: ThrottleSample {
                availability: Availability::Available,
                package_delta: Some(1),
                ..ThrottleSample::default()
            },
            ..Snapshot::default()
        };
        let observations = correlate(&Snapshot::default(), &snapshot);
        let evidence = &observations[0].evidence;
        assert_eq!(evidence[0].1, "99.0 %");
        assert_eq!(evidence[1].1, "95.0 °C");
    }

    #[test]
    fn only_new_network_errors_are_an_observation() {
        let found = |previous: &Snapshot, now: &Snapshot| {
            correlate(previous, now)
                .into_iter()
                .find(|o| o.id == "correlation.network_errors")
                .map(|o| o.evidence[0].1.clone())
        };
        assert_eq!(
            found(&with_errors(3), &with_errors(5)).as_deref(),
            Some("2")
        );
        // Errors from before the start, a new interface and a counter reset.
        assert_eq!(found(&with_errors(5), &with_errors(5)), None);
        assert_eq!(found(&Snapshot::default(), &with_errors(5)), None);
        assert_eq!(found(&with_errors(9), &with_errors(5)), None);
    }

    #[test]
    fn no_network_observation_without_traffic() {
        let snapshot = Snapshot {
            networks: vec![NetworkSample {
                name: "eth0".to_string(),
                rx_errors: Some(5),
                ..NetworkSample::default()
            }],
            ..Snapshot::default()
        };
        assert!(
            !correlate(&with_errors(1), &snapshot)
                .iter()
                .any(|o| o.id == "correlation.network_errors")
        );
    }
}
