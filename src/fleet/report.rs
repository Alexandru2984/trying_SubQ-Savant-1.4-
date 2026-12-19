//! Infrastructure baselines and capacity-oriented reports.
//!
//! Reports are informational only. They never resize infrastructure, modify a
//! deployment or recommend a change from a short or incomplete measurement
//! window without stating the limitation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::storage::{FleetStorage, FleetStorageError, SampleQuery};

/// Minimum samples before a saturation or baseline claim is made.
pub const MIN_SAMPLES_FOR_CLAIM: usize = 60;
/// Minimum history span for a growth claim (one day).
pub const MIN_GROWTH_SPAN_MS: u64 = 24 * 60 * 60 * 1000;
/// Metric names used by the agent.
pub mod metrics {
    pub const CPU_UTILIZATION: &str = "cpu.utilization";
    pub const MEMORY_UTILIZATION: &str = "memory.utilization";
    pub const MEMORY_PRESSURE: &str = "memory.pressure.some";
    pub const FILESYSTEM_USED: &str = "fs.used_percent";
    pub const STORAGE_UTILIZATION: &str = "disk.utilization";
    pub const NETWORK_RX: &str = "network.rx_bytes_per_sec";
    pub const SERVICE_FAILED: &str = "service.failed";
    pub const CONTAINER_RESTARTS: &str = "container.restarts";
}

/// Kind of capacity finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    SustainedSaturation,
    GrowingStorage,
    RepeatedMemoryPressure,
    HighlyVariable,
    Underutilized,
    RecurringServiceInstability,
    MissingHistory,
}

impl FindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SustainedSaturation => "sustained_saturation",
            Self::GrowingStorage => "growing_storage",
            Self::RepeatedMemoryPressure => "repeated_memory_pressure",
            Self::HighlyVariable => "highly_variable",
            Self::Underutilized => "underutilized",
            Self::RecurringServiceInstability => "recurring_service_instability",
            Self::MissingHistory => "missing_history",
        }
    }
}

/// One capacity finding with its evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapacityFinding {
    pub kind: FindingKind,
    pub metric: String,
    pub device: Option<String>,
    pub explanation: String,
    pub samples: u64,
    pub mean: Option<f64>,
    pub max: Option<f64>,
    pub slope_per_day: Option<f64>,
}

/// Per-host baseline and findings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostCapacity {
    pub host_id: String,
    pub display_name: String,
    pub group: String,
    pub samples: u64,
    pub findings: Vec<CapacityFinding>,
}

/// Whole-fleet capacity report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapacityReport {
    pub generated_at_ms: u64,
    pub from_ms: u64,
    pub to_ms: u64,
    pub hosts: Vec<HostCapacity>,
    pub limitations: Vec<String>,
}

impl CapacityReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "HardwareScope capacity report {}..{}\n",
            self.from_ms, self.to_ms
        ));
        for host in &self.hosts {
            out.push_str(&format!(
                "\n{} ({}) group={} samples={}\n",
                host.display_name, host.host_id, host.group, host.samples
            ));
            if host.findings.is_empty() {
                out.push_str("  no capacity findings\n");
            }
            for finding in &host.findings {
                out.push_str(&format!(
                    "  [{}] {} {}: {}\n",
                    finding.kind.as_str(),
                    finding.metric,
                    finding.device.as_deref().unwrap_or("-"),
                    finding.explanation
                ));
            }
        }
        if !self.limitations.is_empty() {
            out.push_str("\nLimitations:\n");
            for limitation in &self.limitations {
                out.push_str(&format!("- {limitation}\n"));
            }
        }
        out
    }
}

#[derive(Default)]
struct Series {
    values: Vec<(u64, f64)>,
}

impl Series {
    fn mean(&self) -> Option<f64> {
        if self.values.is_empty() {
            return None;
        }
        Some(self.values.iter().map(|(_, value)| value).sum::<f64>() / self.values.len() as f64)
    }

    fn max(&self) -> Option<f64> {
        self.values
            .iter()
            .map(|(_, value)| *value)
            .fold(None, |max: Option<f64>, value| {
                Some(max.map_or(value, |m| m.max(value)))
            })
    }

    fn standard_deviation(&self) -> Option<f64> {
        let mean = self.mean()?;
        let variance = self
            .values
            .iter()
            .map(|(_, value)| (value - mean).powi(2))
            .sum::<f64>()
            / self.values.len() as f64;
        Some(variance.sqrt())
    }

    /// Least-squares slope per day, using millisecond timestamps.
    fn slope_per_day(&self) -> Option<f64> {
        if self.values.len() < 2 {
            return None;
        }
        let (min_time, max_time) = (
            self.values.iter().map(|(t, _)| *t).min()?,
            self.values.iter().map(|(t, _)| *t).max()?,
        );
        let span = max_time.saturating_sub(min_time) as f64;
        if span <= 0.0 {
            return None;
        }
        let mean_time =
            self.values.iter().map(|(t, _)| *t as f64).sum::<f64>() / self.values.len() as f64;
        let mean_value = self.mean()?;
        let mut numerator = 0.0;
        let mut denominator = 0.0;
        for (time, value) in &self.values {
            let dt = *time as f64 - mean_time;
            numerator += dt * (value - mean_value);
            denominator += dt * dt;
        }
        if denominator <= 0.0 {
            return None;
        }
        Some(numerator / denominator * 86_400_000.0)
    }
}

/// Build a capacity report from stored multi-host telemetry.
pub fn build(
    storage: &FleetStorage,
    from_ms: u64,
    to_ms: u64,
    generated_at_ms: u64,
) -> Result<CapacityReport, FleetStorageError> {
    let hosts = storage.hosts(10_000, None)?;
    let mut report = CapacityReport {
        generated_at_ms,
        from_ms,
        to_ms,
        hosts: Vec::new(),
        limitations: Vec::new(),
    };
    if to_ms <= from_ms {
        report
            .limitations
            .push("The selected range is empty; no claim can be made.".into());
        return Ok(report);
    }
    let span = to_ms - from_ms;
    if span < MIN_GROWTH_SPAN_MS {
        report
            .limitations
            .push("The range is shorter than one day; growth trends are not evaluated.".into());
    }
    for host in hosts {
        let samples = storage.query_samples(&SampleQuery {
            host_id: host.host_id.clone(),
            metric: None,
            from_ms: Some(from_ms),
            to_ms: Some(to_ms),
            limit: super::storage::MAX_QUERY_SAMPLES,
        })?;
        let mut series: BTreeMap<(String, Option<String>), Series> = BTreeMap::new();
        for sample in &samples {
            let Some(value) = sample.value else {
                continue;
            };
            if sample.availability != "available" || !value.is_finite() {
                continue;
            }
            series
                .entry((sample.metric.clone(), sample.device.clone()))
                .or_default()
                .values
                .push((sample.timestamp_ms, value));
        }
        let mut findings = Vec::new();
        for ((metric, device), values) in &series {
            let count = values.values.len() as u64;
            let mean = values.mean();
            let max = values.max();
            if count < MIN_SAMPLES_FOR_CLAIM as u64 {
                continue;
            }
            match metric.as_str() {
                metrics::CPU_UTILIZATION | metrics::MEMORY_UTILIZATION => {
                    if let Some(mean) = mean {
                        if mean >= 80.0 {
                            findings.push(CapacityFinding {
                                kind: FindingKind::SustainedSaturation,
                                metric: metric.clone(),
                                device: device.clone(),
                                explanation: format!(
                                    "Mean utilization {mean:.1}% over {count} samples is sustained saturation."
                                ),
                                samples: count,
                                mean: Some(mean),
                                max,
                                slope_per_day: None,
                            });
                        } else if mean < 5.0 && max.unwrap_or(0.0) < 20.0 {
                            findings.push(CapacityFinding {
                                kind: FindingKind::Underutilized,
                                metric: metric.clone(),
                                device: device.clone(),
                                explanation: format!(
                                    "Mean utilization {mean:.1}% over {count} samples suggests spare capacity."
                                ),
                                samples: count,
                                mean: Some(mean),
                                max,
                                slope_per_day: None,
                            });
                        }
                        if let Some(deviation) = values.standard_deviation()
                            && mean > 1.0
                            && deviation / mean > 1.0
                        {
                            findings.push(CapacityFinding {
                                    kind: FindingKind::HighlyVariable,
                                    metric: metric.clone(),
                                    device: device.clone(),
                                    explanation: format!(
                                        "Coefficient of variation {:.2} indicates a highly variable workload.",
                                        deviation / mean
                                    ),
                                    samples: count,
                                    mean: Some(mean),
                                    max,
                                    slope_per_day: None,
                                });
                        }
                    }
                }
                metrics::MEMORY_PRESSURE => {
                    if mean.unwrap_or(0.0) >= 10.0 {
                        findings.push(CapacityFinding {
                            kind: FindingKind::RepeatedMemoryPressure,
                            metric: metric.clone(),
                            device: device.clone(),
                            explanation: format!(
                                "Mean memory pressure {:.1}% over {count} samples indicates repeated contention.",
                                mean.unwrap_or(0.0)
                            ),
                            samples: count,
                            mean,
                            max,
                            slope_per_day: None,
                        });
                    }
                }
                metrics::FILESYSTEM_USED => {
                    if span >= MIN_GROWTH_SPAN_MS
                        && let Some(slope) = values.slope_per_day()
                        && slope >= 1.0
                    {
                        findings.push(CapacityFinding {
                                    kind: FindingKind::GrowingStorage,
                                    metric: metric.clone(),
                                    device: device.clone(),
                                    explanation: format!(
                                        "Filesystem use grows by {slope:.2} percentage points per day; project exhaustion before acting."
                                    ),
                                    samples: count,
                                    mean,
                                    max,
                                    slope_per_day: Some(slope),
                                });
                    }
                    if mean.unwrap_or(0.0) >= 90.0 {
                        findings.push(CapacityFinding {
                            kind: FindingKind::SustainedSaturation,
                            metric: metric.clone(),
                            device: device.clone(),
                            explanation: format!(
                                "Mean filesystem use {:.1}% over {count} samples.",
                                mean.unwrap_or(0.0)
                            ),
                            samples: count,
                            mean,
                            max,
                            slope_per_day: None,
                        });
                    }
                }
                _ => {}
            }
        }
        let alerts = storage.alert_count_range(&host.host_id, from_ms, to_ms)?;
        if alerts >= 5 {
            findings.push(CapacityFinding {
                kind: FindingKind::RecurringServiceInstability,
                metric: "alerts".into(),
                device: None,
                explanation: format!(
                    "{alerts} alert events in the range indicate recurring instability."
                ),
                samples: alerts,
                mean: None,
                max: None,
                slope_per_day: None,
            });
        }
        if samples.is_empty() {
            findings.push(CapacityFinding {
                kind: FindingKind::MissingHistory,
                metric: "*".into(),
                device: None,
                explanation: "No telemetry is stored for this host in the selected range.".into(),
                samples: 0,
                mean: None,
                max: None,
                slope_per_day: None,
            });
        }
        findings.sort_by(|left, right| {
            left.metric
                .cmp(&right.metric)
                .then_with(|| left.device.cmp(&right.device))
                .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
        });
        report.hosts.push(HostCapacity {
            host_id: host.host_id,
            display_name: host.display_name,
            group: host.group,
            samples: samples.len() as u64,
            findings,
        });
    }
    report
        .hosts
        .sort_by(|left, right| left.display_name.cmp(&right.display_name));
    if report.hosts.iter().all(|host| host.samples == 0) {
        report
            .limitations
            .push("No host has stored telemetry in this range.".into());
    }
    Ok(report)
}
