//! Deterministic diagnostic scenario replay and evaluation.
//!
//! The dataset is repository-owned, versioned and generated without random
//! input, so identical inputs always produce identical reports. Each scenario
//! declares a ground-truth expectation for one rule:
//!
//! * `Finding`   – the rule must produce a finding,
//! * `NoFinding` – the rule must not produce a finding,
//! * `Abstain`   – the rule must explicitly abstain.
//!
//! Profile scenarios are replayed incrementally: the engine is evaluated on
//! each prefix of the revision chain, and detection latency is the time between
//! the labelled onset and the first prefix that detects the finding. This
//! separates event-level evaluation from individual-sample evaluation.
//!
//! **These are synthetic results.** They demonstrate rule behavior and
//! determinism; they are not evidence of real-hardware diagnostic accuracy.

use crate::bench_suite::ComparableRun;
use crate::diagnosis::{
    BENCHMARK_RULE, BenchmarkObservation, DiagnosticReport, EvidenceInput, FREQUENCY_RULE,
    GPU_UTILIZATION_RULE, MEMORY_RULE, POWER_RULE, STORAGE_RULE, THERMAL_RULE, evaluate,
};
use crate::model::snapshot::{GpuSample, MemorySample, Snapshot};
use crate::profile::{
    BehavioralProfile, PowerContext, ProfileKey, ProfileObservation, WorkloadContext,
};

/// Version of the built-in scenario dataset and its labels.
pub const DATASET_VERSION: u32 = 1;
/// One synthetic observation window.
pub const WINDOW_MS: u64 = 60_000;
/// Observations per window.
pub const SAMPLES_PER_WINDOW: u64 = 60;

/// Ground-truth expectation for one scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedOutcome {
    Finding { rule_id: &'static str },
    NoFinding { rule_id: &'static str },
    Abstain { rule_id: &'static str },
}

impl ExpectedOutcome {
    pub fn rule_id(&self) -> &'static str {
        match self {
            Self::Finding { rule_id } | Self::NoFinding { rule_id } | Self::Abstain { rule_id } => {
                rule_id
            }
        }
    }

    pub fn slug(&self) -> &'static str {
        match self {
            Self::Finding { .. } => "finding",
            Self::NoFinding { .. } => "no_finding",
            Self::Abstain { .. } => "abstain",
        }
    }
}

/// One labelled synthetic scenario.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub id: &'static str,
    pub description: &'static str,
    pub expected: ExpectedOutcome,
    /// Time at which the labelled condition starts (profile scenarios).
    pub onset_ms: Option<u64>,
    pub profiles: Vec<BehavioralProfile>,
    pub snapshot: Snapshot,
    pub benchmarks: Vec<BenchmarkObservation>,
}

fn key(component: &str, metric: &str, unit: &str) -> ProfileKey {
    ProfileKey::new(
        component,
        metric,
        unit,
        WorkloadContext::CpuHeavy,
        PowerContext::Ac,
    )
}

fn observations(revision: usize, base: f64, keep_every: usize) -> Vec<ProfileObservation> {
    (0..SAMPLES_PER_WINDOW)
        .map(|index| {
            let at = revision as u64 * WINDOW_MS + index * 1_000;
            let missing = keep_every > 0 && index % keep_every as u64 != 0;
            let value = if missing {
                None
            } else {
                Some(base + (index % 5) as f64)
            };
            ProfileObservation::new(at, value)
        })
        .collect()
}

fn chain(
    component: &str,
    metric: &str,
    unit: &str,
    values: &[f64],
    keep_every: usize,
) -> Vec<BehavioralProfile> {
    let mut profiles: Vec<BehavioralProfile> = Vec::new();
    for (revision, value) in values.iter().enumerate() {
        let profile = BehavioralProfile::build(
            key(component, metric, unit),
            &observations(revision, *value, keep_every),
            profiles.last(),
        );
        profiles.push(profile);
    }
    profiles
}

/// End of the window for a zero-based revision index.
fn window_end(revision: usize) -> u64 {
    revision as u64 * WINDOW_MS + (SAMPLES_PER_WINDOW - 1) * 1_000
}

// The explicit arguments keep each synthetic scenario readable as a table row;
// grouping them into a struct would only add noise for a private test-data
// builder.
#[allow(clippy::too_many_arguments)]
fn profile_scenario(
    id: &'static str,
    description: &'static str,
    expected: ExpectedOutcome,
    onset_revision: Option<usize>,
    component: &str,
    metric: &str,
    unit: &str,
    values: &[f64],
    keep_every: usize,
) -> Scenario {
    let profiles = chain(component, metric, unit, values, keep_every);
    let snapshot = Snapshot {
        sampled_at_ms: profiles
            .last()
            .map(|profile| profile.period_end_ms)
            .unwrap_or(0),
        ..Default::default()
    };
    Scenario {
        id,
        description,
        expected,
        onset_ms: onset_revision.map(window_end),
        profiles,
        snapshot,
        benchmarks: Vec::new(),
    }
}

fn comparable(throughput: f64, threads: usize) -> ComparableRun {
    ComparableRun {
        workload: "cpu_integer",
        workload_version: 1,
        operation_unit: "ops/s".to_string(),
        threads,
        throughput,
        parameters: Some("{}".to_string()),
        adapter_class: None,
    }
}

/// The versioned built-in dataset.
pub fn dataset() -> Vec<Scenario> {
    let thermal = "cpu:package:0";
    let mut scenarios = vec![
        profile_scenario(
            "stable_idle",
            "Stable thermal behavior with no sustained change",
            ExpectedOutcome::NoFinding {
                rule_id: THERMAL_RULE,
            },
            None,
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0, 50.0, 50.0],
            0,
        ),
        profile_scenario(
            "normal_workload_transition",
            "Ordinary load transition below the deviation threshold",
            ExpectedOutcome::NoFinding {
                rule_id: THERMAL_RULE,
            },
            None,
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0, 52.0, 54.0],
            0,
        ),
        profile_scenario(
            "brief_harmless_spike",
            "A short spike that returns to baseline",
            ExpectedOutcome::NoFinding {
                rule_id: THERMAL_RULE,
            },
            None,
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0, 50.0, 65.0, 50.0],
            0,
        ),
        profile_scenario(
            "sustained_thermal_deviation",
            "A sustained thermal shift from the established baseline",
            ExpectedOutcome::Finding {
                rule_id: THERMAL_RULE,
            },
            Some(2),
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0, 50.0, 60.0, 60.0],
            0,
        ),
        profile_scenario(
            "gradual_longitudinal_drift",
            "A gradual rise that stays below the threshold at every single step",
            ExpectedOutcome::Finding {
                rule_id: THERMAL_RULE,
            },
            Some(1),
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0, 52.0, 54.0, 56.0],
            0,
        ),
        profile_scenario(
            "contradictory_low_coverage",
            "A thermal shift observed with mostly missing data",
            ExpectedOutcome::Finding {
                rule_id: THERMAL_RULE,
            },
            Some(2),
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0, 50.0, 60.0, 60.0],
            3,
        ),
        profile_scenario(
            "insufficient_evidence",
            "A single revision cannot establish a baseline",
            ExpectedOutcome::Abstain {
                rule_id: THERMAL_RULE,
            },
            None,
            thermal,
            "cpu.temperature",
            "celsius",
            &[50.0],
            0,
        ),
        profile_scenario(
            "persistent_storage_congestion",
            "Storage latency rises well above the baseline",
            ExpectedOutcome::Finding {
                rule_id: STORAGE_RULE,
            },
            Some(2),
            "storage:nvme0n1",
            "disk.latency_ms",
            "ms",
            &[1.0, 1.0, 5.0, 5.0],
            0,
        ),
    ];

    let mut frequency = profile_scenario(
        "cpu_frequency_reduction_under_load",
        "A sustained frequency drop while CPU utilization stays high",
        ExpectedOutcome::Finding {
            rule_id: FREQUENCY_RULE,
        },
        Some(2),
        thermal,
        "cpu.frequency",
        "Hz",
        &[
            3_000_000_000.0,
            3_000_000_000.0,
            2_000_000_000.0,
            2_000_000_000.0,
        ],
        0,
    );
    frequency.snapshot.cpu.total_usage_percent = Some(80.0);
    scenarios.push(frequency);

    let mut gpu = profile_scenario(
        "gpu_utilization_shift",
        "GPU utilization shifted substantially under the same context",
        ExpectedOutcome::Finding {
            rule_id: GPU_UTILIZATION_RULE,
        },
        Some(2),
        "gpu:0000:01:00.0",
        "gpu.utilization",
        "percent",
        &[20.0, 20.0, 70.0, 70.0],
        0,
    );
    gpu.snapshot.gpus = vec![GpuSample {
        id: "0000:01:00.0".into(),
        temperature_c: Some(60.0),
        power_watts: Some(100.0),
        ..Default::default()
    }];
    scenarios.push(gpu);

    scenarios.push(profile_scenario(
        "power_consumption_increase",
        "Observed power draw increased under the same context",
        ExpectedOutcome::Finding {
            rule_id: POWER_RULE,
        },
        Some(2),
        thermal,
        "cpu.power",
        "W",
        &[10.0, 10.0, 30.0, 30.0],
        0,
    ));

    let pressure = Scenario {
        id: "sustained_memory_pressure",
        description: "Kernel memory pressure above the sustained threshold",
        expected: ExpectedOutcome::Finding {
            rule_id: MEMORY_RULE,
        },
        onset_ms: Some(5_000),
        profiles: Vec::new(),
        snapshot: Snapshot {
            sampled_at_ms: 5_000,
            memory: MemorySample {
                total_bytes: 100,
                used_bytes: Some(92),
                pressure_some_avg10: Some(25.0),
                ..Default::default()
            },
            ..Default::default()
        },
        benchmarks: Vec::new(),
    };
    scenarios.push(pressure);

    scenarios.push(Scenario {
        id: "memory_pressure_below_threshold",
        description: "Memory pressure below the threshold",
        expected: ExpectedOutcome::NoFinding {
            rule_id: MEMORY_RULE,
        },
        onset_ms: None,
        profiles: Vec::new(),
        snapshot: Snapshot {
            sampled_at_ms: 5_000,
            memory: MemorySample {
                total_bytes: 100,
                used_bytes: Some(30),
                pressure_some_avg10: Some(1.0),
                ..Default::default()
            },
            ..Default::default()
        },
        benchmarks: Vec::new(),
    });

    scenarios.push(Scenario {
        id: "benchmark_throughput_regression",
        description: "A compatible benchmark pair with lower throughput",
        expected: ExpectedOutcome::Finding {
            rule_id: BENCHMARK_RULE,
        },
        onset_ms: None,
        profiles: Vec::new(),
        snapshot: Snapshot::default(),
        benchmarks: vec![BenchmarkObservation {
            label: "cpu_integer".to_string(),
            baseline: comparable(100.0, 1),
            candidate: comparable(80.0, 1),
        }],
    });
    scenarios.push(Scenario {
        id: "benchmark_incompatible_runs",
        description: "Different thread counts must abstain, not compare",
        expected: ExpectedOutcome::Abstain {
            rule_id: BENCHMARK_RULE,
        },
        onset_ms: None,
        profiles: Vec::new(),
        snapshot: Snapshot::default(),
        benchmarks: vec![BenchmarkObservation {
            label: "cpu_integer".to_string(),
            baseline: comparable(100.0, 1),
            candidate: comparable(80.0, 4),
        }],
    });
    scenarios
}

/// One scenario's replay result.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ScenarioResult {
    pub id: &'static str,
    pub expected_rule: &'static str,
    pub expected: &'static str,
    pub detected: bool,
    pub abstained: bool,
    pub false_positive: bool,
    pub false_negative: bool,
    pub detection_latency_ms: Option<u64>,
    pub steps: usize,
}

/// Aggregate event-level metrics.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct EvaluationReport {
    pub dataset_version: u32,
    pub engine_version: u32,
    pub scenarios: usize,
    pub true_positives: usize,
    pub false_positives: usize,
    pub true_negatives: usize,
    pub false_negatives: usize,
    pub abstentions: usize,
    pub precision: f64,
    pub recall: f64,
    pub mean_detection_latency_ms: Option<u64>,
    pub max_detection_latency_ms: Option<u64>,
    pub results: Vec<ScenarioResult>,
}

fn evaluate_once(scenario: &Scenario, steps: usize) -> DiagnosticReport {
    let steps = steps.min(scenario.profiles.len());
    let profiles = &scenario.profiles[..steps];
    let mut input = EvidenceInput::new(&scenario.snapshot, profiles);
    if !scenario.benchmarks.is_empty() {
        input = input.with_benchmarks(&scenario.benchmarks);
    }
    evaluate(&input)
}

fn evaluate_scenario(scenario: &Scenario) -> ScenarioResult {
    let mut detected = false;
    let mut abstained = false;
    let mut latency = None;
    let mut steps = 1;
    match &scenario.expected {
        ExpectedOutcome::Finding { rule_id } => {
            let prefixes = scenario.profiles.len().max(1);
            for step in 1..=prefixes {
                steps = step;
                let report = evaluate_once(scenario, step);
                if report
                    .findings
                    .iter()
                    .any(|finding| finding.rule_id == *rule_id)
                {
                    detected = true;
                    if let Some(onset) = scenario.onset_ms {
                        let end = scenario
                            .profiles
                            .get(step.saturating_sub(1))
                            .map(|profile| profile.period_end_ms)
                            .unwrap_or(onset);
                        latency = Some(end.saturating_sub(onset));
                    }
                    break;
                }
            }
        }
        ExpectedOutcome::Abstain { rule_id } => {
            steps = scenario.profiles.len();
            let report = evaluate_once(scenario, steps);
            abstained = report
                .abstentions
                .iter()
                .any(|abstention| abstention.rule_id == *rule_id);
            detected = report
                .findings
                .iter()
                .any(|finding| finding.rule_id == *rule_id);
        }
        ExpectedOutcome::NoFinding { rule_id } => {
            steps = scenario.profiles.len();
            let report = evaluate_once(scenario, steps);
            detected = report
                .findings
                .iter()
                .any(|finding| finding.rule_id == *rule_id);
        }
    }
    let expected = scenario.expected.slug();
    let false_positive = expected != "finding" && detected;
    let false_negative = match expected {
        "finding" => !detected,
        "abstain" => !abstained && !detected,
        _ => false,
    };
    ScenarioResult {
        id: scenario.id,
        expected_rule: scenario.expected.rule_id(),
        expected,
        detected,
        abstained,
        false_positive,
        false_negative,
        detection_latency_ms: latency,
        steps,
    }
}

/// Replay and score an explicit scenario list.
pub fn evaluate_scenarios(scenarios: &[Scenario]) -> EvaluationReport {
    let results: Vec<ScenarioResult> = scenarios.iter().map(evaluate_scenario).collect();
    let mut true_positives = 0;
    let mut false_positives = 0;
    let mut true_negatives = 0;
    let mut false_negatives = 0;
    let mut abstentions = 0;
    for result in &results {
        match result.expected {
            "finding" if result.detected => true_positives += 1,
            "finding" => false_negatives += 1,
            "no_finding" if result.detected => false_positives += 1,
            "no_finding" => true_negatives += 1,
            "abstain" if result.detected => false_positives += 1,
            "abstain" if result.abstained => abstentions += 1,
            "abstain" => false_negatives += 1,
            _ => {}
        }
    }
    let predicted_positive = true_positives + false_positives;
    let actual_positive = true_positives + false_negatives;
    let precision = if predicted_positive == 0 {
        // Convention: no positive prediction and no false positive.
        1.0
    } else {
        true_positives as f64 / predicted_positive as f64
    };
    let recall = if actual_positive == 0 {
        1.0
    } else {
        true_positives as f64 / actual_positive as f64
    };
    let latencies: Vec<u64> = results
        .iter()
        .filter_map(|result| result.detection_latency_ms)
        .collect();
    let mean_detection_latency_ms = if latencies.is_empty() {
        None
    } else {
        Some(latencies.iter().sum::<u64>() / latencies.len() as u64)
    };
    EvaluationReport {
        dataset_version: DATASET_VERSION,
        engine_version: crate::diagnosis::ENGINE_VERSION,
        scenarios: results.len(),
        true_positives,
        false_positives,
        true_negatives,
        false_negatives,
        abstentions,
        precision,
        recall,
        mean_detection_latency_ms,
        max_detection_latency_ms: latencies.iter().max().copied(),
        results,
    }
}

/// Evaluate the built-in dataset.
pub fn evaluate_dataset() -> EvaluationReport {
    evaluate_scenarios(&dataset())
}

/// Deterministic plain-text report.
pub fn render_text(report: &EvaluationReport) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "HardwareScope diagnostic evaluation (dataset v{}, engine v{})\n",
        report.dataset_version, report.engine_version
    ));
    text.push_str(&format!(
        "scenarios={} tp={} fp={} tn={} fn={} abstentions={} precision={:.3} recall={:.3} mean_latency_ms={} max_latency_ms={}\n",
        report.scenarios,
        report.true_positives,
        report.false_positives,
        report.true_negatives,
        report.false_negatives,
        report.abstentions,
        report.precision,
        report.recall,
        report
            .mean_detection_latency_ms
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string()),
        report
            .max_detection_latency_ms
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string()),
    ));
    text.push_str("id                              expected     rule                               detected abstained latency_ms steps\n");
    for result in &report.results {
        text.push_str(&format!(
            "{:<31} {:<12} {:<34} {:<8} {:<9} {:<10} {}\n",
            result.id,
            result.expected,
            result.expected_rule,
            result.detected,
            result.abstained,
            result
                .detection_latency_ms
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            result.steps
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_is_versioned_unique_and_fully_labelled() {
        let scenarios = dataset();
        assert!(scenarios.len() >= 10);
        let mut ids = std::collections::BTreeSet::new();
        for scenario in &scenarios {
            assert!(ids.insert(scenario.id), "duplicate id {}", scenario.id);
            assert!(
                [
                    THERMAL_RULE,
                    STORAGE_RULE,
                    MEMORY_RULE,
                    BENCHMARK_RULE,
                    FREQUENCY_RULE,
                    GPU_UTILIZATION_RULE,
                    POWER_RULE,
                ]
                .contains(&scenario.expected.rule_id()),
                "unknown rule in {}",
                scenario.id
            );
        }
        assert!(
            scenarios
                .iter()
                .any(|scenario| matches!(scenario.expected, ExpectedOutcome::Finding { .. }))
        );
        assert!(
            scenarios
                .iter()
                .any(|scenario| matches!(scenario.expected, ExpectedOutcome::NoFinding { .. }))
        );
        assert!(
            scenarios
                .iter()
                .any(|scenario| matches!(scenario.expected, ExpectedOutcome::Abstain { .. }))
        );
    }

    #[test]
    fn deterministic_dataset_metrics_are_measured() {
        let report = evaluate_dataset();
        println!("{}", render_text(&report));
        assert_eq!(report.dataset_version, DATASET_VERSION);
        assert_eq!(report.scenarios, dataset().len());
        assert_eq!(report.false_positives, 0, "no rule fired on a negative");
        assert_eq!(report.false_negatives, 0, "every labelled event detected");
        assert_eq!(report.precision, 1.0);
        assert_eq!(report.recall, 1.0);
        assert!(report.abstentions >= 2, "abstention is exercised");
        assert!(
            report.mean_detection_latency_ms.unwrap() > 0,
            "latency is measured from the labelled onset"
        );
        // Low-coverage evidence is contradictory, not silently ignored.
        assert!(
            report
                .results
                .iter()
                .any(|result| { result.id == "contradictory_low_coverage" && result.detected })
        );
    }

    #[test]
    fn evaluation_is_deterministic() {
        assert_eq!(evaluate_dataset(), evaluate_dataset());
    }

    #[test]
    fn a_wrong_label_is_reported_as_a_missed_event() {
        let mut scenario = dataset()
            .into_iter()
            .find(|scenario| scenario.id == "stable_idle")
            .unwrap();
        scenario.id = "forced_miss";
        scenario.expected = ExpectedOutcome::Finding {
            rule_id: THERMAL_RULE,
        };
        scenario.onset_ms = Some(0);
        let report = evaluate_scenarios(&[scenario]);
        assert_eq!(report.true_positives, 0);
        assert_eq!(report.false_negatives, 1);
        assert_eq!(report.recall, 0.0);
    }
}
