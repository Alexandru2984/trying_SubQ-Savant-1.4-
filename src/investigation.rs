//! Historical telemetry correlation and evidence-grounded investigation.
//!
//! Correlations are statistics over aligned observations, not causal findings.
//! Diagnoses are explicit about what supports them, what contradicts them,
//! what is missing and what would verify them. No numeric confidence is
//! assigned because the project has no calibrated probability model.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::anomaly::AnomalyEvent;
use crate::evidence::{CapabilityState, CollectorCapability, EvidenceSeries};
use crate::incident::{Diagnosis, EvidenceClass, Incident, IncidentSeverity};

pub const MAX_CORRELATION_SERIES: usize = 12;
pub const MAX_CORRELATION_RESULTS: usize = 128;
pub const MAX_INVESTIGATION_DIAGNOSES: usize = 16;

/// Bounds for pairwise historical correlation.
#[derive(Debug, Clone, PartialEq)]
pub struct CorrelationConfig {
    pub max_series: usize,
    pub max_points_per_series: usize,
    pub max_lag_ms: u64,
    pub lag_step_ms: u64,
    pub min_overlap: usize,
    pub min_abs_coefficient: f64,
    pub max_results: usize,
    pub use_first_differences: bool,
}

impl Default for CorrelationConfig {
    fn default() -> Self {
        Self {
            max_series: MAX_CORRELATION_SERIES,
            max_points_per_series: 2_000,
            max_lag_ms: 30_000,
            lag_step_ms: 1_000,
            min_overlap: 12,
            min_abs_coefficient: 0.5,
            max_results: MAX_CORRELATION_RESULTS,
            use_first_differences: true,
        }
    }
}

impl CorrelationConfig {
    pub fn validated(mut self) -> Self {
        self.max_series = self.max_series.clamp(2, MAX_CORRELATION_SERIES);
        self.max_points_per_series = self.max_points_per_series.clamp(8, 20_000);
        self.max_lag_ms = self.max_lag_ms.min(5 * 60_000);
        self.lag_step_ms = self.lag_step_ms.clamp(100, 60_000);
        self.min_overlap = self.min_overlap.clamp(4, 10_000);
        self.min_abs_coefficient = if self.min_abs_coefficient.is_finite() {
            self.min_abs_coefficient.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.max_results = self.max_results.clamp(1, MAX_CORRELATION_RESULTS);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationDirection {
    Positive,
    Negative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationLimitation {
    ShortOverlap,
    IrregularSampling,
    MissingSamples,
    DifferentUnits,
    Autocorrelation,
    WeakEffect,
}

/// Pairwise time-lagged correlation. `coefficient` is Pearson's r over levels
/// or first differences; it is not a probability or a causal effect size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoricalCorrelation {
    pub id: String,
    pub left_metric: String,
    pub right_metric: String,
    pub lag_ms: i64,
    pub coefficient: f64,
    pub direction: CorrelationDirection,
    pub overlap: usize,
    pub classification: EvidenceClass,
    pub limitations: Vec<CorrelationLimitation>,
}

impl HistoricalCorrelation {
    pub fn summary(&self) -> String {
        format!(
            "{} ↔ {} lag {} ms r={:.3} n={}",
            self.left_metric, self.right_metric, self.lag_ms, self.coefficient, self.overlap
        )
    }
}

/// Bounded pairwise correlation over metric series.
pub fn correlate_series(
    series: &[EvidenceSeries],
    config: &CorrelationConfig,
) -> Vec<HistoricalCorrelation> {
    let config = config.clone().validated();
    let bounded: Vec<&EvidenceSeries> = series.iter().take(config.max_series).collect();
    let mut results = Vec::new();
    for left_index in 0..bounded.len() {
        for right_index in (left_index + 1)..bounded.len() {
            let left = bounded[left_index];
            let right = bounded[right_index];
            if let Some(result) = correlate_pair(left, right, &config) {
                results.push(result);
            }
        }
    }
    results.sort_by(|left, right| {
        right
            .coefficient
            .abs()
            .total_cmp(&left.coefficient.abs())
            .then_with(|| left.id.cmp(&right.id))
    });
    results.truncate(config.max_results);
    results
}

fn correlate_pair(
    left: &EvidenceSeries,
    right: &EvidenceSeries,
    config: &CorrelationConfig,
) -> Option<HistoricalCorrelation> {
    let left_points: Vec<(u64, f64)> = left
        .points
        .iter()
        .take(config.max_points_per_series)
        .filter_map(|point| {
            point
                .value
                .filter(|value| value.is_finite())
                .map(|value| (point.at_ms, value))
        })
        .collect();
    let right_points: Vec<(u64, f64)> = right
        .points
        .iter()
        .take(config.max_points_per_series)
        .filter_map(|point| {
            point
                .value
                .filter(|value| value.is_finite())
                .map(|value| (point.at_ms, value))
        })
        .collect();
    if left_points.len() < config.min_overlap || right_points.len() < config.min_overlap {
        return None;
    }
    let right_map: BTreeMap<u64, f64> = right_points.iter().copied().collect();
    let tolerance = config.lag_step_ms.max(500);
    let mut best: Option<(i64, f64, usize)> = None;
    let max_lag = config.max_lag_ms.min(i64::MAX as u64) as i64;
    let mut lag = -max_lag;
    loop {
        let mut pairs: Vec<(u64, f64, f64)> = Vec::new();
        for (at, left_value) in &left_points {
            let target = (*at as i64).saturating_add(lag).max(0) as u64;
            let low = target.saturating_sub(tolerance);
            let high = target.saturating_add(tolerance);
            let nearest = right_map
                .range(low..=high)
                .min_by_key(|(candidate, _)| candidate.abs_diff(target));
            if let Some((right_at, right_value)) = nearest {
                pairs.push((*right_at, *left_value, *right_value));
            }
        }
        pairs.sort_by_key(|pair| pair.0);
        let values = if config.use_first_differences {
            pairs
                .windows(2)
                .map(|pair| (pair[0].1 - pair[1].1, pair[0].2 - pair[1].2))
                .collect::<Vec<_>>()
        } else {
            pairs
                .iter()
                .map(|pair| (pair.1, pair.2))
                .collect::<Vec<_>>()
        };
        if values.len() >= config.min_overlap
            && let Some(coefficient) = pearson(&values)
            && coefficient.is_finite()
            && best.is_none_or(|(_, best, _)| coefficient.abs() > best.abs())
        {
            best = Some((lag, coefficient, values.len()));
        }
        if lag >= max_lag {
            break;
        }
        lag = lag.saturating_add(config.lag_step_ms as i64).min(max_lag);
    }
    let (lag_ms, coefficient, overlap) = best?;
    if coefficient.abs() < config.min_abs_coefficient {
        return None;
    }
    let mut limitations = Vec::new();
    if overlap < config.min_overlap.saturating_mul(2) {
        limitations.push(CorrelationLimitation::ShortOverlap);
    }
    if left.unit != right.unit {
        limitations.push(CorrelationLimitation::DifferentUnits);
    }
    if left.points.len() != left_points.len() || right.points.len() != right_points.len() {
        limitations.push(CorrelationLimitation::MissingSamples);
    }
    let mean_interval = mean_interval(&left_points).max(mean_interval(&right_points));
    if mean_interval == 0 || has_irregular_interval(&left_points, mean_interval) {
        limitations.push(CorrelationLimitation::IrregularSampling);
    }
    if coefficient.abs() < 0.7 {
        limitations.push(CorrelationLimitation::WeakEffect);
    }
    // Two smooth series can correlate because both are autocorrelated; the
    // result is labelled rather than silently treated as independent support.
    limitations.push(CorrelationLimitation::Autocorrelation);
    let id = format!(
        "correlation:{}:{}:{}",
        left.metric_id, right.metric_id, lag_ms
    );
    Some(HistoricalCorrelation {
        id,
        left_metric: left.metric_id.clone(),
        right_metric: right.metric_id.clone(),
        lag_ms,
        coefficient,
        direction: if coefficient >= 0.0 {
            CorrelationDirection::Positive
        } else {
            CorrelationDirection::Negative
        },
        overlap,
        classification: EvidenceClass::TemporalCorrelation,
        limitations,
    })
}

fn pearson(pairs: &[(f64, f64)]) -> Option<f64> {
    if pairs.len() < 2 {
        return None;
    }
    let count = pairs.len() as f64;
    let mean_x = pairs.iter().map(|pair| pair.0).sum::<f64>() / count;
    let mean_y = pairs.iter().map(|pair| pair.1).sum::<f64>() / count;
    let mut numerator = 0.0;
    let mut x_variance = 0.0;
    let mut y_variance = 0.0;
    for (x, y) in pairs {
        let dx = x - mean_x;
        let dy = y - mean_y;
        numerator += dx * dy;
        x_variance += dx * dx;
        y_variance += dy * dy;
    }
    let denominator = (x_variance * y_variance).sqrt();
    (denominator > f64::EPSILON).then_some((numerator / denominator).clamp(-1.0, 1.0))
}

fn mean_interval(points: &[(u64, f64)]) -> u64 {
    if points.len() < 2 {
        return 0;
    }
    let total: u64 = points
        .windows(2)
        .map(|pair| pair[1].0.saturating_sub(pair[0].0))
        .sum();
    (total / (points.len() as u64 - 1)).max(1)
}

fn has_irregular_interval(points: &[(u64, f64)], mean: u64) -> bool {
    points
        .windows(2)
        .any(|pair| pair[1].0.saturating_sub(pair[0].0) > mean.saturating_mul(2))
}

/// All data available to the deterministic investigation engine.
pub struct InvestigationInput<'a> {
    pub incident: &'a Incident,
    pub series: &'a [EvidenceSeries],
    pub anomalies: &'a [AnomalyEvent],
    pub correlations: &'a [HistoricalCorrelation],
    pub capabilities: &'a [CollectorCapability],
}

#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationReport {
    pub incident_id: String,
    pub diagnoses: Vec<Diagnosis>,
    pub correlations: Vec<HistoricalCorrelation>,
    pub missing_measurements: Vec<String>,
    pub limitations: Vec<String>,
}

/// Build evidence-linked diagnoses from the incident and its supporting data.
pub fn investigate(input: &InvestigationInput<'_>) -> InvestigationReport {
    let mut diagnoses = Vec::new();
    let mut missing = Vec::new();
    let mut limitations = Vec::new();
    let evidence_ids = evidence_ids(input.incident);
    let anomaly_temperature = find_anomaly(input.anomalies, &["temp", "thermal"]);
    let anomaly_usage = find_anomaly(input.anomalies, &["usage", "util"]);
    let anomaly_memory = find_anomaly(input.anomalies, &["memory", "pressure", "swap"]);
    let anomaly_storage = find_anomaly(input.anomalies, &["disk", "latency", "iowait", "storage"]);
    let anomaly_battery = find_anomaly(input.anomalies, &["battery", "charge"]);

    let throttle_reported = input.incident.events.iter().any(|event| {
        event.category == crate::incident::EventCategory::Thermal
            && event
                .evidence
                .iter()
                .any(|evidence| evidence.text.to_ascii_lowercase().contains("throttle"))
    }) || input.anomalies.iter().any(|anomaly| {
        anomaly
            .limitations
            .iter()
            .any(|limitation| format!("{limitation:?}").contains("Counter"))
    });

    if anomaly_temperature.is_some() || anomaly_usage.is_some() {
        let mut diagnosis = Diagnosis::new(
            "investigation.diagnosis.cpu_thermal",
            if throttle_reported {
                EvidenceClass::ConfirmedCondition
            } else {
                EvidenceClass::PlausibleHypothesis
            },
            IncidentSeverity::Warning,
        );
        if let Some(anomaly) = anomaly_temperature {
            diagnosis.supporting_evidence.push(anomaly.id.clone());
        }
        if let Some(anomaly) = anomaly_usage {
            diagnosis.supporting_evidence.push(anomaly.id.clone());
        }
        diagnosis
            .supporting_evidence
            .extend(evidence_ids.iter().cloned());
        if throttle_reported {
            diagnosis
                .missing_measurements
                .push("A frequency/power trace around the throttle counter increase".to_string());
        } else {
            diagnosis
                .missing_measurements
                .push("Kernel thermal-throttle counter (not exposed or not sampled)".to_string());
        }
        diagnosis
            .alternative_explanations
            .push("Sustained workload heating rather than a cooling failure".to_string());
        diagnosis
            .alternative_explanations
            .push("Ambient temperature or a sensor calibration offset".to_string());
        diagnosis
            .verification_steps
            .push("Compare temperature, requested frequency, throttle counters and fan RPM during a controlled light workload".to_string());
        diagnosis.verification_steps.push(
            "Do not change fan curves, voltages or frequency limits; observe only".to_string(),
        );
        diagnoses.push(diagnosis);
        missing.push(
            "Throttle counter and fan telemetry where the platform does not expose them"
                .to_string(),
        );
    }

    if anomaly_memory.is_some() {
        let mut diagnosis = Diagnosis::new(
            "investigation.diagnosis.memory_pressure",
            EvidenceClass::PlausibleHypothesis,
            IncidentSeverity::Warning,
        );
        if let Some(anomaly) = anomaly_memory {
            diagnosis.supporting_evidence.push(anomaly.id.clone());
        }
        diagnosis
            .missing_measurements
            .push("Per-process anonymous memory attribution".to_string());
        diagnosis
            .alternative_explanations
            .push("A short-lived allocation burst rather than a leak".to_string());
        diagnosis
            .alternative_explanations
            .push("Storage latency causing reclaim stalls".to_string());
        diagnosis.verification_steps.push(
            "Compare PSI, swap in/out, reclaimed pages and process RSS over the same window"
                .to_string(),
        );
        diagnoses.push(diagnosis);
    }

    if anomaly_storage.is_some() {
        let mut diagnosis = Diagnosis::new(
            "investigation.diagnosis.storage_latency",
            EvidenceClass::PlausibleHypothesis,
            IncidentSeverity::Warning,
        );
        if let Some(anomaly) = anomaly_storage {
            diagnosis.supporting_evidence.push(anomaly.id.clone());
        }
        diagnosis
            .missing_measurements
            .push("Per-device queue depth and error counters when unavailable".to_string());
        diagnosis.alternative_explanations.push(
            "Filesystem or application lock contention rather than media latency".to_string(),
        );
        diagnosis
            .verification_steps
            .push("Compare device latency, queue depth, IOPS and iowait before, during and after the event".to_string());
        diagnoses.push(diagnosis);
    }

    if anomaly_battery.is_some() {
        let mut diagnosis = Diagnosis::new(
            "investigation.diagnosis.battery_discharge",
            EvidenceClass::PlausibleHypothesis,
            IncidentSeverity::Warning,
        );
        if let Some(anomaly) = anomaly_battery {
            diagnosis.supporting_evidence.push(anomaly.id.clone());
        }
        diagnosis
            .missing_measurements
            .push("Battery design capacity and a calibrated power measurement".to_string());
        diagnosis
            .alternative_explanations
            .push("A high transient workload rather than battery degradation".to_string());
        diagnosis
            .verification_steps
            .push("Compare discharge power, CPU/GPU load and battery health over a repeatable idle window".to_string());
        diagnoses.push(diagnosis);
    }

    for event in &input.incident.events {
        if matches!(
            event.category,
            crate::incident::EventCategory::SensorAvailability
                | crate::incident::EventCategory::Hotplug
        ) {
            let mut diagnosis = Diagnosis::new(
                "investigation.diagnosis.sensor_disappeared",
                EvidenceClass::HardwareReportedState,
                event.severity,
            );
            diagnosis
                .supporting_evidence
                .extend(event.evidence.iter().map(|evidence| evidence.id.clone()));
            diagnosis
                .missing_measurements
                .push("Whether the device is still physically present".to_string());
            diagnosis.verification_steps.push(
                "Re-run read-only inventory and compare the device tree before and after"
                    .to_string(),
            );
            diagnoses.push(diagnosis);
            break;
        }
    }

    if diagnoses.is_empty() {
        let mut diagnosis = Diagnosis::new(
            "investigation.diagnosis.insufficient",
            EvidenceClass::InsufficientEvidence,
            IncidentSeverity::Info,
        );
        diagnosis.missing_measurements.push(
            "No anomaly, correlation or hardware-reported condition in the selected incident"
                .to_string(),
        );
        diagnoses.push(diagnosis);
    }

    for capability in input.capabilities {
        if matches!(
            capability.state,
            CapabilityState::Unsupported
                | CapabilityState::PermissionRestricted
                | CapabilityState::NotDetected
                | CapabilityState::TemporarilyUnavailable
        ) {
            missing.push(format!("{}: {}", capability.collector, capability.detail));
        }
    }
    for correlation in input.correlations {
        for limitation in &correlation.limitations {
            limitations.push(format!("{}: {limitation:?}", correlation.id));
        }
    }
    missing.sort();
    missing.dedup();
    limitations.sort();
    limitations.dedup();
    diagnoses.truncate(MAX_INVESTIGATION_DIAGNOSES);
    InvestigationReport {
        incident_id: input.incident.id.clone(),
        diagnoses,
        correlations: input.correlations.to_vec(),
        missing_measurements: missing,
        limitations,
    }
}

fn evidence_ids(incident: &Incident) -> Vec<String> {
    incident
        .events
        .iter()
        .flat_map(|event| event.evidence.iter().map(|evidence| evidence.id.clone()))
        .collect()
}

fn find_anomaly<'a>(anomalies: &'a [AnomalyEvent], needles: &[&str]) -> Option<&'a AnomalyEvent> {
    anomalies.iter().find(|anomaly| {
        let metric = anomaly.metric.to_ascii_lowercase();
        needles.iter().any(|needle| metric.contains(needle))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anomaly::{AnomalySeverity, BaselineWindow, DetectionMethod, RecoveryStatus};
    use crate::evidence::EvidencePoint;
    use crate::incident::{EventCategory, IncidentEvent, Provenance};

    fn series(metric: &str, unit: &str, values: &[(u64, Option<f64>)]) -> EvidenceSeries {
        EvidenceSeries {
            metric_id: metric.to_string(),
            label: metric.to_string(),
            unit: unit.to_string(),
            aggregate_resolution_ms: None,
            points: values
                .iter()
                .map(|(at_ms, value)| EvidencePoint {
                    at_ms: *at_ms,
                    value: *value,
                })
                .collect(),
        }
    }

    fn anomaly(metric: &str, at_ms: u64) -> AnomalyEvent {
        AnomalyEvent {
            id: format!("anomaly:{metric}:{at_ms}"),
            metric: metric.to_string(),
            component: Some("cpu0".to_string()),
            sensor_id: None,
            detected_at_ms: at_ms,
            baseline: BaselineWindow {
                samples: 20,
                start_ms: Some(0),
                end_ms: Some(at_ms.saturating_sub(1000)),
                mean_interval_ms: Some(1000),
            },
            baseline_value: 50.0,
            observed_value: 90.0,
            deviation: 40.0,
            score: 3.0,
            method: DetectionMethod::RobustZScore,
            severity: AnomalySeverity::Warning,
            supporting_samples: 3,
            duration_ms: 2_000,
            limitations: Vec::new(),
            recovery: RecoveryStatus::Active,
        }
    }

    fn incident() -> Incident {
        let event = IncidentEvent::new(
            1_000,
            EventCategory::Thermal,
            IncidentSeverity::Warning,
            "investigation.event.thermal",
            Provenance::live("test"),
        )
        .with_component("cpu0")
        .with_evidence(crate::incident::Evidence::new(
            EvidenceClass::MeasuredObservation,
            1_000,
            "test",
            "package temperature high",
        ));
        Incident {
            id: "incident:test".to_string(),
            started_at_ms: 1_000,
            updated_at_ms: 2_000,
            ended_at_ms: None,
            severity: IncidentSeverity::Warning,
            status: crate::incident::ResolutionStatus::Open,
            title_key: "investigation.event.thermal".to_string(),
            summary: "thermal".to_string(),
            components: vec!["cpu0".to_string()],
            session_id: None,
            events: vec![event],
            diagnoses: Vec::new(),
        }
    }

    #[test]
    fn positive_lagged_series_are_correlated() {
        let left = series(
            "cpu.usage",
            "%",
            &(0..30)
                .map(|index| (index * 1000, Some(index as f64)))
                .collect::<Vec<_>>(),
        );
        let right = series(
            "cpu.temp",
            "°C",
            &(0..30)
                .map(|index| ((index + 2) * 1000, Some(index as f64 * 2.0)))
                .collect::<Vec<_>>(),
        );
        let results = correlate_series(
            &[left, right],
            &CorrelationConfig {
                use_first_differences: false,
                ..CorrelationConfig::default()
            },
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].direction, CorrelationDirection::Positive);
        assert!(results[0].coefficient > 0.9);
        assert_eq!(results[0].lag_ms, 2_000);
        assert!(
            results[0]
                .limitations
                .contains(&CorrelationLimitation::DifferentUnits)
        );
    }

    #[test]
    fn negative_and_missing_series_are_handled() {
        let left = series(
            "memory.available",
            "B",
            &(0..30)
                .map(|index| (index * 1000, Some(100.0 - index as f64)))
                .collect::<Vec<_>>(),
        );
        let right = series(
            "memory.pressure",
            "%",
            &(0..30)
                .map(|index| {
                    (
                        index * 1000,
                        if index % 7 == 0 {
                            None
                        } else {
                            Some(index as f64)
                        },
                    )
                })
                .collect::<Vec<_>>(),
        );
        let results = correlate_series(
            &[left, right],
            &CorrelationConfig {
                use_first_differences: false,
                ..CorrelationConfig::default()
            },
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].direction, CorrelationDirection::Negative);
        assert!(
            results[0]
                .limitations
                .contains(&CorrelationLimitation::MissingSamples)
        );
    }

    #[test]
    fn uncorrelated_series_are_not_reported() {
        let left = series(
            "a",
            "u",
            &(0..30)
                .map(|index| (index * 1000, Some(index as f64)))
                .collect::<Vec<_>>(),
        );
        let right = series(
            "b",
            "u",
            &(0..30)
                .map(|index| (index * 1000, Some(if index % 2 == 0 { 1.0 } else { -1.0 })))
                .collect::<Vec<_>>(),
        );
        let results = correlate_series(&[left, right], &CorrelationConfig::default());
        assert!(results.is_empty());
    }

    #[test]
    fn correlation_is_bounded_and_input_order_is_deterministic() {
        let series: Vec<EvidenceSeries> = (0..20)
            .map(|index| {
                series(
                    &format!("m{index}"),
                    "u",
                    &(0..30)
                        .map(|point| (point * 1000, Some((point * (index + 1)) as f64)))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let results = correlate_series(&series, &CorrelationConfig::default());
        assert!(results.len() <= MAX_CORRELATION_RESULTS);
        let again = correlate_series(&series, &CorrelationConfig::default());
        assert_eq!(results, again);
    }

    #[test]
    fn thermal_investigation_links_anomalies_and_missing_counter() {
        let anomalies = vec![
            anomaly("cpu.temperature", 5_000),
            anomaly("cpu.usage.total", 5_000),
        ];
        let report = investigate(&InvestigationInput {
            incident: &incident(),
            series: &[],
            anomalies: &anomalies,
            correlations: &[],
            capabilities: &[],
        });
        let diagnosis = report
            .diagnoses
            .iter()
            .find(|diagnosis| diagnosis.title_key == "investigation.diagnosis.cpu_thermal")
            .expect("thermal diagnosis");
        assert_eq!(diagnosis.classification, EvidenceClass::PlausibleHypothesis);
        assert_eq!(diagnosis.supporting_evidence.len(), 3);
        assert!(!diagnosis.missing_measurements.is_empty());
        assert!(!diagnosis.alternative_explanations.is_empty());
    }

    #[test]
    fn throttle_counter_promotes_the_condition_but_not_a_cause() {
        let mut incident = incident();
        incident.events[0]
            .evidence
            .push(crate::incident::Evidence::new(
                EvidenceClass::HardwareReportedState,
                1_000,
                "cpu_diag",
                "package throttle counter increased",
            ));
        let report = investigate(&InvestigationInput {
            incident: &incident,
            series: &[],
            anomalies: &[anomaly("cpu.temperature", 5_000)],
            correlations: &[],
            capabilities: &[],
        });
        let diagnosis = report
            .diagnoses
            .iter()
            .find(|diagnosis| diagnosis.title_key == "investigation.diagnosis.cpu_thermal")
            .expect("thermal diagnosis");
        assert_eq!(diagnosis.classification, EvidenceClass::ConfirmedCondition);
        assert!(
            diagnosis
                .missing_measurements
                .iter()
                .any(|missing| missing.contains("frequency"))
        );
    }

    #[test]
    fn no_evidence_yields_an_explicit_insufficient_diagnosis() {
        let report = investigate(&InvestigationInput {
            incident: &incident(),
            series: &[],
            anomalies: &[],
            correlations: &[],
            capabilities: &[CollectorCapability {
                collector: "gpu".to_string(),
                state: CapabilityState::PermissionRestricted,
                detail: "no permission".to_string(),
            }],
        });
        assert_eq!(
            report.diagnoses[0].classification,
            EvidenceClass::InsufficientEvidence
        );
        assert!(
            report
                .missing_measurements
                .iter()
                .any(|missing| missing.contains("gpu"))
        );
    }

    #[test]
    fn sensor_disappearance_uses_hardware_reported_state() {
        let mut incident = incident();
        incident.events[0].category = EventCategory::SensorAvailability;
        incident.events[0].evidence[0].text = "device disconnected".to_string();
        let report = investigate(&InvestigationInput {
            incident: &incident,
            series: &[],
            anomalies: &[],
            correlations: &[],
            capabilities: &[],
        });
        assert!(report.diagnoses.iter().any(|diagnosis| {
            diagnosis.title_key == "investigation.diagnosis.sensor_disappeared"
                && diagnosis.classification == EvidenceClass::HardwareReportedState
        }));
    }

    #[test]
    fn series_helpers_keep_gaps_explicit() {
        let value = series(
            "m",
            "u",
            &[(0, Some(1.0)), (1_000, None), (2_000, Some(3.0))],
        );
        assert_eq!(value.points[1].value, None);
    }
}
