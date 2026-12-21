//! Evidence-driven diagnostic rules.
//!
//! This layer is deliberately separate from the live snapshot checks in
//! [`crate::diagnostics`]: it evaluates *windows* (behavioral profiles,
//! benchmark pairs, configuration changes) and produces explainable findings
//! with:
//!
//! * declared prerequisites,
//! * supporting, contradicting and missing evidence,
//! * abstention when the evidence is insufficient,
//! * a candidate explanation with alternatives (never a confirmed diagnosis),
//! * a qualitative confidence rationale and limitations.
//!
//! Every rule is deterministic: the same input produces the same report.
//! Statistical deviation is never labelled a hardware failure.

use serde::{Deserialize, Serialize};

use crate::bench_suite::{ComparableRun, compare_runs};
use crate::diagnostics::{DiagnosticCategory, DiagnosticSeverity};
use crate::model::availability::Availability;
use crate::model::snapshot::Snapshot;
use crate::profile::{BehavioralProfile, ConfidenceLevel, ProfileKey};

/// Version of the rule engine and rule identifiers.
pub const ENGINE_VERSION: u32 = 1;
/// Maximum findings kept in one report.
pub const MAX_FINDINGS: usize = 256;
/// Minimum valid observations for a profile to be used as evidence.
pub const MIN_EVIDENCE_SAMPLES: u64 = 10;
/// Thermal deviation threshold in degrees Celsius when no scale is known.
pub const THERMAL_DEVIATION_CELSIUS: f64 = 5.0;
/// Multiplier applied to the baseline effective scale.
pub const DRIFT_SIGMA: f64 = 3.0;
/// Storage latency ratio considered increased.
pub const STORAGE_LATENCY_RATIO: f64 = 1.5;
/// Memory pressure (`some avg10`) considered sustained.
pub const MEMORY_PRESSURE_PERCENT: f64 = 10.0;
/// Benchmark throughput change considered a regression (percent).
pub const BENCHMARK_REGRESSION_PERCENT: f64 = -10.0;

pub const THERMAL_RULE: &str = "thermal.sustained_deviation.v1";
pub const STORAGE_RULE: &str = "storage.latency_increase.v1";
pub const MEMORY_RULE: &str = "memory.sustained_pressure.v1";
pub const BENCHMARK_RULE: &str = "benchmark.throughput_regression.v1";
pub const FREQUENCY_RULE: &str = "cpu.frequency_reduction.v1";
pub const GPU_UTILIZATION_RULE: &str = "gpu.utilization_shift.v1";
pub const POWER_RULE: &str = "power.consumption_increase.v1";

/// Minimum relative frequency drop before the rule considers a finding.
pub const FREQUENCY_DROP_RATIO: f64 = 0.10;
/// Utilization below which a frequency drop is attributed to idling.
pub const FREQUENCY_IDLE_UTILIZATION: f64 = 20.0;
/// GPU utilization shift in percentage points.
pub const GPU_UTILIZATION_DELTA: f64 = 15.0;
/// Relative power increase.
pub const POWER_INCREASE_RATIO: f64 = 1.25;

/// Role of one evidence item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidencePolarity {
    Supporting,
    Contradicting,
    Missing,
}

impl EvidencePolarity {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Supporting => "supporting",
            Self::Contradicting => "contradicting",
            Self::Missing => "missing",
        }
    }
}

/// One referenced observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceItem {
    /// Stable reference (profile key, metric or benchmark label).
    pub reference: String,
    pub source: String,
    /// Rendered observation; `None` when the evidence is missing.
    pub observed: Option<String>,
    pub polarity: EvidencePolarity,
    pub availability: Availability,
    pub note: String,
}

/// Why a confidence level was chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfidenceRationale {
    pub level: ConfidenceLevel,
    pub reasons: Vec<String>,
}

/// Candidate explanation with explicit alternatives. `confirmed` is always
/// false: rules never establish a hardware defect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateExplanation {
    pub summary: String,
    pub alternatives: Vec<String>,
    pub confirmed: bool,
}

/// One explainable finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceDiagnosis {
    pub rule_id: String,
    pub rule_version: u32,
    pub component: String,
    pub interval_start_ms: u64,
    pub interval_end_ms: u64,
    pub category: DiagnosticCategory,
    pub severity: DiagnosticSeverity,
    pub supporting: Vec<EvidenceItem>,
    pub contradicting: Vec<EvidenceItem>,
    pub missing: Vec<EvidenceItem>,
    pub candidate: CandidateExplanation,
    pub confidence: ConfidenceRationale,
    pub limitations: Vec<String>,
    pub suggested_observations: Vec<String>,
}

impl EvidenceDiagnosis {
    pub fn evidence_count(&self) -> usize {
        self.supporting.len() + self.contradicting.len() + self.missing.len()
    }
}

/// Explicit abstention: a prerequisite was missing, so no conclusion is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Abstention {
    pub rule_id: String,
    pub rule_version: u32,
    pub missing: Vec<EvidenceItem>,
    pub rationale: String,
}

/// Deterministic report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub engine_version: u32,
    pub evaluated_rules: u32,
    pub findings: Vec<EvidenceDiagnosis>,
    pub abstentions: Vec<Abstention>,
}

impl DiagnosticReport {
    pub fn is_empty(&self) -> bool {
        self.findings.is_empty()
    }
}

/// One benchmark pair offered as evidence. Compatibility is decided by
/// [`compare_runs`], not assumed from the label.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchmarkObservation {
    pub label: String,
    pub baseline: ComparableRun,
    pub candidate: ComparableRun,
}

/// Everything the rules may inspect. All collections are caller-bounded.
pub struct EvidenceInput<'a> {
    pub snapshot: &'a Snapshot,
    pub profiles: &'a [BehavioralProfile],
    pub benchmarks: &'a [BenchmarkObservation],
    pub now_ms: u64,
}

impl<'a> EvidenceInput<'a> {
    pub fn new(snapshot: &'a Snapshot, profiles: &'a [BehavioralProfile]) -> Self {
        Self {
            snapshot,
            profiles,
            benchmarks: &[],
            now_ms: snapshot.sampled_at_ms,
        }
    }

    pub fn with_benchmarks(mut self, benchmarks: &'a [BenchmarkObservation]) -> Self {
        self.benchmarks = benchmarks;
        self
    }
}

enum RuleOutcome {
    Finding(Box<EvidenceDiagnosis>),
    Abstained(Abstention),
    NoFinding,
}

/// Evaluate every rule and return a deterministic, bounded report.
pub fn evaluate(input: &EvidenceInput<'_>) -> DiagnosticReport {
    let pairs = profile_pairs(input.profiles);
    let mut findings = Vec::new();
    let mut abstentions = Vec::new();
    let rules: [(&str, RuleOutcome); 7] = [
        (THERMAL_RULE, thermal_rule(&pairs)),
        (STORAGE_RULE, storage_rule(&pairs)),
        (MEMORY_RULE, memory_rule(input)),
        (BENCHMARK_RULE, benchmark_rule(input)),
        (FREQUENCY_RULE, frequency_rule(&pairs, input)),
        (GPU_UTILIZATION_RULE, gpu_utilization_rule(&pairs, input)),
        (POWER_RULE, power_rule(&pairs)),
    ];
    for (rule, outcome) in rules {
        match outcome {
            RuleOutcome::Finding(finding) if findings.len() < MAX_FINDINGS => {
                findings.push(*finding);
            }
            RuleOutcome::Abstained(abstention) => abstentions.push(abstention),
            _ => {
                let _ = rule;
            }
        }
    }
    findings.sort_by(|left, right| {
        (
            left.rule_id.as_str(),
            left.component.as_str(),
            left.interval_start_ms,
        )
            .cmp(&(
                right.rule_id.as_str(),
                right.component.as_str(),
                right.interval_start_ms,
            ))
    });
    abstentions.sort_by(|left, right| left.rule_id.cmp(&right.rule_id));
    DiagnosticReport {
        engine_version: ENGINE_VERSION,
        evaluated_rules: 7,
        findings,
        abstentions,
    }
}

/// Reference/current pairs per context-aware key.
///
/// The reference is the most recent explicitly confirmed change, else the
/// oldest usable baseline. Using the oldest established baseline (instead of
/// always the immediately previous revision) means a sustained shift is still
/// evaluated after it first appears, and a gradual drift accumulates instead of
/// hiding below the threshold at every single step.
fn profile_pairs(profiles: &[BehavioralProfile]) -> Vec<(&BehavioralProfile, &BehavioralProfile)> {
    let mut by_key: std::collections::BTreeMap<&ProfileKey, Vec<&BehavioralProfile>> =
        std::collections::BTreeMap::new();
    for profile in profiles {
        if profile.lifecycle.is_terminal() {
            continue;
        }
        by_key.entry(&profile.key).or_default().push(profile);
    }
    let mut pairs = Vec::new();
    for (_, mut revisions) in by_key {
        revisions.sort_by_key(|profile| (profile.revision, profile.created_at_ms));
        revisions.dedup_by_key(|profile| profile.revision);
        let reference = revisions
            .iter()
            .rev()
            .copied()
            .find(|profile| profile.lifecycle == crate::profile::ProfileLifecycle::ConfirmedChange)
            .or_else(|| {
                revisions.iter().copied().find(|profile| {
                    profile.is_usable_baseline() && profile.summary.median.is_some()
                })
            });
        let current = revisions.last().copied();
        if let (Some(reference), Some(current)) = (reference, current)
            && reference.revision != current.revision
        {
            pairs.push((reference, current));
        }
    }
    pairs
}

fn evidence(
    reference: impl Into<String>,
    source: impl Into<String>,
    observed: Option<String>,
    polarity: EvidencePolarity,
    availability: Availability,
    note: impl Into<String>,
) -> EvidenceItem {
    EvidenceItem {
        reference: reference.into(),
        source: source.into(),
        observed,
        polarity,
        availability,
        note: note.into(),
    }
}

fn is_thermal(key: &ProfileKey) -> bool {
    let metric = key.metric_id.to_ascii_lowercase();
    metric.contains("temperature") || metric.contains("temp") || key.unit == "celsius"
}

fn is_storage_latency(key: &ProfileKey) -> bool {
    let metric = key.metric_id.to_ascii_lowercase();
    (metric.contains("latency") || metric.contains("await"))
        && (key.unit.contains("ms") || key.unit.contains("millisecond"))
        && (key.component_id.starts_with("storage:")
            || metric.contains("disk")
            || metric.contains("io"))
}

fn capped_confidence(
    profile: &BehavioralProfile,
    cap: ConfidenceLevel,
    extra: &[&str],
) -> ConfidenceRationale {
    let mut reasons: Vec<String> = profile
        .confidence
        .reasons
        .iter()
        .map(|reason| reason.slug().to_string())
        .collect();
    reasons.extend(extra.iter().map(|reason| (*reason).to_string()));
    ConfidenceRationale {
        level: profile.confidence.level.min(cap),
        reasons,
    }
}

fn thermal_rule(pairs: &[(&BehavioralProfile, &BehavioralProfile)]) -> RuleOutcome {
    let relevant: Vec<_> = pairs
        .iter()
        .filter(|(baseline, _)| is_thermal(&baseline.key))
        .collect();
    if relevant.is_empty() {
        return RuleOutcome::Abstained(Abstention {
            rule_id: THERMAL_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            missing: vec![evidence(
                "profile:temperature",
                "behavioral profiles",
                None,
                EvidencePolarity::Missing,
                Availability::NotSampled,
                "no baseline/current pair for a temperature metric",
            )],
            rationale: "No comparable thermal profile pair is available".to_string(),
        });
    }
    for (baseline, current) in relevant {
        if current.summary.valid < MIN_EVIDENCE_SAMPLES
            || baseline.summary.valid < MIN_EVIDENCE_SAMPLES
            || baseline.confidence.level == ConfidenceLevel::Insufficient
        {
            return RuleOutcome::Abstained(Abstention {
                rule_id: THERMAL_RULE.to_string(),
                rule_version: ENGINE_VERSION,
                missing: vec![evidence(
                    baseline.key.label(),
                    "behavioral profiles",
                    None,
                    EvidencePolarity::Missing,
                    Availability::NotSampled,
                    format!(
                        "baseline valid={} current valid={} baseline confidence={}",
                        baseline.summary.valid,
                        current.summary.valid,
                        baseline.confidence.level.slug()
                    ),
                )],
                rationale: "Insufficient valid thermal observations for a comparison".to_string(),
            });
        }
        let (Some(baseline_median), Some(current_median)) =
            (baseline.summary.median, current.summary.median)
        else {
            continue;
        };
        let delta = current_median - baseline_median;
        let scale = baseline.summary.effective_scale.unwrap_or(0.0);
        let threshold = (scale * DRIFT_SIGMA).max(THERMAL_DEVIATION_CELSIUS);
        if delta < threshold {
            continue;
        }
        let supporting = vec![
            evidence(
                baseline.key.label(),
                "profile baseline",
                Some(format!("{baseline_median:.3} {}", baseline.key.unit)),
                EvidencePolarity::Supporting,
                Availability::Available,
                format!("revision {} median", baseline.revision),
            ),
            evidence(
                current.key.label(),
                "profile current",
                Some(format!("{current_median:.3} {}", current.key.unit)),
                EvidencePolarity::Supporting,
                Availability::Available,
                format!("revision {} median, delta {delta:.3}", current.revision),
            ),
            evidence(
                "threshold",
                "rule",
                Some(format!("{threshold:.3} {}", baseline.key.unit)),
                EvidencePolarity::Supporting,
                Availability::Available,
                format!("max({DRIFT_SIGMA} robust sigma, {THERMAL_DEVIATION_CELSIUS} °C)"),
            ),
        ];
        let contradicting = if current.summary.coverage_percent < 50.0 {
            vec![evidence(
                current.key.label(),
                "profile current",
                Some(format!("{:.1}% coverage", current.summary.coverage_percent)),
                EvidencePolarity::Contradicting,
                Availability::Stale,
                "less than half of the window had valid observations",
            )]
        } else {
            Vec::new()
        };
        return RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
            rule_id: THERMAL_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            component: baseline.key.component_id.clone(),
            interval_start_ms: current.period_start_ms,
            interval_end_ms: current.period_end_ms,
            category: DiagnosticCategory::Thermal,
            severity: DiagnosticSeverity::Warning,
            supporting,
            contradicting,
            missing: Vec::new(),
            candidate: CandidateExplanation {
                summary: format!(
                    "Sustained thermal deviation of {delta:.1} {} from the comparable baseline",
                    baseline.key.unit
                ),
                alternatives: vec![
                    "Higher ambient temperature".to_string(),
                    "Different workload intensity than the baseline".to_string(),
                    "Cooling or airflow change".to_string(),
                    "Sensor calibration or placement change".to_string(),
                ],
                confirmed: false,
            },
            confidence: capped_confidence(current, ConfidenceLevel::Medium, &["statistical_only"]),
            limitations: vec![
                "Ambient temperature is not measured, so a thermal cause cannot be isolated"
                    .to_string(),
                "A statistical deviation is not a hardware defect".to_string(),
                "Workload context is classified from coarse measurements".to_string(),
            ],
            suggested_observations: vec![
                "Repeat the same bounded workload with a comparable ambient temperature"
                    .to_string(),
                "Inspect fan/cooling device state and thermal trip points".to_string(),
                "Compare the same metric under an idle context".to_string(),
            ],
        }));
    }
    RuleOutcome::NoFinding
}

fn storage_rule(pairs: &[(&BehavioralProfile, &BehavioralProfile)]) -> RuleOutcome {
    let relevant: Vec<_> = pairs
        .iter()
        .filter(|(baseline, _)| is_storage_latency(&baseline.key))
        .collect();
    if relevant.is_empty() {
        return RuleOutcome::Abstained(Abstention {
            rule_id: STORAGE_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            missing: vec![evidence(
                "profile:storage_latency",
                "behavioral profiles",
                None,
                EvidencePolarity::Missing,
                Availability::NotSampled,
                "no baseline/current pair for a storage latency metric",
            )],
            rationale: "No comparable storage latency profile pair is available".to_string(),
        });
    }
    for (baseline, current) in relevant {
        if current.summary.valid < MIN_EVIDENCE_SAMPLES
            || baseline.summary.valid < MIN_EVIDENCE_SAMPLES
        {
            return RuleOutcome::Abstained(Abstention {
                rule_id: STORAGE_RULE.to_string(),
                rule_version: ENGINE_VERSION,
                missing: vec![evidence(
                    baseline.key.label(),
                    "behavioral profiles",
                    None,
                    EvidencePolarity::Missing,
                    Availability::NotSampled,
                    "too few valid latency observations",
                )],
                rationale: "Insufficient valid storage latency observations".to_string(),
            });
        }
        let (Some(baseline_median), Some(current_median)) =
            (baseline.summary.median, current.summary.median)
        else {
            continue;
        };
        if baseline_median <= 0.0 {
            continue;
        }
        let ratio = current_median / baseline_median;
        let scale_ratio = baseline
            .summary
            .effective_scale
            .filter(|scale| *scale > 0.0)
            .map(|scale| current_median / scale);
        let significant =
            ratio >= STORAGE_LATENCY_RATIO || scale_ratio.is_some_and(|z| z >= DRIFT_SIGMA);
        if !significant {
            continue;
        }
        return RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
            rule_id: STORAGE_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            component: baseline.key.component_id.clone(),
            interval_start_ms: current.period_start_ms,
            interval_end_ms: current.period_end_ms,
            category: DiagnosticCategory::Storage,
            severity: DiagnosticSeverity::Warning,
            supporting: vec![
                evidence(
                    baseline.key.label(),
                    "profile baseline",
                    Some(format!("{baseline_median:.3} {}", baseline.key.unit)),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("revision {} median", baseline.revision),
                ),
                evidence(
                    current.key.label(),
                    "profile current",
                    Some(format!(
                        "{current_median:.3} {} ({ratio:.2}x)",
                        current.key.unit
                    )),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("revision {} median", current.revision),
                ),
            ],
            contradicting: Vec::new(),
            missing: Vec::new(),
            candidate: CandidateExplanation {
                summary: format!(
                    "Storage response latency increased {ratio:.2}x over the comparable baseline"
                ),
                alternatives: vec![
                    "Concurrent I/O workload congestion".to_string(),
                    "Filesystem or controller activity".to_string(),
                    "Device health or thermal state".to_string(),
                    "Different access pattern (read/write mix)".to_string(),
                ],
                confirmed: false,
            },
            confidence: capped_confidence(
                current,
                ConfidenceLevel::Medium,
                &["statistical_only", "io_workload_not_isolated"],
            ),
            limitations: vec![
                "Workload and queue depth are not controlled between the two windows".to_string(),
                "Filesystem-level and physical-device latency are not separated here".to_string(),
                "Vendor health attributes are not universal failure predictions".to_string(),
            ],
            suggested_observations: vec![
                "Repeat the same bounded storage benchmark on both windows".to_string(),
                "Inspect SMART/NVMe health metadata read-only".to_string(),
                "Check queue depth and utilization during the slow window".to_string(),
            ],
        }));
    }
    RuleOutcome::NoFinding
}

fn memory_rule(input: &EvidenceInput<'_>) -> RuleOutcome {
    let pressure = input.snapshot.memory.pressure_some_avg10;
    let Some(pressure) = pressure.filter(|value| value.is_finite()) else {
        return RuleOutcome::Abstained(Abstention {
            rule_id: MEMORY_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            missing: vec![evidence(
                "memory.pressure.some.avg10",
                "/proc/pressure/memory",
                None,
                EvidencePolarity::Missing,
                Availability::Unsupported,
                "memory pressure is not exposed on this kernel or was not collected",
            )],
            rationale: "Memory pressure is unavailable".to_string(),
        });
    };
    if pressure < MEMORY_PRESSURE_PERCENT {
        return RuleOutcome::NoFinding;
    }
    let used_percent = input
        .snapshot
        .memory
        .used_bytes
        .filter(|_| input.snapshot.memory.total_bytes > 0)
        .map(|used| used as f64 / input.snapshot.memory.total_bytes as f64 * 100.0);
    let mut supporting = vec![evidence(
        "memory.pressure.some.avg10",
        "/proc/pressure/memory",
        Some(format!("{pressure:.2}%")),
        EvidencePolarity::Supporting,
        Availability::Available,
        format!("threshold {MEMORY_PRESSURE_PERCENT}%"),
    )];
    if let Some(used) = used_percent {
        supporting.push(evidence(
            "memory.used.percent",
            "/proc/meminfo",
            Some(format!("{used:.1}%")),
            EvidencePolarity::Supporting,
            Availability::Available,
            "derived from MemAvailable semantics",
        ));
    }
    RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
        rule_id: MEMORY_RULE.to_string(),
        rule_version: ENGINE_VERSION,
        component: "memory".to_string(),
        interval_start_ms: input.snapshot.sampled_at_ms,
        interval_end_ms: input.snapshot.sampled_at_ms,
        category: DiagnosticCategory::SystemPressure,
        severity: DiagnosticSeverity::Warning,
        supporting,
        contradicting: Vec::new(),
        missing: Vec::new(),
        candidate: CandidateExplanation {
            summary: "Sustained memory pressure reported by the kernel".to_string(),
            alternatives: vec![
                "A memory-intensive workload".to_string(),
                "Page cache reclaim under ordinary activity".to_string(),
                "Swap or zram configuration effects".to_string(),
            ],
            confirmed: false,
        },
        confidence: ConfidenceRationale {
            level: if used_percent.is_some() {
                ConfidenceLevel::Medium
            } else {
                ConfidenceLevel::Low
            },
            reasons: vec![
                "single_observation".to_string(),
                "kernel_reported_pressure".to_string(),
            ],
        },
        limitations: vec![
            "One snapshot is not a sustained window; pressure is a 10-second kernel average"
                .to_string(),
            "Processes are not inspected for identity or memory contents".to_string(),
        ],
        suggested_observations: vec![
            "Record a longer window and compare the pressure trend".to_string(),
            "Inspect swap activity and per-NUMA memory read-only".to_string(),
        ],
    }))
}

fn benchmark_rule(input: &EvidenceInput<'_>) -> RuleOutcome {
    if input.benchmarks.is_empty() {
        return RuleOutcome::Abstained(Abstention {
            rule_id: BENCHMARK_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            missing: vec![evidence(
                "benchmark:pair",
                "benchmark results",
                None,
                EvidencePolarity::Missing,
                Availability::NotSampled,
                "no compatible benchmark pair was supplied",
            )],
            rationale: "No benchmark pair is available".to_string(),
        });
    }
    for observation in input.benchmarks {
        match compare_runs(&observation.baseline, &observation.candidate) {
            Err(incompatibility) => {
                return RuleOutcome::Abstained(Abstention {
                    rule_id: BENCHMARK_RULE.to_string(),
                    rule_version: ENGINE_VERSION,
                    missing: vec![evidence(
                        observation.label.clone(),
                        "benchmark comparison",
                        None,
                        EvidencePolarity::Missing,
                        Availability::Unsupported,
                        format!("runs are not comparable: {}", incompatibility.slug()),
                    )],
                    rationale: "Benchmark runs are not comparable".to_string(),
                });
            }
            Ok(comparison) if comparison.percent <= BENCHMARK_REGRESSION_PERCENT => {
                return RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
                    rule_id: BENCHMARK_RULE.to_string(),
                    rule_version: ENGINE_VERSION,
                    component: observation.baseline.workload.to_string(),
                    interval_start_ms: input.snapshot.sampled_at_ms,
                    interval_end_ms: input.snapshot.sampled_at_ms,
                    category: DiagnosticCategory::Processor,
                    severity: DiagnosticSeverity::Warning,
                    supporting: vec![
                        evidence(
                            observation.label.clone(),
                            "benchmark baseline",
                            Some(format!(
                                "{:.3} {}",
                                comparison.baseline, observation.baseline.operation_unit
                            )),
                            EvidencePolarity::Supporting,
                            Availability::Available,
                            format!(
                                "{} threads, parameters {}",
                                observation.baseline.threads,
                                observation.baseline.parameters.as_deref().unwrap_or("-")
                            ),
                        ),
                        evidence(
                            observation.label.clone(),
                            "benchmark candidate",
                            Some(format!(
                                "{:.3} {}",
                                comparison.candidate, observation.candidate.operation_unit
                            )),
                            EvidencePolarity::Supporting,
                            Availability::Available,
                            format!("{:.2}% change", comparison.percent),
                        ),
                    ],
                    contradicting: Vec::new(),
                    missing: Vec::new(),
                    candidate: CandidateExplanation {
                        summary: format!(
                            "Benchmark throughput {}% below the compatible baseline",
                            comparison.percent.round()
                        ),
                        alternatives: vec![
                            "Background system load during the run".to_string(),
                            "Thermal or power-limit state".to_string(),
                            "Power source (battery versus AC)".to_string(),
                            "Ordinary run-to-run measurement variability".to_string(),
                        ],
                        confirmed: false,
                    },
                    confidence: ConfidenceRationale {
                        level: ConfidenceLevel::Medium,
                        reasons: vec![
                            "workload_and_parameters_match".to_string(),
                            "single_pair".to_string(),
                            "environment_not_controlled".to_string(),
                        ],
                    },
                    limitations: vec![
                        "A throughput difference is not proof of a hardware defect".to_string(),
                        "Repeated runs and variability statistics are not part of this pair"
                            .to_string(),
                    ],
                    suggested_observations: vec![
                        "Repeat both runs at least three times and compare variability".to_string(),
                        "Capture temperature and power context before and during the run"
                            .to_string(),
                    ],
                }));
            }
            Ok(_) => {}
        }
    }
    RuleOutcome::NoFinding
}

fn is_frequency(key: &ProfileKey) -> bool {
    let metric = key.metric_id.to_ascii_lowercase();
    (metric.contains("frequency") || metric.contains("freq"))
        && key.unit.to_ascii_lowercase().contains("hz")
}

fn is_gpu_utilization(key: &ProfileKey) -> bool {
    key.component_id.starts_with("gpu:")
        && key.metric_id.to_ascii_lowercase().contains("utilization")
}

fn is_power(key: &ProfileKey) -> bool {
    let metric = key.metric_id.to_ascii_lowercase();
    metric.contains("power") && (key.unit == "W" || key.unit.to_ascii_lowercase().contains("watt"))
}

/// Matched (baseline, current) thermal evidence pairs with enough samples.
fn usable_pair<'a>(
    pairs: &'a [(&'a BehavioralProfile, &'a BehavioralProfile)],
    predicate: impl Fn(&ProfileKey) -> bool,
) -> Vec<(&'a BehavioralProfile, &'a BehavioralProfile)> {
    pairs
        .iter()
        .filter(|(baseline, current)| {
            predicate(&baseline.key)
                && baseline.key == current.key
                && baseline.summary.valid >= MIN_EVIDENCE_SAMPLES
                && current.summary.valid >= MIN_EVIDENCE_SAMPLES
        })
        .copied()
        .collect()
}

fn no_pair_abstention(rule: &str, reference: &str, note: &str) -> RuleOutcome {
    RuleOutcome::Abstained(Abstention {
        rule_id: rule.to_string(),
        rule_version: ENGINE_VERSION,
        missing: vec![evidence(
            reference,
            "behavioral profiles",
            None,
            EvidencePolarity::Missing,
            Availability::NotSampled,
            note,
        )],
        rationale: "No comparable baseline/current profile pair is available".to_string(),
    })
}

fn frequency_rule(
    pairs: &[(&BehavioralProfile, &BehavioralProfile)],
    input: &EvidenceInput<'_>,
) -> RuleOutcome {
    let relevant = usable_pair(pairs, is_frequency);
    if relevant.is_empty() {
        return no_pair_abstention(
            FREQUENCY_RULE,
            "profile:cpu_frequency",
            "no frequency profile pair with enough valid observations",
        );
    }
    let Some(utilization) = input
        .snapshot
        .cpu
        .total_usage_percent
        .filter(|value| value.is_finite())
    else {
        return RuleOutcome::Abstained(Abstention {
            rule_id: FREQUENCY_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            missing: vec![evidence(
                "cpu.usage.total",
                "/proc/stat",
                None,
                EvidencePolarity::Missing,
                Availability::Unsupported,
                "utilization is a prerequisite so an idle frequency drop is not mistaken for throttling",
            )],
            rationale: "CPU utilization is unavailable".to_string(),
        });
    };
    let temperature_available = input
        .snapshot
        .sensors
        .iter()
        .any(|sensor| sensor.unit == crate::model::Unit::Celsius && sensor.value.is_some());
    let throttle_available = matches!(
        input.snapshot.throttling.availability,
        Availability::Available
    );
    for (baseline, current) in relevant {
        let (Some(baseline_hz), Some(current_hz)) =
            (baseline.summary.median, current.summary.median)
        else {
            continue;
        };
        if baseline_hz <= 0.0 || utilization < FREQUENCY_IDLE_UTILIZATION {
            continue;
        }
        let ratio = current_hz / baseline_hz;
        if ratio > 1.0 - FREQUENCY_DROP_RATIO {
            continue;
        }
        let drop_percent = (1.0 - ratio) * 100.0;
        let mut missing = Vec::new();
        if !throttle_available {
            missing.push(evidence(
                "cpu.throttle.counters",
                "sysfs/thermal",
                None,
                EvidencePolarity::Missing,
                Availability::Unsupported,
                "thermal-throttle counters are unavailable",
            ));
        }
        if !temperature_available {
            missing.push(evidence(
                "cpu.temperature",
                "hwmon/thermal",
                None,
                EvidencePolarity::Missing,
                Availability::Unsupported,
                "no CPU temperature reading is available",
            ));
        }
        let confidence = if throttle_available && temperature_available {
            ConfidenceLevel::Medium
        } else {
            ConfidenceLevel::Low
        };
        return RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
            rule_id: FREQUENCY_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            component: baseline.key.component_id.clone(),
            interval_start_ms: current.period_start_ms,
            interval_end_ms: current.period_end_ms,
            category: DiagnosticCategory::Processor,
            severity: DiagnosticSeverity::Warning,
            supporting: vec![
                evidence(
                    baseline.key.label(),
                    "profile baseline",
                    Some(format!("{baseline_hz:.0} Hz")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("revision {} median", baseline.revision),
                ),
                evidence(
                    current.key.label(),
                    "profile current",
                    Some(format!("{current_hz:.0} Hz ({ratio:.3}x)")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("revision {} median", current.revision),
                ),
                evidence(
                    "cpu.usage.total",
                    "/proc/stat",
                    Some(format!("{utilization:.1}%")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("above the {FREQUENCY_IDLE_UTILIZATION}% idle gate"),
                ),
            ],
            contradicting: Vec::new(),
            missing,
            candidate: CandidateExplanation {
                summary: format!(
                    "Observed CPU frequency {drop_percent:.1}% below the comparable baseline at {utilization:.0}% utilization"
                ),
                alternatives: vec![
                    "Thermal throttling (needs throttle-counter evidence)".to_string(),
                    "Power or thermal limit".to_string(),
                    "CPU governor or policy change".to_string(),
                    "Idle/C-state residency or workload mix".to_string(),
                    "Reported frequency differs from effective frequency".to_string(),
                ],
                confirmed: false,
            },
            confidence: ConfidenceRationale {
                level: confidence,
                reasons: vec![
                    "statistical_only".to_string(),
                    "frequency_is_reported_not_effective".to_string(),
                ],
            },
            limitations: vec![
                "A frequency reduction alone does not prove thermal throttling".to_string(),
                "The reported frequency is OS-provided, not an effective clock measurement"
                    .to_string(),
                "Workload context is classified from coarse measurements".to_string(),
            ],
            suggested_observations: vec![
                "Compare thermal-throttle counters before and during the workload".to_string(),
                "Inspect the CPU governor and energy-performance preference".to_string(),
                "Repeat a fixed bounded benchmark while recording temperature and power"
                    .to_string(),
            ],
        }));
    }
    RuleOutcome::NoFinding
}

fn gpu_utilization_rule(
    pairs: &[(&BehavioralProfile, &BehavioralProfile)],
    input: &EvidenceInput<'_>,
) -> RuleOutcome {
    let relevant = usable_pair(pairs, is_gpu_utilization);
    if relevant.is_empty() {
        return no_pair_abstention(
            GPU_UTILIZATION_RULE,
            "profile:gpu_utilization",
            "no GPU utilization profile pair with enough valid observations",
        );
    }
    for (baseline, current) in relevant {
        let (Some(baseline_percent), Some(current_percent)) =
            (baseline.summary.median, current.summary.median)
        else {
            continue;
        };
        let delta = current_percent - baseline_percent;
        let scale = baseline.summary.effective_scale.unwrap_or(0.0);
        let significant = delta.abs() >= GPU_UTILIZATION_DELTA
            || (scale > 0.0 && delta.abs() / scale >= DRIFT_SIGMA);
        if !significant {
            continue;
        }
        let adapter_id = baseline
            .key
            .component_id
            .strip_prefix("gpu:")
            .unwrap_or(&baseline.key.component_id);
        let gpu = input.snapshot.gpus.iter().find(|gpu| gpu.id == adapter_id);
        let mut supporting = vec![
            evidence(
                baseline.key.label(),
                "profile baseline",
                Some(format!("{baseline_percent:.2}%")),
                EvidencePolarity::Supporting,
                Availability::Available,
                format!("revision {} median", baseline.revision),
            ),
            evidence(
                current.key.label(),
                "profile current",
                Some(format!("{current_percent:.2}% ({delta:+.2} pp)")),
                EvidencePolarity::Supporting,
                Availability::Available,
                format!("revision {} median", current.revision),
            ),
        ];
        let mut missing = Vec::new();
        if let Some(gpu) = gpu {
            if let Some(temperature) = gpu.temperature_c {
                supporting.push(evidence(
                    "gpu.temperature",
                    "driver",
                    Some(format!("{temperature:.1} °C")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    "current snapshot",
                ));
            } else {
                missing.push(evidence(
                    "gpu.temperature",
                    "driver",
                    None,
                    EvidencePolarity::Missing,
                    Availability::Unsupported,
                    "no GPU temperature is reported",
                ));
            }
            if let Some(power) = gpu.power_watts {
                supporting.push(evidence(
                    "gpu.power",
                    "driver",
                    Some(format!("{power:.2} W")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    "current snapshot",
                ));
            }
        }
        return RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
            rule_id: GPU_UTILIZATION_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            component: baseline.key.component_id.clone(),
            interval_start_ms: current.period_start_ms,
            interval_end_ms: current.period_end_ms,
            category: DiagnosticCategory::Graphics,
            severity: DiagnosticSeverity::Info,
            supporting,
            contradicting: Vec::new(),
            missing,
            candidate: CandidateExplanation {
                summary: format!("GPU utilization shifted {delta:+.1} percentage points"),
                alternatives: vec![
                    "Different workload or rendering activity".to_string(),
                    "Power state or clock change".to_string(),
                    "Driver or firmware behavior".to_string(),
                    "Thermal state".to_string(),
                ],
                confirmed: false,
            },
            confidence: ConfidenceRationale {
                level: ConfidenceLevel::Medium,
                reasons: vec![
                    "statistical_only".to_string(),
                    "utilization_is_not_a_defect".to_string(),
                ],
            },
            limitations: vec![
                "Utilization is vendor-reported and not comparable across unrelated engines"
                    .to_string(),
                "A utilization shift is not a hardware failure".to_string(),
            ],
            suggested_observations: vec![
                "Repeat the same workload and compare clocks, temperature and power".to_string(),
                "Check the performance state reported by the driver".to_string(),
            ],
        }));
    }
    RuleOutcome::NoFinding
}

fn power_rule(pairs: &[(&BehavioralProfile, &BehavioralProfile)]) -> RuleOutcome {
    let relevant = usable_pair(pairs, is_power);
    if relevant.is_empty() {
        return no_pair_abstention(
            POWER_RULE,
            "profile:power",
            "no power profile pair with enough valid observations",
        );
    }
    for (baseline, current) in relevant {
        let (Some(baseline_w), Some(current_w)) = (baseline.summary.median, current.summary.median)
        else {
            continue;
        };
        if baseline_w <= 0.0 {
            continue;
        }
        let ratio = current_w / baseline_w;
        let scale = baseline.summary.effective_scale.unwrap_or(0.0);
        let significant = ratio >= POWER_INCREASE_RATIO
            && (scale <= 0.0 || (current_w - baseline_w) / scale >= DRIFT_SIGMA);
        if !significant {
            continue;
        }
        return RuleOutcome::Finding(Box::new(EvidenceDiagnosis {
            rule_id: POWER_RULE.to_string(),
            rule_version: ENGINE_VERSION,
            component: baseline.key.component_id.clone(),
            interval_start_ms: current.period_start_ms,
            interval_end_ms: current.period_end_ms,
            category: DiagnosticCategory::Power,
            severity: DiagnosticSeverity::Warning,
            supporting: vec![
                evidence(
                    baseline.key.label(),
                    "profile baseline",
                    Some(format!("{baseline_w:.3} W")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("revision {} median", baseline.revision),
                ),
                evidence(
                    current.key.label(),
                    "profile current",
                    Some(format!("{current_w:.3} W ({ratio:.2}x)")),
                    EvidencePolarity::Supporting,
                    Availability::Available,
                    format!("revision {} median", current.revision),
                ),
            ],
            contradicting: Vec::new(),
            missing: Vec::new(),
            candidate: CandidateExplanation {
                summary: format!(
                    "Observed power draw increased {:.1}% under the same context",
                    (ratio - 1.0) * 100.0
                ),
                alternatives: vec![
                    "Higher workload intensity".to_string(),
                    "GPU or storage activity".to_string(),
                    "Battery charging".to_string(),
                    "Higher ambient temperature".to_string(),
                    "Different power measurement source".to_string(),
                ],
                confirmed: false,
            },
            confidence: ConfidenceRationale {
                level: ConfidenceLevel::Medium,
                reasons: vec![
                    "statistical_only".to_string(),
                    "power_is_not_a_defect".to_string(),
                ],
            },
            limitations: vec![
                "Power domains and sources can differ between windows".to_string(),
                "Increased power is not evidence of a hardware defect".to_string(),
            ],
            suggested_observations: vec![
                "Compare the same workload with utilization and temperature".to_string(),
                "Check whether the battery was charging".to_string(),
            ],
        }));
    }
    RuleOutcome::NoFinding
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{PowerContext, ProfileObservation, WorkloadContext};

    fn key(metric: &str, unit: &str) -> ProfileKey {
        ProfileKey::new(
            "cpu:package:0",
            metric,
            unit,
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        )
    }

    fn profile(
        key: ProfileKey,
        values: &[f64],
        baseline: Option<&BehavioralProfile>,
    ) -> BehavioralProfile {
        let observations: Vec<ProfileObservation> = values
            .iter()
            .enumerate()
            .map(|(index, value)| ProfileObservation::new(index as u64 * 1_000, Some(*value)))
            .collect();
        BehavioralProfile::build(key, &observations, baseline)
    }

    fn varied(base: f64, count: u64) -> Vec<f64> {
        (0..count).map(|index| base + (index % 5) as f64).collect()
    }

    fn empty_snapshot() -> Snapshot {
        Snapshot {
            sampled_at_ms: 100_000,
            ..Default::default()
        }
    }

    #[test]
    fn thermal_deviation_produces_an_explainable_finding() {
        let baseline = profile(key("cpu.temperature", "celsius"), &varied(50.0, 60), None);
        let current = profile(
            key("cpu.temperature", "celsius"),
            &varied(80.0, 60),
            Some(&baseline),
        );
        let profiles = vec![baseline, current];
        let snapshot = empty_snapshot();
        let report = evaluate(&EvidenceInput::new(&snapshot, &profiles));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == THERMAL_RULE)
            .expect("thermal finding");
        assert_eq!(finding.category, DiagnosticCategory::Thermal);
        assert_eq!(finding.severity, DiagnosticSeverity::Warning);
        assert!(!finding.candidate.confirmed);
        assert!(finding.candidate.alternatives.len() >= 3);
        assert!(finding.supporting.len() >= 2);
        assert!(finding.confidence.level >= ConfidenceLevel::Low);
        assert!(
            finding
                .limitations
                .iter()
                .any(|line| line.contains("not a hardware defect"))
        );
        assert!(report.abstentions.iter().all(|a| a.rule_id != THERMAL_RULE));
    }

    #[test]
    fn thermal_rule_abstains_without_a_baseline_or_enough_data() {
        let only_current = vec![profile(
            key("cpu.temperature", "celsius"),
            &varied(80.0, 60),
            None,
        )];
        let snapshot = empty_snapshot();
        let report = evaluate(&EvidenceInput::new(&snapshot, &only_current));
        let abstention = report
            .abstentions
            .iter()
            .find(|abstention| abstention.rule_id == THERMAL_RULE)
            .expect("thermal abstention");
        assert!(!abstention.missing.is_empty());

        let baseline = profile(key("cpu.temperature", "celsius"), &varied(50.0, 60), None);
        let sparse = profile(
            key("cpu.temperature", "celsius"),
            &[80.0; 3],
            Some(&baseline),
        );
        let profiles = vec![baseline, sparse];
        let report = evaluate(&EvidenceInput::new(&snapshot, &profiles));
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != THERMAL_RULE)
        );
        assert!(
            report
                .abstentions
                .iter()
                .any(|abstention| abstention.rule_id == THERMAL_RULE)
        );
    }

    #[test]
    fn storage_latency_increase_is_detected() {
        let baseline = profile(key("disk.latency_ms", "ms"), &varied(1.0, 60), None);
        let current = profile(
            key("disk.latency_ms", "ms"),
            &varied(6.0, 60),
            Some(&baseline),
        );
        let profiles = vec![baseline, current];
        let snapshot = empty_snapshot();
        let report = evaluate(&EvidenceInput::new(&snapshot, &profiles));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == STORAGE_RULE)
            .expect("storage finding");
        assert_eq!(finding.category, DiagnosticCategory::Storage);
        assert!(finding.candidate.summary.contains("latency"));
    }

    #[test]
    fn memory_pressure_is_measured_or_explicitly_missing() {
        let snapshot = Snapshot {
            sampled_at_ms: 5_000,
            memory: crate::model::snapshot::MemorySample {
                total_bytes: 100,
                used_bytes: Some(95),
                pressure_some_avg10: Some(25.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = evaluate(&EvidenceInput::new(&snapshot, &[]));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == MEMORY_RULE)
            .expect("memory finding");
        assert_eq!(finding.category, DiagnosticCategory::SystemPressure);
        assert_eq!(finding.confidence.level, ConfidenceLevel::Medium);

        let quiet = Snapshot {
            memory: crate::model::snapshot::MemorySample {
                total_bytes: 100,
                used_bytes: Some(20),
                pressure_some_avg10: Some(1.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = evaluate(&EvidenceInput::new(&quiet, &[]));
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != MEMORY_RULE)
        );

        let unavailable = empty_snapshot();
        let report = evaluate(&EvidenceInput::new(&unavailable, &[]));
        let abstention = report
            .abstentions
            .iter()
            .find(|abstention| abstention.rule_id == MEMORY_RULE)
            .expect("memory abstention");
        assert_eq!(
            abstention.missing[0].availability,
            Availability::Unsupported
        );
    }

    fn comparable(throughput: f64) -> ComparableRun {
        ComparableRun {
            workload: "cpu_integer",
            workload_version: 1,
            operation_unit: "ops/s".to_string(),
            threads: 1,
            throughput,
            parameters: Some("{}".to_string()),
            adapter_class: None,
        }
    }

    #[test]
    fn benchmark_regression_requires_compatible_runs() {
        let snapshot = empty_snapshot();
        let observations = vec![BenchmarkObservation {
            label: "cpu_integer".to_string(),
            baseline: comparable(100.0),
            candidate: comparable(80.0),
        }];
        let report = evaluate(&EvidenceInput::new(&snapshot, &[]).with_benchmarks(&observations));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == BENCHMARK_RULE)
            .expect("benchmark finding");
        assert!(finding.candidate.summary.contains("-20"));

        let incompatible = vec![BenchmarkObservation {
            label: "cpu_integer".to_string(),
            baseline: comparable(100.0),
            candidate: ComparableRun {
                threads: 4,
                ..comparable(120.0)
            },
        }];
        let report = evaluate(&EvidenceInput::new(&snapshot, &[]).with_benchmarks(&incompatible));
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != BENCHMARK_RULE)
        );
        let abstention = report
            .abstentions
            .iter()
            .find(|abstention| abstention.rule_id == BENCHMARK_RULE)
            .expect("benchmark abstention");
        assert!(abstention.missing[0].note.contains("different_threads"));

        let improved = vec![BenchmarkObservation {
            label: "cpu_integer".to_string(),
            baseline: comparable(100.0),
            candidate: comparable(130.0),
        }];
        let report = evaluate(&EvidenceInput::new(&snapshot, &[]).with_benchmarks(&improved));
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != BENCHMARK_RULE)
        );
    }

    #[test]
    fn frequency_reduction_requires_utilization_and_evidence() {
        use crate::model::snapshot::CpuSample;

        let baseline = profile(
            key("cpu.frequency", "Hz"),
            &varied(3_000_000_000.0, 60),
            None,
        );
        let current = profile(
            key("cpu.frequency", "Hz"),
            &varied(2_000_000_000.0, 60),
            Some(&baseline),
        );
        let profiles = vec![baseline, current];
        let busy = Snapshot {
            sampled_at_ms: 100_000,
            cpu: CpuSample {
                total_usage_percent: Some(80.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = evaluate(&EvidenceInput::new(&busy, &profiles));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == FREQUENCY_RULE)
            .expect("frequency finding");
        assert_eq!(finding.category, DiagnosticCategory::Processor);
        assert_eq!(finding.severity, DiagnosticSeverity::Warning);
        assert!(!finding.candidate.confirmed);
        assert!(
            finding
                .limitations
                .iter()
                .any(|line| line.contains("does not prove thermal throttling"))
        );
        // Throttle counters and temperature are unavailable here, so they are
        // recorded as missing and the confidence is capped.
        assert!(finding.missing.len() >= 2);
        assert_eq!(finding.confidence.level, ConfidenceLevel::Low);

        let idle = Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(2.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = evaluate(&EvidenceInput::new(&idle, &profiles));
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != FREQUENCY_RULE)
        );

        let unknown = Snapshot::default();
        let report = evaluate(&EvidenceInput::new(&unknown, &profiles));
        assert!(report.abstentions.iter().any(|abstention| {
            abstention.rule_id == FREQUENCY_RULE && !abstention.missing.is_empty()
        }));
    }

    #[test]
    fn gpu_utilization_shift_is_informational() {
        use crate::model::snapshot::GpuSample;

        let gpu_key = ProfileKey::new(
            "gpu:0000:01:00.0",
            "gpu.utilization",
            "percent",
            WorkloadContext::GpuHeavy,
            PowerContext::Ac,
        );
        let baseline = profile(gpu_key.clone(), &varied(20.0, 60), None);
        let current = profile(gpu_key, &varied(70.0, 60), Some(&baseline));
        let profiles = vec![baseline, current];
        let snapshot = Snapshot {
            gpus: vec![GpuSample {
                id: "0000:01:00.0".into(),
                temperature_c: Some(60.0),
                power_watts: Some(100.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        let report = evaluate(&EvidenceInput::new(&snapshot, &profiles));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == GPU_UTILIZATION_RULE)
            .expect("gpu utilization finding");
        assert_eq!(finding.category, DiagnosticCategory::Graphics);
        assert_eq!(finding.severity, DiagnosticSeverity::Info);
        assert!(!finding.candidate.confirmed);
        assert!(
            finding
                .supporting
                .iter()
                .any(|item| item.reference == "gpu.temperature")
        );
    }

    #[test]
    fn power_increase_is_a_candidate_not_a_defect() {
        let baseline = profile(key("cpu.power", "W"), &varied(10.0, 60), None);
        let current = profile(key("cpu.power", "W"), &varied(30.0, 60), Some(&baseline));
        let snapshot = empty_snapshot();
        let report = evaluate(&EvidenceInput::new(&snapshot, &[baseline, current]));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == POWER_RULE)
            .expect("power finding");
        assert_eq!(finding.category, DiagnosticCategory::Power);
        assert!(!finding.candidate.confirmed);
        assert!(finding.candidate.alternatives.len() >= 3);
        assert!(
            finding
                .limitations
                .iter()
                .any(|line| line.contains("not evidence of a hardware defect"))
        );
    }

    #[test]
    fn report_is_deterministic_and_rule_counted() {
        let baseline = profile(key("cpu.temperature", "celsius"), &varied(50.0, 60), None);
        let current = profile(
            key("cpu.temperature", "celsius"),
            &varied(80.0, 60),
            Some(&baseline),
        );
        let profiles = vec![baseline, current];
        let snapshot = empty_snapshot();
        let first = evaluate(&EvidenceInput::new(&snapshot, &profiles));
        let second = evaluate(&EvidenceInput::new(&snapshot, &profiles));
        assert_eq!(first, second);
        assert_eq!(first.engine_version, ENGINE_VERSION);
        assert_eq!(first.evaluated_rules, 7);
        assert!(first.findings.len() <= MAX_FINDINGS);
    }
}
