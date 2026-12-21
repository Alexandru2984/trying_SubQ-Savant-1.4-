//! Energy and thermal diagnostic rules over measured windows.
//!
//! Rules reuse the explainable evidence types from [`crate::diagnosis`] and
//! abstain when their prerequisites are missing. They never diagnose component
//! failure from isolated power or temperature observations.

use crate::diagnosis::{
    Abstention, CandidateExplanation, ConfidenceRationale, DiagnosticReport, EvidenceDiagnosis,
    EvidenceItem, EvidencePolarity,
};
use crate::diagnostics::{DiagnosticCategory, DiagnosticSeverity};
use crate::energy::MeasurementDomain;
use crate::energy_profile::{BatteryCapacityHistory, EnergyDomainProfile};
use crate::model::availability::Availability;
use crate::profile::ConfidenceLevel;
use crate::thermal::RecoveryWindow;

pub const ENERGY_ENGINE_VERSION: u32 = 1;
pub const POWER_RULE: &str = "energy.sustained_power_change.v1";
pub const BATTERY_RULE: &str = "battery.capacity_change.v1";
pub const RECOVERY_RULE: &str = "thermal.recovery_regression.v1";
pub const POWER_RATIO: f64 = 1.25;
pub const CAPACITY_CHANGE_PERCENT: f64 = -10.0;
pub const RECOVERY_RATIO: f64 = 1.5;
pub const MIN_COVERAGE_PERCENT: f64 = 50.0;

fn item(
    reference: impl Into<String>,
    observed: Option<String>,
    polarity: EvidencePolarity,
    note: impl Into<String>,
) -> EvidenceItem {
    EvidenceItem {
        reference: reference.into(),
        source: "energy analysis".to_string(),
        observed,
        polarity,
        availability: if observed_is_missing(polarity) {
            Availability::NotSampled
        } else {
            Availability::Available
        },
        note: note.into(),
    }
}

fn observed_is_missing(polarity: EvidencePolarity) -> bool {
    polarity == EvidencePolarity::Missing
}

fn abstain(rule: &str, reference: &str, note: &str) -> Abstention {
    Abstention {
        rule_id: rule.to_string(),
        rule_version: ENERGY_ENGINE_VERSION,
        missing: vec![item(reference, None, EvidencePolarity::Missing, note)],
        rationale: "A prerequisite for this rule is missing".to_string(),
    }
}

/// Evaluate all energy/thermal rules. Deterministic and bounded by the inputs.
pub fn evaluate(
    baseline: Option<&EnergyDomainProfile>,
    current: Option<&EnergyDomainProfile>,
    battery: Option<&BatteryCapacityHistory>,
    recoveries: &[RecoveryWindow],
) -> DiagnosticReport {
    let mut findings = Vec::new();
    let mut abstentions = Vec::new();

    // --- sustained power change
    match (baseline, current) {
        (Some(baseline), Some(current)) if baseline.domain == current.domain => {
            match (baseline.average_power_watts, current.average_power_watts) {
                (Some(baseline_w), Some(current_w))
                    if baseline.coverage_percent >= MIN_COVERAGE_PERCENT
                        && current.coverage_percent >= MIN_COVERAGE_PERCENT
                        && baseline_w > 0.0 =>
                {
                    let ratio = current_w / baseline_w;
                    if ratio >= POWER_RATIO {
                        findings.push(EvidenceDiagnosis {
                            rule_id: POWER_RULE.to_string(),
                            rule_version: ENERGY_ENGINE_VERSION,
                            component: domain_label(&current.domain),
                            interval_start_ms: 0,
                            interval_end_ms: 0,
                            category: DiagnosticCategory::Power,
                            severity: DiagnosticSeverity::Warning,
                            supporting: vec![
                                item("baseline average power", Some(format!("{baseline_w:.3} W")), EvidencePolarity::Supporting, "previous domain profile"),
                                item("current average power", Some(format!("{current_w:.3} W ({ratio:.2}x)")), EvidencePolarity::Supporting, "current domain profile"),
                            ],
                            contradicting: Vec::new(),
                            missing: Vec::new(),
                            candidate: CandidateExplanation {
                                summary: format!("Observed average power increased {:.1}% in the same measurement domain", (ratio - 1.0) * 100.0),
                                alternatives: vec![
                                    "Higher workload intensity".to_string(),
                                    "Different background activity".to_string(),
                                    "Power-source or charging change".to_string(),
                                    "Different measurement source".to_string(),
                                ],
                                confirmed: false,
                            },
                            confidence: ConfidenceRationale { level: ConfidenceLevel::Medium, reasons: vec!["statistical_only".into(), "power_is_not_a_defect".into()] },
                            limitations: vec![
                                "Workload is not controlled between the two windows".to_string(),
                                "Increased power is not evidence of a hardware defect".to_string(),
                            ],
                            suggested_observations: vec![
                                "Compare the same workload with utilization and temperature".to_string(),
                                "Check whether external power or charging changed".to_string(),
                            ],
                        });
                    }
                }
                _ => abstentions.push(abstain(
                    POWER_RULE,
                    "power.average",
                    "average power or coverage is unavailable",
                )),
            }
        }
        (Some(_), Some(_)) => abstentions.push(abstain(
            POWER_RULE,
            "measurement.domain",
            "the two profiles describe different domains",
        )),
        _ => abstentions.push(abstain(
            POWER_RULE,
            "profile:power",
            "no baseline/current power profile pair",
        )),
    }

    // --- battery capacity change
    match battery {
        Some(history) if history.points.len() >= 2 => match history.observed_change_percent {
            Some(change) if change <= CAPACITY_CHANGE_PERCENT => findings.push(EvidenceDiagnosis {
                rule_id: BATTERY_RULE.to_string(),
                rule_version: ENERGY_ENGINE_VERSION,
                component: "battery".to_string(),
                interval_start_ms: history.points.first().map(|point| point.at_ms).unwrap_or(0),
                interval_end_ms: history.points.last().map(|point| point.at_ms).unwrap_or(0),
                category: DiagnosticCategory::Power,
                severity: DiagnosticSeverity::Warning,
                supporting: vec![
                    item(
                        "earliest full-charge energy",
                        history
                            .earliest_full_wh
                            .map(|value| format!("{value:.3} Wh")),
                        EvidencePolarity::Supporting,
                        "firmware-reported",
                    ),
                    item(
                        "latest full-charge energy",
                        history.latest_full_wh.map(|value| format!("{value:.3} Wh")),
                        EvidencePolarity::Supporting,
                        "firmware-reported",
                    ),
                ],
                contradicting: Vec::new(),
                missing: Vec::new(),
                candidate: CandidateExplanation {
                    summary: format!("Reported battery full-charge capacity changed {change:.1}%"),
                    alternatives: vec![
                        "Firmware reporting change".to_string(),
                        "Charge state or temperature at observation".to_string(),
                        "Different measurement source".to_string(),
                    ],
                    confirmed: false,
                },
                confidence: ConfidenceRationale {
                    level: ConfidenceLevel::Low,
                    reasons: vec![
                        "firmware_reported".into(),
                        "not_independently_measured".into(),
                    ],
                },
                limitations: history.limitations.clone(),
                suggested_observations: vec![
                    "Repeat the observation at a similar charge level and temperature".to_string(),
                    "Record a longer capacity history".to_string(),
                ],
            }),
            Some(_) => {}
            None => abstentions.push(abstain(
                BATTERY_RULE,
                "battery.full_charge_energy",
                "two full-charge observations are required",
            )),
        },
        _ => abstentions.push(abstain(
            BATTERY_RULE,
            "battery.capacity_history",
            "fewer than two capacity observations",
        )),
    }

    // --- thermal recovery regression
    if recoveries.len() < 3 {
        abstentions.push(abstain(
            RECOVERY_RULE,
            "thermal.recovery_windows",
            "at least three recovery windows are required",
        ));
    } else {
        let latest = recoveries.last().expect("len >= 3");
        let mut durations: Vec<f64> = recoveries[..recoveries.len() - 1]
            .iter()
            .map(|window| window.duration_ms as f64)
            .collect();
        durations.sort_by(f64::total_cmp);
        let median = durations[durations.len() / 2];
        if median > 0.0 && latest.duration_ms as f64 >= median * RECOVERY_RATIO {
            findings.push(EvidenceDiagnosis {
                rule_id: RECOVERY_RULE.to_string(),
                rule_version: ENERGY_ENGINE_VERSION,
                component: "thermal".to_string(),
                interval_start_ms: latest.start_ms,
                interval_end_ms: latest.end_ms,
                category: DiagnosticCategory::Thermal,
                severity: DiagnosticSeverity::Info,
                supporting: vec![
                    item(
                        "previous recovery median",
                        Some(format!("{median:.0} ms")),
                        EvidencePolarity::Supporting,
                        "earlier observed windows",
                    ),
                    item(
                        "latest recovery",
                        Some(format!("{} ms", latest.duration_ms)),
                        EvidencePolarity::Supporting,
                        "latest observed window",
                    ),
                ],
                contradicting: Vec::new(),
                missing: vec![
                    item(
                        "ambient temperature",
                        None,
                        EvidencePolarity::Missing,
                        "not measured",
                    ),
                    item(
                        "fan speed",
                        None,
                        EvidencePolarity::Missing,
                        "may be unavailable",
                    ),
                ],
                candidate: CandidateExplanation {
                    summary: "Observed thermal recovery duration increased".to_string(),
                    alternatives: vec![
                        "Higher ambient temperature".to_string(),
                        "Different workload before the recovery".to_string(),
                        "Cooling or airflow change".to_string(),
                        "Different measurement coverage".to_string(),
                    ],
                    confirmed: false,
                },
                confidence: ConfidenceRationale {
                    level: ConfidenceLevel::Low,
                    reasons: vec!["statistical_only".into(), "ambient_unknown".into()],
                },
                limitations: latest.limitations.clone(),
                suggested_observations: vec![
                    "Repeat comparable workload/recovery windows".to_string(),
                    "Inspect cooling-device state read-only".to_string(),
                ],
            });
        }
    }

    DiagnosticReport {
        engine_version: ENERGY_ENGINE_VERSION,
        evaluated_rules: 3,
        findings,
        abstentions,
    }
}

fn domain_label(domain: &MeasurementDomain) -> String {
    domain.slug()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::energy_profile::BatteryCapacityPoint;

    fn domain_profile(power: Option<f64>, coverage: f64) -> EnergyDomainProfile {
        EnergyDomainProfile {
            domain: MeasurementDomain::cpu_package(),
            power_samples: 10,
            valid_power_samples: 10,
            coverage_percent: coverage,
            integrated_energy_joules: power.map(|value| value * 60.0),
            average_power_watts: power,
            peak_power_watts: power,
            sources: vec!["test".into()],
            qualities: vec![crate::energy::MeasurementQuality::DirectlyObserved],
            limitations: Vec::new(),
        }
    }

    fn recovery(at: u64, duration: u64, settled: bool) -> RecoveryWindow {
        RecoveryWindow {
            start_ms: at,
            end_ms: at + duration,
            peak_c: 80.0,
            end_c: 70.0,
            drop_c: 10.0,
            duration_ms: duration,
            samples: 5,
            settled,
            limitations: vec!["Ambient temperature is not measured".into()],
        }
    }

    #[test]
    fn power_rule_finds_a_sustained_increase_and_abstains_without_data() {
        let baseline = domain_profile(Some(10.0), 100.0);
        let current = domain_profile(Some(20.0), 100.0);
        let report = evaluate(Some(&baseline), Some(&current), None, &[]);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == POWER_RULE)
            .unwrap();
        assert_eq!(finding.category, DiagnosticCategory::Power);
        assert!(!finding.candidate.confirmed);
        assert!(finding.supporting.len() >= 2);

        let low_coverage = domain_profile(Some(20.0), 10.0);
        let report = evaluate(Some(&baseline), Some(&low_coverage), None, &[]);
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != POWER_RULE)
        );
        assert!(
            report
                .abstentions
                .iter()
                .any(|abstention| abstention.rule_id == POWER_RULE)
        );

        let report = evaluate(None, None, None, &[]);
        assert!(
            report
                .abstentions
                .iter()
                .any(|abstention| abstention.rule_id == POWER_RULE)
        );
    }

    #[test]
    fn battery_rule_requires_two_observations_and_labels_firmware_data() {
        let history = BatteryCapacityHistory {
            format_version: 1,
            points: vec![
                BatteryCapacityPoint {
                    at_ms: 1_000,
                    domain: MeasurementDomain::battery("BAT0"),
                    remaining_wh: Some(20.0),
                    full_wh: Some(50.0),
                    design_wh: Some(60.0),
                    source: "power_supply".into(),
                },
                BatteryCapacityPoint {
                    at_ms: 2_000,
                    domain: MeasurementDomain::battery("BAT0"),
                    remaining_wh: Some(18.0),
                    full_wh: Some(40.0),
                    design_wh: Some(60.0),
                    source: "power_supply".into(),
                },
            ],
            earliest_full_wh: Some(50.0),
            latest_full_wh: Some(40.0),
            design_wh: Some(60.0),
            observed_change_percent: Some(-20.0),
            design_ratio_percent: Some(66.6),
            span_ms: 1_000,
            limitations: vec![
                "Capacity is firmware-reported, not an independent measurement".into(),
            ],
        };
        let report = evaluate(None, None, Some(&history), &[]);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == BATTERY_RULE)
            .unwrap();
        assert_eq!(finding.confidence.level, ConfidenceLevel::Low);
        assert!(
            finding
                .limitations
                .iter()
                .any(|line| line.contains("firmware-reported"))
        );

        let sparse = BatteryCapacityHistory {
            points: Vec::new(),
            ..history
        };
        let report = evaluate(None, None, Some(&sparse), &[]);
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != BATTERY_RULE)
        );
        assert!(
            report
                .abstentions
                .iter()
                .any(|abstention| abstention.rule_id == BATTERY_RULE)
        );
    }

    #[test]
    fn recovery_rule_compares_compatible_windows_and_abstains_when_few() {
        let windows = [
            recovery(0, 10_000, true),
            recovery(20_000, 12_000, true),
            recovery(40_000, 30_000, true),
        ];
        let report = evaluate(None, None, None, &windows);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == RECOVERY_RULE)
            .unwrap();
        assert_eq!(finding.category, DiagnosticCategory::Thermal);
        assert_eq!(finding.confidence.level, ConfidenceLevel::Low);
        assert!(
            finding
                .missing
                .iter()
                .any(|item| item.reference == "ambient temperature")
        );

        let report = evaluate(None, None, None, &windows[..2]);
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.rule_id != RECOVERY_RULE)
        );
        assert!(
            report
                .abstentions
                .iter()
                .any(|abstention| abstention.rule_id == RECOVERY_RULE)
        );
    }

    #[test]
    fn report_is_deterministic() {
        let baseline = domain_profile(Some(10.0), 100.0);
        let current = domain_profile(Some(20.0), 100.0);
        let windows = [
            recovery(0, 10_000, true),
            recovery(20_000, 12_000, true),
            recovery(40_000, 30_000, true),
        ];
        assert_eq!(
            evaluate(Some(&baseline), Some(&current), None, &windows),
            evaluate(Some(&baseline), Some(&current), None, &windows)
        );
    }
}
