//! Energy/performance efficiency analysis and idle baselines.
//!
//! Every result states its missing prerequisites. A number is only produced
//! when operations, energy and duration describe the same window.

use serde::{Deserialize, Serialize};

use crate::energy::PowerSample;

pub const MIN_IDLE_SAMPLES: usize = 10;
/// Coefficient of variation above which an idle baseline is variable.
pub const IDLE_VARIABLE_CV: f64 = 0.10;

/// Efficiency of one compatible workload window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EfficiencyReport {
    pub performance_per_watt: Option<f64>,
    pub joules_per_operation: Option<f64>,
    pub operations_per_joule: Option<f64>,
    pub average_power_watts: Option<f64>,
    pub throughput_ops_per_sec: Option<f64>,
    pub missing: Vec<String>,
    pub limitations: Vec<String>,
}

/// Compute efficiency from operations, measured energy and window duration.
pub fn efficiency(
    operations: Option<u64>,
    energy_joules: Option<f64>,
    duration_ms: Option<u64>,
) -> EfficiencyReport {
    let mut missing = Vec::new();
    let operations = operations.filter(|value| *value > 0);
    if operations.is_none() {
        missing.push("operations".to_string());
    }
    let energy = energy_joules.filter(|value| value.is_finite() && *value > 0.0);
    if energy.is_none() {
        missing.push("energy".to_string());
    }
    let seconds = duration_ms
        .filter(|value| *value > 0)
        .map(|value| value as f64 / 1_000.0);
    if seconds.is_none() {
        missing.push("duration".to_string());
    }
    let average_power_watts = energy
        .zip(seconds)
        .map(|(energy, seconds)| energy / seconds);
    let throughput_ops_per_sec = operations
        .zip(seconds)
        .map(|(operations, seconds)| operations as f64 / seconds);
    let performance_per_watt = throughput_ops_per_sec
        .zip(average_power_watts)
        .filter(|(_, power)| *power > 0.0)
        .map(|(throughput, power)| throughput / power);
    let joules_per_operation = energy
        .zip(operations)
        .map(|(energy, operations)| energy / operations as f64);
    let operations_per_joule = joules_per_operation
        .filter(|value| *value > 0.0)
        .map(|value| 1.0 / value);
    EfficiencyReport {
        performance_per_watt,
        joules_per_operation,
        operations_per_joule,
        average_power_watts,
        throughput_ops_per_sec,
        missing,
        limitations: vec![
            "Energy and operations must cover the same window".to_string(),
            "Efficiency is only comparable for the same workload and configuration".to_string(),
            "A derived ratio is not independent proof of the energy measurement".to_string(),
        ],
    }
}

/// Qualitative idle baseline state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleAssessment {
    Insufficient,
    Stable,
    Variable,
}

impl IdleAssessment {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Insufficient => "insufficient",
            Self::Stable => "stable",
            Self::Variable => "variable",
        }
    }
}

/// Low-activity power baseline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdleBaseline {
    pub samples: usize,
    pub valid: usize,
    pub median_power_watts: Option<f64>,
    pub mad_watts: Option<f64>,
    pub variability_percent: Option<f64>,
    pub duration_ms: u64,
    pub assessment: IdleAssessment,
    pub limitations: Vec<String>,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    Some(if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    })
}

/// Baseline for an explicitly low-activity window.
///
/// This is not absolute system inactivity: background work may continue.
pub fn idle_baseline(samples: &[PowerSample], max_gap_ms: u64) -> IdleBaseline {
    let powers: Vec<f64> = samples
        .iter()
        .filter_map(|sample| sample.watts)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .collect();
    let median_power = median(powers.clone());
    let mad = median_power.map(|center| {
        median(powers.iter().map(|value| (value - center).abs()).collect()).unwrap_or(0.0)
    });
    let mean = if powers.is_empty() {
        0.0
    } else {
        powers.iter().sum::<f64>() / powers.len() as f64
    };
    let variability_percent = (powers.len() > 1 && mean > 0.0).then(|| {
        let variance = powers
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / (powers.len() - 1) as f64;
        variance.sqrt() / mean * 100.0
    });
    let duration_ms = match (samples.first(), samples.last()) {
        (Some(first), Some(last)) => {
            let mut used = 0u64;
            for pair in samples.windows(2) {
                let gap = pair[1].at_ms.saturating_sub(pair[0].at_ms);
                if gap <= max_gap_ms {
                    used += gap;
                }
            }
            let _ = (first, last);
            used
        }
        _ => 0,
    };
    let assessment = if powers.len() < MIN_IDLE_SAMPLES {
        IdleAssessment::Insufficient
    } else if variability_percent.is_some_and(|value| value <= IDLE_VARIABLE_CV * 100.0) {
        IdleAssessment::Stable
    } else {
        IdleAssessment::Variable
    };
    let mut limitations = vec![
        "Low activity is not absolute system inactivity".to_string(),
        "Background services and other users can change the baseline".to_string(),
        "Power-source changes alter idle consumption".to_string(),
    ];
    if powers.len() < MIN_IDLE_SAMPLES {
        limitations.push("Too few idle power samples".to_string());
    }
    if duration_ms < 60_000 {
        limitations.push("Idle window shorter than one minute".to_string());
    }
    IdleBaseline {
        samples: samples.len(),
        valid: powers.len(),
        median_power_watts: median_power,
        mad_watts: mad,
        variability_percent,
        duration_ms,
        assessment,
        limitations,
    }
}

/// Side-by-side efficiency difference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EfficiencyComparison {
    /// Both reports have all prerequisites.
    pub compatible: bool,
    pub performance_per_watt_delta: Option<f64>,
    pub performance_per_watt_percent: Option<f64>,
    pub joules_per_operation_delta: Option<f64>,
    pub joules_per_operation_percent: Option<f64>,
    pub missing: Vec<String>,
    pub limitations: Vec<String>,
}

/// Compare two efficiency windows of the same workload.
///
/// A delta is only produced when both sides have the corresponding value. The
/// result never claims that a difference is statistically significant.
pub fn compare_efficiency(
    baseline: &EfficiencyReport,
    candidate: &EfficiencyReport,
) -> EfficiencyComparison {
    let mut missing: Vec<String> = baseline
        .missing
        .iter()
        .chain(candidate.missing.iter())
        .cloned()
        .collect();
    missing.sort();
    missing.dedup();
    let relative = |baseline: Option<f64>, candidate: Option<f64>| match (baseline, candidate) {
        (Some(baseline), Some(candidate)) if baseline != 0.0 => {
            Some((candidate - baseline) / baseline * 100.0)
        }
        _ => None,
    };
    let performance_per_watt_delta = baseline
        .performance_per_watt
        .zip(candidate.performance_per_watt)
        .map(|(baseline, candidate)| candidate - baseline);
    let joules_per_operation_delta = baseline
        .joules_per_operation
        .zip(candidate.joules_per_operation)
        .map(|(baseline, candidate)| candidate - baseline);
    EfficiencyComparison {
        compatible: missing.is_empty(),
        performance_per_watt_delta,
        performance_per_watt_percent: relative(
            baseline.performance_per_watt,
            candidate.performance_per_watt,
        ),
        joules_per_operation_delta,
        joules_per_operation_percent: relative(
            baseline.joules_per_operation,
            candidate.joules_per_operation,
        ),
        missing,
        limitations: vec![
            "Only the same workload and configuration are comparable".to_string(),
            "A difference is not a statistically significant change".to_string(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn efficiency_is_computed_only_from_complete_windows() {
        let report = efficiency(Some(1_000), Some(10.0), Some(2_000));
        assert!((report.average_power_watts.unwrap() - 5.0).abs() < 1e-9);
        assert!((report.throughput_ops_per_sec.unwrap() - 500.0).abs() < 1e-9);
        assert!((report.performance_per_watt.unwrap() - 100.0).abs() < 1e-9);
        assert!((report.joules_per_operation.unwrap() - 0.01).abs() < 1e-12);
        assert!((report.operations_per_joule.unwrap() - 100.0).abs() < 1e-9);
        assert!(report.missing.is_empty());

        let incomplete = efficiency(None, Some(10.0), None);
        assert_eq!(
            incomplete.missing,
            vec!["operations".to_string(), "duration".to_string()]
        );
        assert!(incomplete.performance_per_watt.is_none());
        assert!(incomplete.joules_per_operation.is_none());

        let invalid = efficiency(Some(0), Some(0.0), Some(0));
        assert_eq!(invalid.missing.len(), 3);
        assert!(invalid.average_power_watts.is_none());
        assert!(invalid.throughput_ops_per_sec.is_none());
    }

    #[test]
    fn idle_baseline_distinguishes_stable_variable_and_sparse() {
        let stable_samples: Vec<PowerSample> = (0..60)
            .map(|index| PowerSample {
                at_ms: index * 1_000,
                watts: Some(10.0 + (index % 2) as f64 * 0.1),
            })
            .collect();
        let stable = idle_baseline(&stable_samples, 5_000);
        assert_eq!(stable.assessment, IdleAssessment::Stable);
        assert!((stable.median_power_watts.unwrap() - 10.0).abs() < 0.2);
        assert_eq!(stable.duration_ms, 59_000);
        assert!(
            stable
                .limitations
                .iter()
                .any(|line| line.contains("not absolute"))
        );

        let variable_samples: Vec<PowerSample> = (0..60)
            .map(|index| PowerSample {
                at_ms: index * 1_000,
                watts: Some(5.0 + (index % 10) as f64 * 3.0),
            })
            .collect();
        assert_eq!(
            idle_baseline(&variable_samples, 5_000).assessment,
            IdleAssessment::Variable
        );

        let sparse = idle_baseline(
            &[PowerSample {
                at_ms: 0,
                watts: Some(1.0),
            }],
            5_000,
        );
        assert_eq!(sparse.assessment, IdleAssessment::Insufficient);
    }

    #[test]
    fn efficiency_comparison_reports_deltas_only_when_complete() {
        let baseline = efficiency(Some(1_000), Some(10.0), Some(2_000));
        let candidate = efficiency(Some(1_000), Some(8.0), Some(2_000));
        let comparison = compare_efficiency(&baseline, &candidate);
        assert!(comparison.compatible);
        assert!((comparison.performance_per_watt_delta.unwrap() - 25.0).abs() < 1e-9);
        assert!((comparison.performance_per_watt_percent.unwrap() - 25.0).abs() < 1e-9);
        assert!(comparison.joules_per_operation_delta.unwrap() < 0.0);

        let incomplete = efficiency(Some(1_000), None, Some(2_000));
        let comparison = compare_efficiency(&baseline, &incomplete);
        assert!(!comparison.compatible);
        assert!(comparison.performance_per_watt_delta.is_none());
        assert_eq!(comparison.missing, vec!["energy".to_string()]);
        assert!(
            comparison
                .limitations
                .iter()
                .any(|line| line.contains("not a statistically"))
        );
    }
}
