//! Evidence-based cross-host incident correlation.
//!
//! Correlation never claims causation from temporal coincidence. Every
//! finding carries an explicit evidence class, the observations that support
//! it and any observations that contradict it, plus clock quality and the
//! time window used.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// How strongly a finding is supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceClass {
    /// A single observation, without a relationship.
    DirectObservation,
    /// Two observations on the same host inside the window.
    SameHostCorrelation,
    /// Observations on different hosts inside the window.
    CrossHostTemporalCorrelation,
    /// A relationship the user configured explicitly.
    UserDefinedDependency,
    /// A hypothesis that the evidence supports but does not confirm.
    SupportedHypothesis,
    /// The condition was directly confirmed by an explicit observation.
    ConfirmedCondition,
    /// Not enough evidence, or clocks are too uncertain for the window.
    InsufficientEvidence,
}

impl EvidenceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DirectObservation => "direct_observation",
            Self::SameHostCorrelation => "same_host_correlation",
            Self::CrossHostTemporalCorrelation => "cross_host_temporal_correlation",
            Self::UserDefinedDependency => "user_defined_dependency",
            Self::SupportedHypothesis => "supported_hypothesis",
            Self::ConfirmedCondition => "confirmed_condition",
            Self::InsufficientEvidence => "insufficient_evidence",
        }
    }
}

/// How trustworthy the timestamps are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockQuality {
    /// Agent and collector clocks are known to be close.
    Synchronized,
    /// No clock information was reported.
    #[default]
    Unknown,
    /// Agents may differ by more than the correlation window.
    Unsynchronized,
}

impl ClockQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Synchronized => "synchronized",
            Self::Unknown => "unknown",
            Self::Unsynchronized => "unsynchronized",
        }
    }
}

/// One observation from one host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostObservation {
    pub host_id: String,
    pub kind: String,
    pub metric: Option<String>,
    pub timestamp_ms: u64,
    pub value: Option<f64>,
    pub severity: String,
    pub message: String,
}

/// Explicitly configured host/service dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    pub from_host: String,
    pub from_kind: String,
    pub to_host: String,
    pub to_kind: String,
}

/// Correlation parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CorrelationWindow {
    pub before_ms: u64,
    pub after_ms: u64,
    pub max_clock_skew_ms: u64,
}

impl Default for CorrelationWindow {
    fn default() -> Self {
        Self {
            before_ms: 60_000,
            after_ms: 60_000,
            max_clock_skew_ms: 5_000,
        }
    }
}

/// One correlation result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorrelationFinding {
    pub relation: EvidenceClass,
    pub hosts: Vec<String>,
    pub summary: String,
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub clock_quality: ClockQuality,
    pub supporting: Vec<String>,
    pub contradicting: Vec<String>,
}

/// Correlate a set of observations.
pub fn correlate(
    observations: &[HostObservation],
    dependencies: &[Dependency],
    clock_quality: ClockQuality,
    window: CorrelationWindow,
) -> Vec<CorrelationFinding> {
    let mut findings = Vec::new();
    let mut sorted = observations.to_vec();
    sorted.sort_by(|left, right| {
        left.timestamp_ms
            .cmp(&right.timestamp_ms)
            .then_with(|| left.host_id.cmp(&right.host_id))
            .then_with(|| left.kind.cmp(&right.kind))
    });
    let clock_uncertain = matches!(
        clock_quality,
        ClockQuality::Unknown | ClockQuality::Unsynchronized
    ) && window.after_ms + window.before_ms < window.max_clock_skew_ms * 2;

    // Any observation of a host being unreachable is correlation evidence,
    // never proof that the physical machine is powered off.
    let unreachable: Vec<&HostObservation> = sorted
        .iter()
        .filter(|observation| observation.kind == "host_unreachable")
        .collect();
    if unreachable.len() > 1 {
        let hosts: BTreeSet<&str> = unreachable.iter().map(|o| o.host_id.as_str()).collect();
        if hosts.len() > 1 {
            let start = unreachable
                .iter()
                .map(|o| o.timestamp_ms)
                .min()
                .unwrap_or(0);
            let end = unreachable
                .iter()
                .map(|o| o.timestamp_ms)
                .max()
                .unwrap_or(0);
            findings.push(CorrelationFinding {
                relation: if clock_uncertain {
                    EvidenceClass::InsufficientEvidence
                } else {
                    EvidenceClass::CrossHostTemporalCorrelation
                },
                hosts: hosts.iter().map(|host| host.to_string()).collect(),
                summary: format!(
                    "{} hosts stopped reporting inside {} ms. This may indicate collector or network connectivity trouble and does not prove the hosts are down.",
                    hosts.len(),
                    end.saturating_sub(start)
                ),
                window_start_ms: start,
                window_end_ms: end,
                clock_quality,
                supporting: unreachable
                    .iter()
                    .map(|o| format!("{}: {}", o.host_id, o.message))
                    .collect(),
                contradicting: sorted
                    .iter()
                    .filter(|o| {
                        hosts.contains(o.host_id.as_str())
                            && o.kind == "telemetry_received"
                            && o.timestamp_ms >= start.saturating_sub(window.before_ms)
                    })
                    .map(|o| format!("{}: {}", o.host_id, o.message))
                    .collect(),
            });
        }
    }

    // Same-host pair: a service failure near memory pressure, container
    // restart or storage latency.
    for first in &sorted {
        for second in &sorted {
            if first.host_id != second.host_id || first.kind >= second.kind {
                continue;
            }
            if !is_incident_pair(&first.kind, &second.kind) {
                continue;
            }
            if !within(first.timestamp_ms, second.timestamp_ms, window) {
                continue;
            }
            let relation = if clock_uncertain {
                EvidenceClass::InsufficientEvidence
            } else {
                EvidenceClass::SupportedHypothesis
            };
            findings.push(CorrelationFinding {
                relation,
                hosts: vec![first.host_id.clone()],
                summary: format!(
                    "{} and {} occurred on the same host within the correlation window; this is temporal evidence, not proof of cause.",
                    first.kind, second.kind
                ),
                window_start_ms: first.timestamp_ms.min(second.timestamp_ms),
                window_end_ms: first.timestamp_ms.max(second.timestamp_ms),
                clock_quality,
                supporting: vec![
                    format!("{}: {}", first.host_id, first.message),
                    format!("{}: {}", second.host_id, second.message),
                ],
                contradicting: Vec::new(),
            });
        }
    }

    // Cross-host resource anomaly: the same metric is anomalous on several
    // hosts in the window.
    let anomalies: Vec<&HostObservation> = sorted
        .iter()
        .filter(|observation| observation.kind == "anomaly")
        .collect();
    for first in &anomalies {
        for second in &anomalies {
            if first.host_id >= second.host_id
                || first.metric.is_none()
                || first.metric != second.metric
                || !within(first.timestamp_ms, second.timestamp_ms, window)
            {
                continue;
            }
            findings.push(CorrelationFinding {
                relation: if clock_uncertain {
                    EvidenceClass::InsufficientEvidence
                } else {
                    EvidenceClass::CrossHostTemporalCorrelation
                },
                hosts: vec![first.host_id.clone(), second.host_id.clone()],
                summary: format!(
                    "metric {:?} was anomalous on two hosts within the window; shared workload or a shared dependency is a hypothesis, not a conclusion.",
                    first.metric
                ),
                window_start_ms: first.timestamp_ms.min(second.timestamp_ms),
                window_end_ms: first.timestamp_ms.max(second.timestamp_ms),
                clock_quality,
                supporting: vec![
                    format!("{}: {}", first.host_id, first.message),
                    format!("{}: {}", second.host_id, second.message),
                ],
                contradicting: Vec::new(),
            });
        }
    }

    // Explicit user dependency: only a supported hypothesis, never confirmed.
    for dependency in dependencies {
        let from = sorted
            .iter()
            .find(|o| o.host_id == dependency.from_host && o.kind == dependency.from_kind);
        let to = sorted
            .iter()
            .find(|o| o.host_id == dependency.to_host && o.kind == dependency.to_kind);
        if let (Some(from), Some(to)) = (from, to)
            && within(from.timestamp_ms, to.timestamp_ms, window)
        {
            findings.push(CorrelationFinding {
                    relation: EvidenceClass::UserDefinedDependency,
                    hosts: vec![from.host_id.clone(), to.host_id.clone()],
                    summary: format!(
                        "User-defined dependency: {} on {} relates to {} on {}. The relationship was configured, not inferred from network traffic.",
                        dependency.from_kind,
                        dependency.from_host,
                        dependency.to_kind,
                        dependency.to_host
                    ),
                    window_start_ms: from.timestamp_ms.min(to.timestamp_ms),
                    window_end_ms: from.timestamp_ms.max(to.timestamp_ms),
                    clock_quality,
                    supporting: vec![
                        format!("{}: {}", from.host_id, from.message),
                        format!("{}: {}", to.host_id, to.message),
                    ],
                    contradicting: Vec::new(),
                });
        }
    }

    // A single observation is still useful, but must not claim a relationship.
    if sorted.len() == 1 {
        let observation = &sorted[0];
        findings.push(CorrelationFinding {
            relation: EvidenceClass::DirectObservation,
            hosts: vec![observation.host_id.clone()],
            summary: format!("{} observed on one host", observation.kind),
            window_start_ms: observation.timestamp_ms,
            window_end_ms: observation.timestamp_ms,
            clock_quality,
            supporting: vec![format!("{}: {}", observation.host_id, observation.message)],
            contradicting: Vec::new(),
        });
    }

    findings.sort_by(|left, right| {
        right
            .relation
            .cmp(&left.relation)
            .then_with(|| left.window_start_ms.cmp(&right.window_start_ms))
            .then_with(|| left.summary.cmp(&right.summary))
    });
    findings
}

fn within(first: u64, second: u64, window: CorrelationWindow) -> bool {
    let (earlier, later) = if first <= second {
        (first, second)
    } else {
        (second, first)
    };
    later.saturating_sub(earlier) <= window.after_ms.max(window.before_ms)
}

fn is_incident_pair(left: &str, right: &str) -> bool {
    let pairs = [
        ("service_failed", "memory_pressure"),
        ("service_failed", "storage_latency"),
        ("container_restarted", "memory_pressure"),
        ("container_restarted", "cpu_pressure"),
        ("service_unhealthy", "storage_latency"),
        ("host_reboot", "service_failed"),
    ];
    pairs.iter().any(|(first, second)| {
        (left == *first && right == *second) || (left == *second && right == *first)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(host: &str, kind: &str, timestamp: u64) -> HostObservation {
        HostObservation {
            host_id: host.into(),
            kind: kind.into(),
            metric: None,
            timestamp_ms: timestamp,
            value: None,
            severity: "warning".into(),
            message: format!("{kind} on {host}"),
        }
    }

    #[test]
    fn two_unreachable_hosts_are_correlated_without_claiming_they_are_down() {
        let findings = correlate(
            &[
                observation("h_a", "host_unreachable", 1_000),
                observation("h_b", "host_unreachable", 2_000),
            ],
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        let finding = findings
            .iter()
            .find(|finding| finding.relation == EvidenceClass::CrossHostTemporalCorrelation)
            .expect("cross-host finding");
        assert_eq!(finding.hosts.len(), 2);
        assert!(finding.summary.contains("does not prove"));
    }

    #[test]
    fn same_host_pairs_are_only_hypotheses() {
        let findings = correlate(
            &[
                observation("h_a", "service_failed", 1_000),
                observation("h_a", "memory_pressure", 2_000),
            ],
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        assert!(findings.iter().any(|finding| {
            finding.relation == EvidenceClass::SupportedHypothesis && finding.hosts == ["h_a"]
        }));
        assert!(
            !findings
                .iter()
                .any(|finding| finding.relation == EvidenceClass::ConfirmedCondition)
        );
    }

    #[test]
    fn unrelated_hosts_are_not_correlated() {
        let findings = correlate(
            &[
                observation("h_a", "service_failed", 1_000),
                observation("h_b", "service_failed", 1_000),
            ],
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        assert!(
            findings
                .iter()
                .all(|finding| finding.relation != EvidenceClass::SameHostCorrelation)
        );
    }

    #[test]
    fn observations_outside_the_window_do_not_correlate() {
        let findings = correlate(
            &[
                observation("h_a", "service_failed", 1_000),
                observation("h_a", "memory_pressure", 500_000),
            ],
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        assert!(findings.is_empty());
    }

    #[test]
    fn unknown_clock_quality_downgrades_tight_windows() {
        let window = CorrelationWindow {
            before_ms: 1_000,
            after_ms: 1_000,
            max_clock_skew_ms: 10_000,
        };
        let findings = correlate(
            &[
                observation("h_a", "service_failed", 1_000),
                observation("h_a", "memory_pressure", 1_500),
            ],
            &[],
            ClockQuality::Unknown,
            window,
        );
        assert!(
            findings
                .iter()
                .all(|finding| finding.relation == EvidenceClass::InsufficientEvidence)
        );
    }

    #[test]
    fn user_dependencies_are_labelled_as_configured() {
        let findings = correlate(
            &[
                observation("h_a", "web_down", 1_000),
                observation("h_b", "database_down", 1_500),
            ],
            &[Dependency {
                from_host: "h_a".into(),
                from_kind: "web_down".into(),
                to_host: "h_b".into(),
                to_kind: "database_down".into(),
            }],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        let finding = findings
            .iter()
            .find(|finding| finding.relation == EvidenceClass::UserDefinedDependency)
            .expect("dependency finding");
        assert!(finding.summary.contains("configured"));
    }

    #[test]
    fn shared_anomalies_are_cross_host_temporal_only() {
        let mut first = observation("h_a", "anomaly", 1_000);
        first.metric = Some("cpu.utilization".into());
        let mut second = observation("h_b", "anomaly", 1_100);
        second.metric = Some("cpu.utilization".into());
        let findings = correlate(
            &[first, second],
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        assert!(findings.iter().any(|finding| {
            finding.relation == EvidenceClass::CrossHostTemporalCorrelation
                && finding.hosts.len() == 2
        }));
    }

    #[test]
    fn correlation_is_deterministic() {
        let observations = vec![
            observation("h_b", "host_unreachable", 1_000),
            observation("h_a", "host_unreachable", 2_000),
        ];
        let first = correlate(
            &observations,
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        let second = correlate(
            &observations,
            &[],
            ClockQuality::Synchronized,
            CorrelationWindow::default(),
        );
        assert_eq!(first, second);
    }
}
