//! Versioned numerical energy/thermal evaluation dataset.
//!
//! Every expected value is an independent analytic reference, not a value
//! produced by the implementation under test. Results are synthetic: they
//! measure numerical correctness, never physical sensor accuracy.

use crate::energy::MeasurementDomain;
use crate::energy::{
    AggregationVerdict, CounterOutcome, PowerSample, aggregation_verdict, counter_delta,
    integrate_power,
};
use crate::profile::WorkloadContext;
use crate::thermal::{ThermalPhase, ThermalSample, thermal_trend};

pub const DATASET_VERSION: u32 = 1;

/// One evaluated case.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseResult {
    pub id: &'static str,
    pub category: &'static str,
    pub expected: String,
    pub actual: String,
    pub absolute_error: Option<f64>,
    pub relative_error: Option<f64>,
    pub passed: bool,
}

/// Aggregate numerical evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluationReport {
    pub dataset_version: u32,
    pub cases: Vec<CaseResult>,
    pub passed: usize,
    pub failed: usize,
    pub max_absolute_error: Option<f64>,
    pub max_relative_error: Option<f64>,
}

impl EvaluationReport {
    pub fn is_success(&self) -> bool {
        self.failed == 0 && !self.cases.is_empty()
    }
}

fn numeric_case(
    id: &'static str,
    category: &'static str,
    expected: f64,
    actual: f64,
    tolerance: f64,
) -> CaseResult {
    let absolute_error = (actual - expected).abs();
    let relative_error = if expected == 0.0 {
        absolute_error
    } else {
        absolute_error / expected.abs()
    };
    CaseResult {
        id,
        category,
        expected: format!("{expected:.12}"),
        actual: format!("{actual:.12}"),
        absolute_error: Some(absolute_error),
        relative_error: Some(relative_error),
        passed: absolute_error <= tolerance,
    }
}

fn state_case(
    id: &'static str,
    category: &'static str,
    expected: &str,
    actual: &str,
    passed: bool,
) -> CaseResult {
    CaseResult {
        id,
        category,
        expected: expected.to_string(),
        actual: actual.to_string(),
        absolute_error: None,
        relative_error: None,
        passed,
    }
}

fn power_samples(values: &[(u64, f64)]) -> Vec<PowerSample> {
    values
        .iter()
        .map(|(at_ms, watts)| PowerSample {
            at_ms: *at_ms,
            watts: Some(*watts),
        })
        .collect()
}

fn thermal(values: &[f64]) -> Vec<ThermalSample> {
    values
        .iter()
        .enumerate()
        .map(|(index, value)| ThermalSample {
            at_ms: index as u64 * 10_000,
            celsius: Some(*value),
            workload: WorkloadContext::CpuHeavy,
        })
        .collect()
}

/// Run the built-in dataset. Deterministic and bounded.
pub fn evaluate_dataset() -> EvaluationReport {
    let mut cases = Vec::new();

    // 1. Constant 10 W for 60 s = 600 J.
    let constant: Vec<PowerSample> = (0..=60)
        .map(|second| PowerSample {
            at_ms: second * 1_000,
            watts: Some(10.0),
        })
        .collect();
    cases.push(numeric_case(
        "constant_power_energy",
        "integration",
        600.0,
        integrate_power(&constant, 2_000).energy_joules.unwrap(),
        1e-9,
    ));

    // 2. Linear ramp 0 -> 10 W over 10 s: triangle area = 50 J.
    let ramp: Vec<PowerSample> = (0..=10)
        .map(|second| PowerSample {
            at_ms: second * 1_000,
            watts: Some(second as f64),
        })
        .collect();
    cases.push(numeric_case(
        "linear_ramp_energy",
        "integration",
        50.0,
        integrate_power(&ramp, 2_000).energy_joules.unwrap(),
        1e-9,
    ));

    // 3. Irregular sampling, hand-computed trapezoids:
    //    4 W * 0.5 s + (4+8)/2 W * 1 s + 8 W * 0.5 s = 12 J.
    let irregular = power_samples(&[(0, 4.0), (500, 4.0), (1_500, 8.0), (2_000, 8.0)]);
    cases.push(numeric_case(
        "irregular_sampling_energy",
        "integration",
        12.0,
        integrate_power(&irregular, 5_000).energy_joules.unwrap(),
        1e-9,
    ));

    // 4. An unobserved 99 s gap is excluded: only the two 1 s intervals count.
    let gapped = power_samples(&[(0, 10.0), (1_000, 10.0), (100_000, 10.0), (101_000, 10.0)]);
    let gapped_result = integrate_power(&gapped, 5_000);
    cases.push(numeric_case(
        "gap_excluded_energy",
        "integration",
        20.0,
        gapped_result.energy_joules.unwrap(),
        1e-9,
    ));
    cases.push(state_case(
        "gap_is_counted",
        "coverage",
        "gaps=1 covered_ms=2000",
        &format!(
            "gaps={} covered_ms={}",
            gapped_result.gaps, gapped_result.covered_ms
        ),
        gapped_result.gaps == 1 && gapped_result.covered_ms == 2_000,
    ));

    // 5. Documented counter wrap near the maximum.
    cases.push(state_case(
        "counter_wrap",
        "counter",
        "wrapped 15 J",
        &format!("{:?}", counter_delta(Some(990.0), Some(5.0), Some(1_000.0))),
        counter_delta(Some(990.0), Some(5.0), Some(1_000.0))
            == CounterOutcome::Wrapped { joules: 15.0 },
    ));

    // 6. The same decrease far from the maximum is an ambiguous reset.
    cases.push(state_case(
        "counter_reset_ambiguous",
        "counter",
        "reset ambiguous",
        &format!("{:?}", counter_delta(Some(500.0), Some(5.0), Some(1_000.0))),
        counter_delta(Some(500.0), Some(5.0), Some(1_000.0))
            == CounterOutcome::Reset { ambiguous: true },
    ));

    // 7. Package and subdomain overlap.
    let overlapping = aggregation_verdict(&[
        MeasurementDomain::cpu_package(),
        MeasurementDomain::cpu_subdomain("core"),
    ]);
    cases.push(state_case(
        "overlapping_domains_refused",
        "aggregation",
        "overlapping",
        &format!("{overlapping:?}"),
        matches!(overlapping, AggregationVerdict::Overlapping { .. }),
    ));

    // 8. CPU package + GPU are separable but only a partial total.
    let separable = aggregation_verdict(&[
        MeasurementDomain::cpu_package(),
        MeasurementDomain::gpu("0000:01:00.0"),
    ]);
    cases.push(state_case(
        "separable_domains_allowed",
        "aggregation",
        "allowed_partial",
        &format!("{separable:?}"),
        separable == AggregationVerdict::AllowedPartial,
    ));

    // 9-11. Thermal phases from the robust slope.
    let heating = thermal_trend(&thermal(&[50.0, 52.0, 54.0, 56.0, 58.0]), 60_000);
    cases.push(state_case(
        "thermal_heating",
        "thermal",
        "heating",
        heating.phase.slug(),
        heating.phase == ThermalPhase::Heating && heating.sustained,
    ));
    let cooling = thermal_trend(&thermal(&[60.0, 58.0, 56.0, 54.0, 52.0]), 60_000);
    cases.push(state_case(
        "thermal_cooling",
        "thermal",
        "cooling",
        cooling.phase.slug(),
        cooling.phase == ThermalPhase::Cooling,
    ));
    let insufficient = thermal_trend(&thermal(&[50.0, 51.0]), 60_000);
    cases.push(state_case(
        "thermal_insufficient",
        "thermal",
        "insufficient",
        insufficient.phase.slug(),
        insufficient.phase == ThermalPhase::Insufficient,
    ));

    let passed = cases.iter().filter(|case| case.passed).count();
    let failed = cases.len() - passed;
    let max_absolute_error = cases
        .iter()
        .filter_map(|case| case.absolute_error)
        .fold(None, |max: Option<f64>, value| {
            Some(max.map_or(value, |max| max.max(value)))
        });
    let max_relative_error = cases
        .iter()
        .filter_map(|case| case.relative_error)
        .fold(None, |max: Option<f64>, value| {
            Some(max.map_or(value, |max| max.max(value)))
        });
    EvaluationReport {
        dataset_version: DATASET_VERSION,
        cases,
        passed,
        failed,
        max_absolute_error,
        max_relative_error,
    }
}

/// Deterministic plain-text rendering.
pub fn render_text(report: &EvaluationReport) -> String {
    let mut text = format!(
        "Energy/thermal numerical evaluation (dataset v{}, {} cases, {} passed, {} failed, max abs error {:?})\n",
        report.dataset_version,
        report.cases.len(),
        report.passed,
        report.failed,
        report.max_absolute_error
    );
    for case in &report.cases {
        text.push_str(&format!(
            "  {:<32} {:<12} {} expected={} actual={}\n",
            case.id,
            case.category,
            if case.passed { "PASS" } else { "FAIL" },
            case.expected,
            case.actual
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_reference_dataset_passes_within_tolerance() {
        let report = evaluate_dataset();
        println!("{}", render_text(&report));
        assert_eq!(report.dataset_version, DATASET_VERSION);
        assert!(report.cases.len() >= 11);
        assert_eq!(report.failed, 0, "{}", render_text(&report));
        assert!(report.is_success());
        assert!(report.max_absolute_error.unwrap() < 1e-9);
        assert!(report.max_relative_error.unwrap() < 1e-9);
    }

    #[test]
    fn a_wrong_expectation_is_detected() {
        let case = numeric_case("deliberately_wrong", "integration", 10.0, 11.0, 1e-9);
        assert!(!case.passed);
        assert_eq!(case.absolute_error, Some(1.0));
        assert_eq!(case.relative_error, Some(0.1));
    }

    #[test]
    fn dataset_is_deterministic() {
        assert_eq!(evaluate_dataset(), evaluate_dataset());
    }
}
