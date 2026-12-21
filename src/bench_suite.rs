//! Persisted benchmark suites and their sequencing policy.
//!
//! A suite is a bounded ordered list of workload configurations. Starting a
//! suite runs one workload at a time through the existing benchmark engine;
//! cancellation clears the queue so no later workload can start.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::benchmark::Workload;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkStep {
    pub workload: Workload,
    pub duration_s: u64,
    pub threads: usize,
}

impl BenchmarkStep {
    pub fn validate(&self) -> Result<(), String> {
        if self.duration_s == 0 || self.duration_s > 120 {
            return Err("duration must be between 1 and 120 seconds".to_string());
        }
        if self.threads == 0 || self.threads > 64 {
            return Err("thread count must be between 1 and 64".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkSuite {
    pub name: String,
    pub steps: Vec<BenchmarkStep>,
}

impl BenchmarkSuite {
    pub const MAX_STEPS: usize = 32;
    pub const MAX_SUITES: usize = 16;

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err("suite name must contain 1-64 characters".to_string());
        }
        if self.steps.is_empty() || self.steps.len() > Self::MAX_STEPS {
            return Err(format!("a suite must contain 1-{} steps", Self::MAX_STEPS));
        }
        for step in &self.steps {
            step.validate()?;
        }
        Ok(())
    }

    fn step(workload: Workload, threads: usize) -> BenchmarkStep {
        BenchmarkStep {
            workload,
            duration_s: 2,
            threads,
        }
    }

    pub fn quick_cpu() -> Self {
        Self {
            name: "CPU quick test".to_string(),
            steps: vec![
                Self::step(Workload::CpuInteger, 1),
                Self::step(Workload::CpuFloat, 1),
                Self::step(Workload::CpuFnv1a, 1),
                Self::step(Workload::CpuSha256, 1),
            ],
        }
    }

    pub fn memory_quick() -> Self {
        Self {
            name: "Memory quick test".to_string(),
            steps: vec![
                Self::step(Workload::MemoryCopy, 1),
                Self::step(Workload::MemoryLatency, 1),
            ],
        }
    }

    pub fn compression_quick() -> Self {
        Self {
            name: "Compression quick test".to_string(),
            steps: vec![Self::step(Workload::CompressionZstd, 1)],
        }
    }

    /// Scaling comparison for one workload across conservative thread counts.
    pub fn scaling(threads: &[usize]) -> Self {
        Self {
            name: format!("CPU scaling {:?}", threads),
            steps: threads
                .iter()
                .map(|threads| Self::step(Workload::CpuInteger, *threads))
                .collect(),
        }
    }

    /// Repeat every step to obtain independent samples. Bounded by MAX_STEPS.
    pub fn repeated(&self, repeats: usize) -> Self {
        let repeats = repeats.clamp(1, 8);
        let mut steps = Vec::new();
        for _ in 0..repeats {
            for step in &self.steps {
                if steps.len() >= Self::MAX_STEPS {
                    break;
                }
                steps.push(step.clone());
            }
        }
        Self {
            name: format!("{} x{repeats}", self.name),
            steps,
        }
    }

    pub fn templates() -> Vec<Self> {
        vec![
            Self::quick_cpu(),
            Self::memory_quick(),
            Self::compression_quick(),
        ]
    }
}

/// One measured scaling point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalingPoint {
    pub threads: usize,
    pub throughput: f64,
}

/// Throughput scaling relative to the lowest measured thread count.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScalingAnalysis {
    pub points: Vec<ScalingPoint>,
}

impl ScalingAnalysis {
    /// Build from synthetic or measured points. Invalid points are discarded,
    /// points are sorted by thread count and duplicates keep the last value.
    pub fn from_points(points: impl IntoIterator<Item = ScalingPoint>) -> Self {
        let mut by_threads = std::collections::BTreeMap::new();
        for point in points {
            if point.threads == 0 || !point.throughput.is_finite() || point.throughput < 0.0 {
                continue;
            }
            by_threads.insert(point.threads, point.throughput);
        }
        Self {
            points: by_threads
                .into_iter()
                .map(|(threads, throughput)| ScalingPoint {
                    threads,
                    throughput,
                })
                .collect(),
        }
    }

    pub fn baseline(&self) -> Option<ScalingPoint> {
        self.points.first().copied()
    }

    /// Throughput relative to the baseline (1 thread normally).
    pub fn relative(&self, threads: usize) -> Option<f64> {
        let baseline = self.baseline()?;
        if baseline.throughput <= 0.0 {
            return None;
        }
        self.points
            .iter()
            .find(|point| point.threads == threads)
            .map(|point| point.throughput / baseline.throughput)
    }

    /// Scaling efficiency = relative speedup / thread count.
    pub fn efficiency(&self, threads: usize) -> Option<f64> {
        self.relative(threads)
            .map(|relative| relative / threads as f64)
    }

    /// Ideal linear speedup for a thread count.
    pub fn ideal(threads: usize) -> f64 {
        threads as f64
    }
}

/// Minimal identity of one benchmark run for comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparableRun {
    pub workload: &'static str,
    pub workload_version: u32,
    pub operation_unit: String,
    pub threads: usize,
    pub throughput: f64,
    /// Workload parameters (I/O mode, block size, working set, profile, ...).
    pub parameters: Option<String>,
    /// Adapter class for GPU runs (`software`, `physical`).
    pub adapter_class: Option<String>,
}

/// Relative difference between two compatible runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunComparison {
    pub baseline: f64,
    pub candidate: f64,
    pub relative: f64,
    pub percent: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incompatibility {
    DifferentWorkload,
    DifferentVersion,
    DifferentUnit,
    DifferentThreads,
    DifferentParameters,
    MissingMetadata,
    DifferentAdapterClass,
    MissingThroughput,
    ZeroBaseline,
}

impl Incompatibility {
    pub fn slug(self) -> &'static str {
        match self {
            Self::DifferentWorkload => "different_workload",
            Self::DifferentVersion => "different_version",
            Self::DifferentUnit => "different_unit",
            Self::DifferentThreads => "different_threads",
            Self::DifferentParameters => "different_parameters",
            Self::MissingMetadata => "missing_metadata",
            Self::DifferentAdapterClass => "different_adapter_class",
            Self::MissingThroughput => "missing_throughput",
            Self::ZeroBaseline => "zero_baseline",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::DifferentWorkload => "benchmarks.incompatible.workload",
            Self::DifferentVersion => "benchmarks.incompatible.version",
            Self::DifferentUnit => "benchmarks.incompatible.unit",
            Self::DifferentThreads => "benchmarks.incompatible.threads",
            Self::DifferentParameters => "benchmarks.incompatible.parameters",
            Self::MissingMetadata => "benchmarks.incompatible.metadata",
            Self::DifferentAdapterClass => "benchmarks.incompatible.adapter",
            Self::MissingThroughput => "benchmarks.incompatible.missing",
            Self::ZeroBaseline => "benchmarks.incompatible.zero",
        }
    }
}

/// Compare only runs with equivalent measurement semantics.
pub fn compare_runs(
    baseline: &ComparableRun,
    candidate: &ComparableRun,
) -> Result<RunComparison, Incompatibility> {
    if baseline.workload != candidate.workload {
        return Err(Incompatibility::DifferentWorkload);
    }
    if baseline.workload_version != candidate.workload_version {
        return Err(Incompatibility::DifferentVersion);
    }
    if baseline.operation_unit != candidate.operation_unit {
        return Err(Incompatibility::DifferentUnit);
    }
    if baseline.threads != candidate.threads {
        return Err(Incompatibility::DifferentThreads);
    }
    // Configuration metadata is required: a legacy or incomplete record is
    // never assumed comparable just because both sides lack it.
    let Some(baseline_parameters) = baseline.parameters.as_deref() else {
        return Err(Incompatibility::MissingMetadata);
    };
    let Some(candidate_parameters) = candidate.parameters.as_deref() else {
        return Err(Incompatibility::MissingMetadata);
    };
    if baseline_parameters != candidate_parameters {
        return Err(Incompatibility::DifferentParameters);
    }
    if baseline.adapter_class != candidate.adapter_class {
        return Err(Incompatibility::DifferentAdapterClass);
    }
    if !baseline.throughput.is_finite()
        || !candidate.throughput.is_finite()
        || baseline.throughput < 0.0
        || candidate.throughput < 0.0
    {
        return Err(Incompatibility::MissingThroughput);
    }
    if baseline.throughput == 0.0 {
        return Err(Incompatibility::ZeroBaseline);
    }
    let relative = candidate.throughput / baseline.throughput;
    Ok(RunComparison {
        baseline: baseline.throughput,
        candidate: candidate.throughput,
        relative,
        percent: (relative - 1.0) * 100.0,
    })
}

/// Summary of repeated measurements of the same workload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariabilityStatistics {
    pub samples: usize,
    pub mean: f64,
    pub median: f64,
    pub min: f64,
    pub max: f64,
    /// Sample standard deviation (n-1); zero for a single sample.
    pub stddev: f64,
    /// stddev / mean, zero when the mean is zero.
    pub coefficient_of_variation: f64,
    pub p95: f64,
}

/// Compute variability over finite, non-negative throughput samples.
pub fn variability(samples: &[f64]) -> Option<VariabilityStatistics> {
    let mut values: Vec<f64> = samples
        .iter()
        .copied()
        .filter(|value| value.is_finite() && *value >= 0.0)
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let mean = values.iter().sum::<f64>() / n as f64;
    let median = if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    };
    let variance = if n > 1 {
        values
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / (n - 1) as f64
    } else {
        0.0
    };
    let stddev = variance.sqrt();
    let rank = ((n as f64 * 0.95).ceil() as usize).clamp(1, n);
    Some(VariabilityStatistics {
        samples: n,
        mean,
        median,
        min: values[0],
        max: values[n - 1],
        stddev,
        coefficient_of_variation: if mean > 0.0 { stddev / mean } else { 0.0 },
        p95: values[rank - 1],
    })
}

/// Qualitative repeatability of a set of repeated runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeatability {
    /// Fewer than three usable runs.
    Insufficient,
    /// Coefficient of variation at most 2 %.
    Stable,
    /// At most 5 %.
    Moderate,
    /// At most 15 %.
    Noisy,
    /// More than 15 %.
    Unstable,
}

impl Repeatability {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Insufficient => "insufficient",
            Self::Stable => "stable",
            Self::Moderate => "moderate",
            Self::Noisy => "noisy",
            Self::Unstable => "unstable",
        }
    }
}

/// Repeatability analysis of repeated benchmark runs.
#[derive(Debug, Clone, PartialEq)]
pub struct RepeatabilityReport {
    pub samples: usize,
    pub statistics: Option<VariabilityStatistics>,
    pub assessment: Repeatability,
    /// `(max - min) / median * 100`, when the median is positive.
    pub spread_percent: Option<f64>,
    /// Indices into the input of values outside the robust outlier fence.
    pub outliers: Vec<usize>,
    pub notes: Vec<String>,
}

/// Analyze repeated runs without changing any benchmark limit.
///
/// Outliers use a median ± 3 × 1.4826 × MAD fence when MAD is non-zero,
/// otherwise mean ± 2 standard deviations. Negative and non-finite values are
/// ignored exactly like [`variability`].
pub fn repeatability(values: &[f64]) -> RepeatabilityReport {
    let usable: Vec<(usize, f64)> = values
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, value)| value.is_finite() && *value >= 0.0)
        .collect();
    let numbers: Vec<f64> = usable.iter().map(|(_, value)| *value).collect();
    let statistics = variability(&numbers);
    let mut notes = Vec::new();
    let assessment = match &statistics {
        None => Repeatability::Insufficient,
        Some(stats) if stats.samples < 3 => {
            notes.push("fewer than three usable runs".to_string());
            Repeatability::Insufficient
        }
        Some(stats) => {
            let cv = stats.coefficient_of_variation;
            if cv <= 0.02 {
                Repeatability::Stable
            } else if cv <= 0.05 {
                Repeatability::Moderate
            } else if cv <= 0.15 {
                Repeatability::Noisy
            } else {
                Repeatability::Unstable
            }
        }
    };
    let mut outliers = Vec::new();
    if let Some(stats) = &statistics
        && stats.samples >= 3
    {
        let median = stats.median;
        let mut deviations: Vec<f64> = numbers
            .iter()
            .map(|value| (*value - median).abs())
            .collect();
        deviations.sort_by(f64::total_cmp);
        let mad = {
            let n = deviations.len();
            if n % 2 == 1 {
                deviations[n / 2]
            } else {
                (deviations[n / 2 - 1] + deviations[n / 2]) / 2.0
            }
        };
        for (index, value) in &usable {
            let outlier = if mad > 0.0 {
                (*value - median).abs() > 3.0 * 1.4826 * mad
            } else if stats.stddev > 0.0 {
                (*value - stats.mean).abs() > 2.0 * stats.stddev
            } else {
                false
            };
            if outlier {
                outliers.push(*index);
            }
        }
        if !outliers.is_empty() {
            notes.push(format!(
                "{} run(s) outside the outlier fence",
                outliers.len()
            ));
        }
    }
    let spread_percent = statistics.as_ref().and_then(|stats| {
        (stats.median > 0.0).then(|| (stats.max - stats.min) / stats.median * 100.0)
    });
    RepeatabilityReport {
        samples: usable.len(),
        statistics,
        assessment,
        spread_percent,
        outliers,
        notes,
    }
}

/// Decide the next step of a suite.
///
/// Returns `None` and clears the queue when the suite is cancelled, so a
/// cancelled suite can never start a later workload.
pub fn next_suite_step(
    queue: &mut VecDeque<BenchmarkStep>,
    running: &mut bool,
    cancelled: &AtomicBool,
) -> Option<BenchmarkStep> {
    if !*running {
        return None;
    }
    if cancelled.load(Ordering::Relaxed) {
        queue.clear();
        *running = false;
        return None;
    }
    match queue.pop_front() {
        Some(step) => Some(step),
        None => {
            *running = false;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_and_validation() {
        let templates = BenchmarkSuite::templates();
        assert_eq!(templates.len(), 3);
        for suite in &templates {
            suite.validate().unwrap();
        }
        let empty = BenchmarkSuite {
            name: "x".to_string(),
            steps: Vec::new(),
        };
        assert!(empty.validate().is_err());
        let bad_duration = BenchmarkSuite {
            name: "x".to_string(),
            steps: vec![BenchmarkStep {
                workload: Workload::CpuInteger,
                duration_s: 0,
                threads: 1,
            }],
        };
        assert!(bad_duration.validate().is_err());
        let too_many = BenchmarkSuite {
            name: "x".to_string(),
            steps: vec![
                BenchmarkSuite::step(Workload::CpuInteger, 1);
                BenchmarkSuite::MAX_STEPS + 1
            ],
        };
        assert!(too_many.validate().is_err());
        assert!(BenchmarkSuite::scaling(&[1, 2, 4]).validate().is_ok());
    }

    #[test]
    fn scaling_uses_comparable_runs_only() {
        let analysis = ScalingAnalysis::from_points([
            ScalingPoint {
                threads: 4,
                throughput: 300.0,
            },
            ScalingPoint {
                threads: 1,
                throughput: 100.0,
            },
            ScalingPoint {
                threads: 2,
                throughput: 190.0,
            },
        ]);
        assert_eq!(analysis.baseline().unwrap().threads, 1);
        assert_eq!(analysis.relative(1), Some(1.0));
        assert!((analysis.relative(2).unwrap() - 1.9).abs() < 1e-9);
        assert!((analysis.efficiency(2).unwrap() - 0.95).abs() < 1e-9);
        assert!((analysis.efficiency(4).unwrap() - 0.75).abs() < 1e-9);
        assert_eq!(
            analysis.relative(8),
            None,
            "no interpolation for missing runs"
        );
        assert_eq!(ScalingAnalysis::ideal(4), 4.0);
    }

    #[test]
    fn scaling_rejects_invalid_and_zero_baseline() {
        let analysis = ScalingAnalysis::from_points([
            ScalingPoint {
                threads: 0,
                throughput: 5.0,
            },
            ScalingPoint {
                threads: 2,
                throughput: f64::NAN,
            },
            ScalingPoint {
                threads: 3,
                throughput: -1.0,
            },
        ]);
        assert!(analysis.points.is_empty());
        assert_eq!(analysis.relative(1), None);

        let zero = ScalingAnalysis::from_points([ScalingPoint {
            threads: 1,
            throughput: 0.0,
        }]);
        assert_eq!(zero.relative(1), None, "division by zero is not reported");
    }

    #[test]
    fn comparisons_require_compatible_runs() {
        let baseline = ComparableRun {
            workload: "cpu_integer",
            workload_version: 1,
            operation_unit: "ops".to_string(),
            threads: 1,
            throughput: 100.0,
            parameters: Some("block=4096".to_string()),
            adapter_class: None,
        };
        let faster = ComparableRun {
            throughput: 150.0,
            ..baseline.clone()
        };
        let comparison = compare_runs(&baseline, &faster).unwrap();
        assert_eq!(comparison.relative, 1.5);
        assert_eq!(comparison.percent, 50.0);

        assert_eq!(
            compare_runs(
                &baseline,
                &ComparableRun {
                    workload: "cpu_float",
                    ..baseline.clone()
                }
            ),
            Err(Incompatibility::DifferentWorkload)
        );
        assert_eq!(
            compare_runs(
                &baseline,
                &ComparableRun {
                    workload_version: 2,
                    ..baseline.clone()
                }
            ),
            Err(Incompatibility::DifferentVersion)
        );
        assert_eq!(
            compare_runs(
                &baseline,
                &ComparableRun {
                    operation_unit: "bytes".into(),
                    ..baseline.clone()
                }
            ),
            Err(Incompatibility::DifferentUnit)
        );
        assert_eq!(
            compare_runs(
                &baseline,
                &ComparableRun {
                    threads: 4,
                    ..baseline.clone()
                }
            ),
            Err(Incompatibility::DifferentThreads)
        );
        assert_eq!(
            compare_runs(
                &baseline,
                &ComparableRun {
                    throughput: f64::NAN,
                    ..baseline.clone()
                }
            ),
            Err(Incompatibility::MissingThroughput)
        );
        let zero = ComparableRun {
            throughput: 0.0,
            ..baseline.clone()
        };
        assert_eq!(
            compare_runs(&zero, &baseline),
            Err(Incompatibility::ZeroBaseline)
        );
        // A negative baseline is invalid metadata, not a real zero or a
        // comparable measurement.
        let negative = ComparableRun {
            throughput: -1.0,
            ..baseline.clone()
        };
        assert_eq!(
            compare_runs(&negative, &baseline),
            Err(Incompatibility::MissingThroughput)
        );
    }

    #[test]
    fn repeatability_distinguishes_stable_noisy_and_insufficient() {
        let stable = repeatability(&[100.0, 100.2, 99.8, 100.1]);
        assert_eq!(stable.assessment, Repeatability::Stable);
        assert!(stable.outliers.is_empty());
        assert!(stable.spread_percent.unwrap() < 1.0);

        let noisy = repeatability(&[100.0, 112.0, 88.0, 105.0, 95.0]);
        assert!(matches!(
            noisy.assessment,
            Repeatability::Noisy | Repeatability::Unstable
        ));

        let insufficient = repeatability(&[100.0]);
        assert_eq!(insufficient.assessment, Repeatability::Insufficient);
        assert!(insufficient.statistics.is_some());
        assert!(insufficient.notes.iter().any(|note| note.contains("three")));

        let none = repeatability(&[f64::NAN, -1.0]);
        assert_eq!(none.assessment, Repeatability::Insufficient);
        assert!(none.statistics.is_none());
    }

    #[test]
    fn repeatability_flags_outliers_by_index() {
        let report = repeatability(&[100.0, 101.0, 99.0, 100.5, 150.0]);
        assert_eq!(report.assessment, Repeatability::Unstable);
        assert_eq!(report.outliers, vec![4]);
        assert!(report.notes.iter().any(|note| note.contains("outlier")));
    }

    #[test]
    fn variability_reports_spread_and_robust_statistics() {
        let stable = variability(&[10.0, 10.0, 10.0]).unwrap();
        assert_eq!(stable.samples, 3);
        assert_eq!(stable.mean, 10.0);
        assert_eq!(stable.stddev, 0.0);
        assert_eq!(stable.coefficient_of_variation, 0.0);

        let varied = variability(&[12.0, 8.0, 10.0]).unwrap();
        assert_eq!(varied.samples, 3);
        assert_eq!(varied.mean, 10.0);
        assert_eq!(varied.median, 10.0);
        assert_eq!(varied.min, 8.0);
        assert_eq!(varied.max, 12.0);
        assert!((varied.stddev - 2.0).abs() < 1e-9);
        assert!((varied.coefficient_of_variation - 0.2).abs() < 1e-9);
        assert_eq!(varied.p95, 12.0);

        let even = variability(&[2.0, 4.0]).unwrap();
        assert_eq!(even.median, 3.0);
        assert!(even.stddev > 0.0);

        let single = variability(&[7.0]).unwrap();
        assert_eq!(single.stddev, 0.0);
        assert_eq!(single.p95, 7.0);

        assert!(variability(&[]).is_none());
        assert!(variability(&[f64::NAN, -1.0, f64::INFINITY]).is_none());
        let filtered = variability(&[5.0, f64::NAN, -2.0, 7.0]).unwrap();
        assert_eq!(
            filtered.samples, 2,
            "invalid values are excluded, not clamped"
        );
    }

    #[test]
    fn repeated_suites_are_bounded() {
        let suite = BenchmarkSuite::quick_cpu();
        let repeated = suite.repeated(2);
        assert_eq!(repeated.steps.len(), suite.steps.len() * 2);
        assert!(repeated.validate().is_ok());
        assert!(repeated.name.contains("x2"));
        let capped = suite.repeated(99);
        assert!(capped.steps.len() <= BenchmarkSuite::MAX_STEPS);
        assert!(capped.validate().is_ok());
    }

    #[test]
    fn cancellation_preempts_all_later_steps() {
        let queue_steps = BenchmarkSuite::quick_cpu().steps;
        let mut queue: VecDeque<BenchmarkStep> = queue_steps.clone().into();
        let mut running = true;
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            next_suite_step(&mut queue, &mut running, &cancelled),
            Some(queue_steps[0].clone())
        );
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(next_suite_step(&mut queue, &mut running, &cancelled), None);
        assert!(!running);
        assert!(
            queue.is_empty(),
            "a cancelled suite must not retain later workloads"
        );
        // Even after clearing the flag, nothing starts.
        cancelled.store(false, Ordering::Relaxed);
        assert_eq!(next_suite_step(&mut queue, &mut running, &cancelled), None);
    }

    #[test]
    fn queue_completion_stops_the_suite() {
        let mut queue: VecDeque<BenchmarkStep> =
            vec![BenchmarkSuite::step(Workload::CpuInteger, 1)].into();
        let mut running = true;
        let cancelled = AtomicBool::new(false);
        assert!(next_suite_step(&mut queue, &mut running, &cancelled).is_some());
        assert!(next_suite_step(&mut queue, &mut running, &cancelled).is_none());
        assert!(!running);
    }

    #[test]
    fn not_running_never_yields_a_step() {
        let mut queue: VecDeque<BenchmarkStep> = BenchmarkSuite::quick_cpu().steps.into();
        let mut running = false;
        let cancelled = AtomicBool::new(false);
        assert!(next_suite_step(&mut queue, &mut running, &cancelled).is_none());
        assert_eq!(queue.len(), 4, "the queue is untouched when not running");
    }
}
