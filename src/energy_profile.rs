//! Energy-domain profiles and battery analytics.
//!
//! Profiles are derived from persisted [`Measurement`] evidence: per-domain
//! power series are integrated with the bounded trapezoidal method, battery
//! capacity history keeps firmware-reported values distinct, and charge/
//! discharge windows come from observed battery state transitions. No
//! degradation probability or guaranteed runtime is invented.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::energy::{
    AggregationVerdict, Measurement, MeasurementDomain, MeasurementKind, MeasurementQuality,
    PowerSample, aggregation_verdict, integrate_power,
};
use crate::model::snapshot::BatterySample;

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_CAPACITY_POINTS: usize = 5_000;
pub const MAX_CHARGE_WINDOWS: usize = 500;
pub const MIN_RUNTIME_SAMPLES: usize = 5;
/// Discharge power older than this says little about the current load.
pub const RUNTIME_WINDOW_MS: u64 = 30 * 60 * 1000;
pub const MAX_RUNTIME_VARIABILITY: f64 = 0.25;
pub const SECONDS_PER_JOULE_WATT_HOUR: f64 = 3_600.0;

/// One measurement domain summarized over a bounded window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnergyDomainProfile {
    pub domain: MeasurementDomain,
    pub power_samples: usize,
    pub valid_power_samples: usize,
    pub coverage_percent: f64,
    /// Trapezoidal integral over observed intervals.
    pub integrated_energy_joules: Option<f64>,
    /// Mean power over the covered time, not the whole span.
    pub average_power_watts: Option<f64>,
    pub peak_power_watts: Option<f64>,
    pub sources: Vec<String>,
    pub qualities: Vec<MeasurementQuality>,
    pub limitations: Vec<String>,
}

/// Per-domain profiles plus an aggregation verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnergyProfileSet {
    pub format_version: u32,
    pub generated_at_ms: u64,
    pub domains: Vec<EnergyDomainProfile>,
    pub aggregation: AggregationVerdict,
    /// Sum of non-overlapping component domains, explicitly *partial*.
    pub partial_energy_joules: Option<f64>,
    pub notes: Vec<String>,
}

/// Build bounded per-domain profiles from measurements.
///
/// Only domains with power observations are integrated. Unavailable values are
/// skipped by the integrator, never treated as zero.
pub fn build_energy_profiles(measurements: &[Measurement], max_gap_ms: u64) -> EnergyProfileSet {
    let mut grouped: BTreeMap<MeasurementDomain, Vec<PowerSample>> = BTreeMap::new();
    let mut sources: BTreeMap<MeasurementDomain, BTreeSet<String>> = BTreeMap::new();
    let mut qualities: BTreeMap<MeasurementDomain, BTreeSet<MeasurementQuality>> = BTreeMap::new();
    let mut generated_at_ms = 0;
    for measurement in measurements {
        generated_at_ms = generated_at_ms.max(measurement.at_ms);
        qualities
            .entry(measurement.domain.clone())
            .or_default()
            .insert(measurement.quality);
        // Every domain stays visible, even when it has no usable value.
        grouped.entry(measurement.domain.clone()).or_default();
        sources
            .entry(measurement.domain.clone())
            .or_default()
            .insert(measurement.provenance.source.clone());
        // Energy-only rows are not differentiated into power without an
        // interval.
        if let Some(power) = measurement.power_watts {
            grouped
                .entry(measurement.domain.clone())
                .or_default()
                .push(PowerSample {
                    at_ms: measurement.at_ms,
                    watts: Some(power),
                });
        }
    }

    let mut domains = Vec::new();
    for (domain, samples) in &grouped {
        let integration = integrate_power(samples, max_gap_ms);
        let valid = samples
            .iter()
            .filter(|sample| {
                sample
                    .watts
                    .is_some_and(|value| value.is_finite() && value >= 0.0)
            })
            .count();
        let peak = samples
            .iter()
            .filter_map(|sample| sample.watts)
            .filter(|value| value.is_finite())
            .fold(None, |peak: Option<f64>, value| {
                Some(peak.map_or(value, |peak| peak.max(value)))
            });
        let average = integration.energy_joules.and_then(|energy| {
            (integration.covered_ms > 0).then(|| energy / (integration.covered_ms as f64 / 1_000.0))
        });
        domains.push(EnergyDomainProfile {
            domain: domain.clone(),
            power_samples: samples.len(),
            valid_power_samples: valid,
            coverage_percent: integration.coverage_percent,
            integrated_energy_joules: integration.energy_joules,
            average_power_watts: average,
            peak_power_watts: peak,
            sources: sources
                .get(domain)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default(),
            qualities: qualities
                .get(domain)
                .map(|set| set.iter().copied().collect())
                .unwrap_or_default(),
            limitations: integration.limitations,
        });
    }
    let boundaries: Vec<MeasurementDomain> = domains
        .iter()
        .map(|profile| profile.domain.clone())
        .collect();
    let aggregation = aggregation_verdict(&boundaries);
    let mut notes = Vec::new();
    let partial_energy_joules = match aggregation {
        AggregationVerdict::AllowedPartial => {
            let sum: f64 = domains
                .iter()
                .filter_map(|profile| profile.integrated_energy_joules)
                .sum();
            notes.push(
                "Partial component total only; it is not verified whole-system consumption"
                    .to_string(),
            );
            Some(sum)
        }
        AggregationVerdict::Overlapping { .. } => {
            notes.push("Domains overlap; no aggregate is produced".to_string());
            None
        }
        AggregationVerdict::PlatformMixed { .. } => {
            notes.push(
                "A platform measurement was mixed with component domains; no aggregate is produced"
                    .to_string(),
            );
            None
        }
        AggregationVerdict::Empty => None,
    };
    EnergyProfileSet {
        format_version: FORMAT_VERSION,
        generated_at_ms,
        domains,
        aggregation,
        partial_energy_joules,
        notes,
    }
}

/// One historical battery-capacity observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryCapacityPoint {
    pub at_ms: u64,
    pub domain: MeasurementDomain,
    pub remaining_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub source: String,
}

/// Longitudinal capacity history. Firmware-reported values stay labelled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryCapacityHistory {
    pub format_version: u32,
    pub points: Vec<BatteryCapacityPoint>,
    pub earliest_full_wh: Option<f64>,
    pub latest_full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    /// Change between the earliest and latest reported full-charge energy.
    pub observed_change_percent: Option<f64>,
    /// Latest reported full charge relative to design energy.
    pub design_ratio_percent: Option<f64>,
    pub span_ms: u64,
    pub limitations: Vec<String>,
}

/// Extract capacity history from persisted battery energy states.
pub fn battery_capacity_history(measurements: &[Measurement]) -> BatteryCapacityHistory {
    let mut grouped: BTreeMap<(u64, MeasurementDomain), BatteryCapacityPoint> = BTreeMap::new();
    for measurement in measurements
        .iter()
        .filter(|measurement| measurement.kind == MeasurementKind::BatteryEnergyState)
    {
        let Some(joules) = measurement.energy_joules else {
            continue;
        };
        let watt_hours = joules / SECONDS_PER_JOULE_WATT_HOUR;
        let entry = grouped
            .entry((measurement.at_ms, measurement.domain.clone()))
            .or_insert_with(|| BatteryCapacityPoint {
                at_ms: measurement.at_ms,
                domain: measurement.domain.clone(),
                remaining_wh: None,
                full_wh: None,
                design_wh: None,
                source: measurement.provenance.source.clone(),
            });
        match measurement.note.as_deref() {
            Some(note) if note.contains("Design") => entry.design_wh = Some(watt_hours),
            Some(note) if note.contains("full-charge") => entry.full_wh = Some(watt_hours),
            Some(note) if note.contains("remaining") => entry.remaining_wh = Some(watt_hours),
            _ => {}
        }
    }
    let mut points: Vec<BatteryCapacityPoint> = grouped.into_values().collect();
    points.sort_by_key(|point| (point.at_ms, point.domain.clone()));
    let mut limitations = vec![
        "Capacity is firmware-reported, not an independent measurement".to_string(),
        "No battery-degradation probability is inferred".to_string(),
        "Reported capacity depends on charge state, temperature and firmware".to_string(),
    ];
    if points.len() > MAX_CAPACITY_POINTS {
        let omitted = points.len() - MAX_CAPACITY_POINTS;
        points.drain(..omitted);
        limitations.push(format!(
            "Capacity point limit reached; {omitted} oldest observations were omitted"
        ));
    }
    let earliest_full_wh = points.iter().find_map(|point| point.full_wh);
    let latest_full_wh = points.iter().rev().find_map(|point| point.full_wh);
    let design_wh = points.iter().rev().find_map(|point| point.design_wh);
    let observed_change_percent = match (earliest_full_wh, latest_full_wh) {
        (Some(earliest), Some(latest)) if earliest > 0.0 => {
            Some((latest - earliest) / earliest * 100.0)
        }
        _ => None,
    };
    let design_ratio_percent = match (design_wh, latest_full_wh) {
        (Some(design), Some(full)) if design > 0.0 => Some(full / design * 100.0),
        _ => None,
    };
    let span_ms = match (points.first(), points.last()) {
        (Some(first), Some(last)) => last.at_ms.saturating_sub(first.at_ms),
        _ => 0,
    };
    if points.len() < 2 {
        limitations.push("Fewer than two observations; no change is claimed".to_string());
    }
    BatteryCapacityHistory {
        format_version: FORMAT_VERSION,
        points,
        earliest_full_wh,
        latest_full_wh,
        design_wh,
        observed_change_percent,
        design_ratio_percent,
        span_ms,
        limitations,
    }
}

/// Kind of observed charge window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeWindowKind {
    Charging,
    Discharging,
    Idle,
    Ambiguous,
}

impl ChargeWindowKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Charging => "charging",
            Self::Discharging => "discharging",
            Self::Idle => "idle",
            Self::Ambiguous => "ambiguous",
        }
    }
}

/// One contiguous observed charge/discharge interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChargeWindow {
    pub kind: ChargeWindowKind,
    pub start_ms: u64,
    pub end_ms: u64,
    pub samples: usize,
    /// Difference of reported remaining energy across the window.
    pub energy_delta_wh: Option<f64>,
    pub average_power_w: Option<f64>,
    pub ac_online: Option<bool>,
    pub limitations: Vec<String>,
}

fn classify_battery(sample: &BatterySample) -> ChargeWindowKind {
    let status = sample.status.to_ascii_lowercase();
    // "discharging" contains "charging", so the negative state is checked
    // first.
    if status.contains("discharging") {
        ChargeWindowKind::Discharging
    } else if status.contains("charging") {
        if sample.ac_online == Some(false) {
            ChargeWindowKind::Ambiguous
        } else {
            ChargeWindowKind::Charging
        }
    } else if status.contains("full") || status.contains("not charging") {
        if sample.ac_online == Some(true) {
            ChargeWindowKind::Idle
        } else {
            ChargeWindowKind::Ambiguous
        }
    } else {
        ChargeWindowKind::Ambiguous
    }
}

/// Build bounded charge/discharge windows from timestamped battery samples.
///
/// A gap larger than `max_gap_ms` closes the window: missing intervals are not
/// assumed to continue the same state.
pub fn charge_discharge_windows(
    samples: &[(u64, BatterySample)],
    max_gap_ms: u64,
) -> Vec<ChargeWindow> {
    let mut ordered: Vec<(u64, BatterySample)> = samples.to_vec();
    ordered.sort_by_key(|(at, _)| *at);
    ordered.dedup_by_key(|(at, _)| *at);
    let mut windows: Vec<ChargeWindow> = Vec::new();
    let mut current: Option<(ChargeWindowKind, u64, u64, Vec<BatterySample>)> = None;
    let flush = |current: &mut Option<(ChargeWindowKind, u64, u64, Vec<BatterySample>)>,
                 windows: &mut Vec<ChargeWindow>| {
        if let Some((kind, start, end, samples)) = current.take() {
            let first = samples.first().expect("non-empty window");
            let last = samples.last().expect("non-empty window");
            let energy_delta_wh = match (first.energy_now_wh, last.energy_now_wh) {
                (Some(first), Some(last)) => Some(last - first),
                _ => None,
            };
            let powers: Vec<f64> = samples.iter().filter_map(|sample| sample.power_w).collect();
            let average_power_w =
                (!powers.is_empty()).then(|| powers.iter().sum::<f64>() / powers.len() as f64);
            let mut limitations = Vec::new();
            if energy_delta_wh.is_none() {
                limitations
                    .push("Remaining energy was not reported for the whole window".to_string());
            }
            if average_power_w.is_none() {
                limitations.push("Battery power was not reported".to_string());
            }
            if samples
                .iter()
                .map(|sample| sample.ac_online)
                .collect::<BTreeSet<_>>()
                .len()
                > 1
            {
                limitations.push("External power changed inside the window".to_string());
            }
            windows.push(ChargeWindow {
                kind,
                start_ms: start,
                end_ms: end,
                samples: samples.len(),
                energy_delta_wh,
                average_power_w,
                ac_online: first.ac_online,
                limitations,
            });
        }
    };
    for (at, sample) in ordered {
        let kind = classify_battery(&sample);
        let continues = match &current {
            Some((current_kind, _, end, _)) => {
                *current_kind == kind && at.saturating_sub(*end) <= max_gap_ms
            }
            None => false,
        };
        if continues {
            if let Some((_, _, end, window_samples)) = &mut current {
                *end = at;
                window_samples.push(sample);
            }
        } else {
            flush(&mut current, &mut windows);
            current = Some((kind, at, at, vec![sample]));
        }
    }
    flush(&mut current, &mut windows);
    if windows.len() > MAX_CHARGE_WINDOWS {
        let omitted = windows.len() - MAX_CHARGE_WINDOWS;
        windows.drain(..omitted);
        if let Some(last) = windows.last_mut() {
            last.limitations.push(format!(
                "Window limit reached; {omitted} oldest windows omitted"
            ));
        }
    }
    windows
}

/// Why a runtime estimate was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeRefusal {
    MissingRemainingEnergy,
    TooFewPowerSamples,
    TooVariable,
    InvalidPower,
}

impl RuntimeRefusal {
    pub fn slug(self) -> &'static str {
        match self {
            Self::MissingRemainingEnergy => "missing_remaining_energy",
            Self::TooFewPowerSamples => "too_few_power_samples",
            Self::TooVariable => "too_variable",
            Self::InvalidPower => "invalid_power",
        }
    }
}

/// Conditional remaining-runtime estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeEstimate {
    pub minutes: f64,
    pub remaining_wh: f64,
    pub discharge_watts: f64,
    pub observations: usize,
    pub variability_percent: f64,
    pub assumptions: Vec<String>,
    pub limitations: Vec<String>,
}

/// Estimate remaining runtime from reported energy and a stable observed
/// discharge power. It is explicitly not a guaranteed duration.
pub fn runtime_estimate(
    remaining_wh: Option<f64>,
    discharge_power_samples: &[f64],
) -> Result<RuntimeEstimate, RuntimeRefusal> {
    let remaining_wh = remaining_wh
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or(RuntimeRefusal::MissingRemainingEnergy)?;
    let powers: Vec<f64> = discharge_power_samples
        .iter()
        .copied()
        .filter(|value| value.is_finite() && *value > 0.0)
        .collect();
    if powers.len() < MIN_RUNTIME_SAMPLES {
        return Err(RuntimeRefusal::TooFewPowerSamples);
    }
    let mean = powers.iter().sum::<f64>() / powers.len() as f64;
    if mean <= 0.0 {
        return Err(RuntimeRefusal::InvalidPower);
    }
    let variance = powers
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (powers.len() - 1) as f64;
    let variability = variance.sqrt() / mean;
    if variability > MAX_RUNTIME_VARIABILITY {
        return Err(RuntimeRefusal::TooVariable);
    }
    Ok(RuntimeEstimate {
        minutes: remaining_wh / mean * 60.0,
        remaining_wh,
        discharge_watts: mean,
        observations: powers.len(),
        variability_percent: variability * 100.0,
        assumptions: vec![
            "The reported remaining energy is accurate".to_string(),
            "Discharge power stays near the observed mean".to_string(),
            "Workload and external power state do not change".to_string(),
        ],
        limitations: vec![
            "This is a conditional estimate, not a guaranteed remaining duration".to_string(),
            "Firmware-reported energy and power may be inaccurate".to_string(),
        ],
    })
}

/// One observed external-power transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerSourceTransition {
    pub at_ms: u64,
    /// `true` = external power present, `false` = absent, `None` = unknown.
    pub previous: Option<bool>,
    pub current: Option<bool>,
}

/// Detect external-power transitions from timestamped battery samples.
///
/// A change from unknown to known is reported as a transition too, with the
/// unknown side explicit. Unchanged and duplicate timestamps produce nothing.
/// The output is bounded.
pub fn power_source_transitions(samples: &[(u64, BatterySample)]) -> Vec<PowerSourceTransition> {
    let mut ordered = samples.to_vec();
    ordered.sort_by_key(|(at, _)| *at);
    ordered.dedup_by_key(|(at, _)| *at);
    let mut transitions = Vec::new();
    let mut previous: Option<Option<bool>> = None;
    for (at, sample) in ordered {
        let current = sample.ac_online;
        if let Some(previous) = previous
            && previous != current
        {
            transitions.push(PowerSourceTransition {
                at_ms: at,
                previous,
                current,
            });
            if transitions.len() >= 1_000 {
                break;
            }
        }
        previous = Some(current);
    }
    transitions
}

/// Bounded battery analytics summary for the native workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryAnalyticsReport {
    pub capacity: BatteryCapacityHistory,
    pub windows: Vec<ChargeWindow>,
    pub runtime: Result<RuntimeEstimate, RuntimeRefusal>,
    pub generated_at_ms: u64,
}

/// Total remaining energy at the newest reading, and the total discharge power
/// at every reading of the [`RUNTIME_WINDOW_MS`] before it.
///
/// Batteries of one machine share its load, so they are added up per reading.
fn recent_discharge(measurements: &[Measurement]) -> (Option<f64>, Vec<f64>) {
    let mut remaining: BTreeMap<u64, f64> = BTreeMap::new();
    let mut power: BTreeMap<u64, f64> = BTreeMap::new();
    for measurement in measurements
        .iter()
        .filter(|measurement| measurement.domain.kind == crate::energy::DomainKind::Battery)
    {
        let note = measurement.note.as_deref().unwrap_or_default();
        if let Some(watts) = measurement.power_watts.filter(|value| value.is_finite()) {
            let discharge = if note == crate::energy::NOT_DISCHARGING_NOTE {
                0.0
            } else {
                watts
            };
            *power.entry(measurement.at_ms).or_default() += discharge;
        } else if let Some(joules) = measurement.energy_joules
            && note.contains("remaining")
        {
            *remaining.entry(measurement.at_ms).or_default() +=
                joules / SECONDS_PER_JOULE_WATT_HOUR;
        }
    }
    // Readings since the machine last had external power; none if it has it now.
    let newest_ms = power.keys().next_back().copied().unwrap_or(0);
    let discharge = power
        .range(newest_ms.saturating_sub(RUNTIME_WINDOW_MS)..)
        .rev()
        .map_while(|(_, watts)| (*watts > 0.0).then_some(*watts))
        .collect();
    (remaining.into_values().next_back(), discharge)
}

/// Assemble capacity history, charge windows and a conditional runtime estimate
/// from persisted measurements and observed battery samples.
///
/// Every component keeps its own limitations; a refused runtime estimate is
/// returned as an explicit reason, not a fabricated duration.
pub fn battery_analytics(
    measurements: &[Measurement],
    samples: &[(u64, BatterySample)],
    max_gap_ms: u64,
) -> BatteryAnalyticsReport {
    let capacity = battery_capacity_history(measurements);
    let windows = charge_discharge_windows(samples, max_gap_ms);
    let (remaining_wh, discharge) = recent_discharge(measurements);
    let runtime = runtime_estimate(remaining_wh, &discharge);
    let generated_at_ms = measurements
        .iter()
        .map(|measurement| measurement.at_ms)
        .chain(samples.iter().map(|(at, _)| *at))
        .max()
        .unwrap_or(0);
    BatteryAnalyticsReport {
        capacity,
        windows,
        runtime,
        generated_at_ms,
    }
}

/// Integrate available power observations inside an inclusive window.
///
/// Measurements outside the window are ignored and unavailable values are
/// skipped by the integrator. This is the numerical basis for benchmark energy
/// windows; coverage is reported so a sparse window is not mistaken for a
/// complete measurement.
pub fn energy_in_window(
    measurements: &[Measurement],
    start_ms: u64,
    end_ms: u64,
    max_gap_ms: u64,
) -> crate::energy::EnergyIntegration {
    let mut samples: Vec<PowerSample> = measurements
        .iter()
        .filter(|measurement| measurement.at_ms >= start_ms && measurement.at_ms <= end_ms)
        .filter_map(|measurement| {
            measurement.power_watts.map(|watts| PowerSample {
                at_ms: measurement.at_ms,
                watts: Some(watts),
            })
        })
        .collect();
    samples.sort_by_key(|sample| sample.at_ms);
    integrate_power(&samples, max_gap_ms)
}

/// Efficiency of a benchmark window from persisted energy observations.
///
/// Operations and energy must describe the same window. When energy coverage is
/// below 90 %, no energy number is used: the report carries the explicit
/// `energy_coverage` prerequisite instead.
pub fn benchmark_efficiency(
    operations: Option<u64>,
    measurements: &[Measurement],
    start_ms: u64,
    end_ms: u64,
    max_gap_ms: u64,
) -> crate::efficiency::EfficiencyReport {
    let integration = energy_in_window(measurements, start_ms, end_ms, max_gap_ms);
    let window_ms = end_ms.saturating_sub(start_ms);
    let duration_ms = Some(window_ms);
    // Coverage must be relative to the benchmark window, not only to the
    // observed sample span.
    let window_coverage = if window_ms == 0 {
        100.0
    } else {
        integration.covered_ms as f64 / window_ms as f64 * 100.0
    };
    if window_coverage < 90.0 {
        let mut report = crate::efficiency::efficiency(operations, None, duration_ms);
        report.missing.push("energy_coverage".to_string());
        report.limitations.push(format!(
            "Energy observation coverage is only {:.1}% of the benchmark window",
            window_coverage
        ));
        return report;
    }
    crate::efficiency::efficiency(operations, integration.energy_joules, duration_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::energy::{Measurement, MeasurementProvenance};

    fn battery_sample(
        at: u64,
        status: &str,
        ac: Option<bool>,
        energy_wh: Option<f64>,
    ) -> (u64, BatterySample) {
        (
            at,
            BatterySample {
                name: "BAT0".into(),
                status: status.into(),
                ac_online: ac,
                energy_now_wh: energy_wh,
                power_w: Some(10.0),
                ..Default::default()
            },
        )
    }

    #[test]
    fn energy_profiles_integrate_per_domain_and_refuse_overlap() {
        use crate::model::snapshot::PowerDomainSample;

        let domains = [
            PowerDomainSample {
                id: "intel-rapl:0".into(),
                name: "package-0".into(),
                availability: crate::model::availability::Availability::Available,
                energy_joules_total: None,
                average_power_w: Some(10.0),
                max_energy_range_j: None,
            },
            PowerDomainSample {
                id: "intel-rapl:0:1".into(),
                name: "core".into(),
                availability: crate::model::availability::Availability::Available,
                energy_joules_total: None,
                average_power_w: Some(4.0),
                max_energy_range_j: None,
            },
        ];
        let mut measurements = crate::energy::cpu_power_measurements(&domains, 0);
        measurements.extend(crate::energy::cpu_power_measurements(&domains, 1_000));
        let profiles = build_energy_profiles(&measurements, 5_000);
        assert_eq!(profiles.domains.len(), 2);
        // 10 W for 1 s = 10 J on the package domain.
        let package = profiles
            .domains
            .iter()
            .find(|profile| profile.domain == MeasurementDomain::cpu_package())
            .unwrap();
        assert!((package.integrated_energy_joules.unwrap() - 10.0).abs() < 1e-9);
        assert_eq!(package.average_power_watts, Some(10.0));
        assert!(matches!(
            profiles.aggregation,
            AggregationVerdict::Overlapping { .. }
        ));
        assert_eq!(profiles.partial_energy_joules, None);

        // CPU package + GPU are non-overlapping but still a partial total.
        let gpu_domain = [crate::model::snapshot::GpuSample {
            id: "0000:01:00.0".into(),
            power_watts: Some(20.0),
            ..Default::default()
        }];
        let mut separate = crate::energy::gpu_power_measurements(&gpu_domain, None, 0);
        separate.extend(crate::energy::gpu_power_measurements(
            &gpu_domain,
            None,
            1_000,
        ));
        let mut both = [
            crate::energy::cpu_power_measurements(&domains[..1], 0),
            crate::energy::cpu_power_measurements(&domains[..1], 1_000),
        ]
        .concat();
        both.extend(separate);
        let profiles = build_energy_profiles(&both, 5_000);
        assert_eq!(profiles.aggregation, AggregationVerdict::AllowedPartial);
        assert!((profiles.partial_energy_joules.unwrap() - 30.0).abs() < 1e-9);
        assert!(profiles.notes.iter().any(|note| note.contains("Partial")));
    }

    #[test]
    fn unavailable_power_is_not_integrated_as_zero() {
        let measurement = Measurement::power(
            MeasurementDomain::cpu_package(),
            None,
            1_000,
            MeasurementProvenance::new("test", "none", None),
        );
        let profiles = build_energy_profiles(&[measurement], 5_000);
        let package = profiles
            .domains
            .iter()
            .find(|profile| profile.domain == MeasurementDomain::cpu_package())
            .unwrap();
        assert_eq!(package.valid_power_samples, 0);
        assert_eq!(package.integrated_energy_joules, None);
    }

    #[test]
    fn battery_capacity_history_stays_labelled_and_bounded() {
        let domain = MeasurementDomain::battery("BAT0");
        let provenance = MeasurementProvenance::new("power_supply", "sysfs", Some("BAT0"));
        let mut measurements = Vec::new();
        for (at, full, design) in [(1_000, 50.0, 60.0), (2_000, 45.0, 60.0)] {
            for (wh, note) in [
                (full, "Reported full-charge energy"),
                (design, "Design energy"),
            ] {
                measurements.push(
                    Measurement::energy_state(
                        domain.clone(),
                        Some(crate::energy::EnergyUnit::WattHours.to_joules(wh)),
                        MeasurementKind::BatteryEnergyState,
                        at,
                        provenance.clone(),
                    )
                    .with_note(note),
                );
            }
        }
        let history = battery_capacity_history(&measurements);
        assert_eq!(history.points.len(), 2);
        assert_eq!(history.earliest_full_wh, Some(50.0));
        assert_eq!(history.latest_full_wh, Some(45.0));
        assert_eq!(history.design_wh, Some(60.0));
        assert!((history.observed_change_percent.unwrap() + 10.0).abs() < 1e-9);
        assert!((history.design_ratio_percent.unwrap() - 75.0).abs() < 1e-9);
        assert!(
            history
                .limitations
                .iter()
                .any(|line| line.contains("not an independent measurement"))
        );
        assert!(
            history
                .limitations
                .iter()
                .all(|line| !line.contains("probability of"))
        );
    }

    #[test]
    fn charge_windows_merge_and_split_on_gaps() {
        let samples = vec![
            battery_sample(0, "Charging", Some(true), Some(10.0)),
            battery_sample(10_000, "Charging", Some(true), Some(12.0)),
            battery_sample(20_000, "Discharging", Some(false), Some(12.0)),
            battery_sample(30_000, "Discharging", Some(false), Some(11.0)),
            // One hour gap: a new window, not a continuation.
            battery_sample(3_630_000, "Discharging", Some(false), Some(8.0)),
        ];
        let windows = charge_discharge_windows(&samples, 60_000);
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].kind, ChargeWindowKind::Charging);
        assert_eq!((windows[0].start_ms, windows[0].end_ms), (0, 10_000));
        assert!((windows[0].energy_delta_wh.unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(windows[1].kind, ChargeWindowKind::Discharging);
        assert_eq!((windows[1].start_ms, windows[1].end_ms), (20_000, 30_000));
        assert_eq!(windows[2].samples, 1);
    }

    #[test]
    fn runtime_estimate_requires_stable_sufficient_power() {
        let stable = runtime_estimate(Some(45.0), &[10.0, 10.2, 9.8, 10.1, 10.0]).unwrap();
        // 45 Wh / ~10 W = ~4.5 h.
        assert!((stable.minutes - 270.0).abs() < 2.0);
        assert!(stable.minutes > 0.0);
        assert!(stable.variability_percent < 5.0);
        assert!(
            stable
                .limitations
                .iter()
                .any(|line| line.contains("not a guaranteed"))
        );

        assert_eq!(
            runtime_estimate(None, &[10.0; 5]),
            Err(RuntimeRefusal::MissingRemainingEnergy)
        );
        assert_eq!(
            runtime_estimate(Some(10.0), &[10.0, 10.0]),
            Err(RuntimeRefusal::TooFewPowerSamples)
        );
        assert_eq!(
            runtime_estimate(Some(10.0), &[1.0, 20.0, 2.0, 30.0, 5.0]),
            Err(RuntimeRefusal::TooVariable)
        );
        assert_eq!(
            runtime_estimate(Some(10.0), &[0.0, 0.0, 0.0, 0.0, 0.0]),
            Err(RuntimeRefusal::TooFewPowerSamples)
        );
    }

    #[test]
    fn power_source_transitions_are_explicit_and_bounded() {
        let battery = |ac: Option<bool>| BatterySample {
            name: "BAT0".into(),
            ac_online: ac,
            ..Default::default()
        };
        let samples = vec![
            (3_000, battery(Some(true))),
            (1_000, battery(Some(false))),
            (2_000, battery(None)),
            (4_000, battery(Some(true))),
            (5_000, battery(Some(true))),
        ];
        let transitions = power_source_transitions(&samples);
        assert_eq!(transitions.len(), 2);
        assert_eq!(
            (
                transitions[0].at_ms,
                transitions[0].previous,
                transitions[0].current
            ),
            (2_000, Some(false), None)
        );
        assert_eq!(
            (
                transitions[1].at_ms,
                transitions[1].previous,
                transitions[1].current
            ),
            (3_000, None, Some(true))
        );
        assert!(power_source_transitions(&[]).is_empty());
    }

    #[test]
    fn battery_analytics_composes_existing_analyses() {
        let domain = MeasurementDomain::battery("BAT0");
        let provenance = MeasurementProvenance::new("power_supply", "sysfs", Some("BAT0"));
        let mut measurements = Vec::new();
        for (at, full) in [(1_000, 50.0), (2_000, 45.0)] {
            measurements.push(
                Measurement::energy_state(
                    domain.clone(),
                    Some(crate::energy::EnergyUnit::WattHours.to_joules(full)),
                    MeasurementKind::BatteryEnergyState,
                    at,
                    provenance.clone(),
                )
                .with_note("Reported full-charge energy"),
            );
            measurements.push(
                Measurement::energy_state(
                    domain.clone(),
                    Some(crate::energy::EnergyUnit::WattHours.to_joules(20.0)),
                    MeasurementKind::BatteryEnergyState,
                    at,
                    provenance.clone(),
                )
                .with_note("Reported remaining energy"),
            );
            measurements.push(Measurement::power(
                domain.clone(),
                Some(10.0),
                at,
                provenance.clone(),
            ));
        }
        let samples = vec![
            (
                0,
                BatterySample {
                    name: "BAT0".into(),
                    status: "Discharging".into(),
                    ac_online: Some(false),
                    ..Default::default()
                },
            ),
            (
                30_000,
                BatterySample {
                    name: "BAT0".into(),
                    status: "Discharging".into(),
                    ac_online: Some(false),
                    ..Default::default()
                },
            ),
        ];
        let report = battery_analytics(&measurements, &samples, 60_000);
        assert_eq!(report.capacity.points.len(), 2);
        assert!((report.capacity.observed_change_percent.unwrap() + 10.0).abs() < 1e-9);
        assert_eq!(report.windows.len(), 1);
        assert_eq!(report.windows[0].kind, ChargeWindowKind::Discharging);
        assert_eq!(report.generated_at_ms, 30_000);
        // Two power observations are not enough for a runtime estimate.
        assert_eq!(report.runtime, Err(RuntimeRefusal::TooFewPowerSamples));
    }

    #[test]
    fn runtime_uses_only_the_current_discharge() {
        use crate::energy::battery_measurements;

        let minute = 60_000u64;
        let reading = |at_ms: u64, status: &str, watts: f64| {
            let battery = |name: &str, power_w: f64, status: &str| BatterySample {
                name: name.into(),
                status: status.into(),
                power_w: Some(power_w),
                energy_now_wh: Some(20.0),
                ..Default::default()
            };
            battery_measurements(
                &[
                    battery("BAT0", watts, status),
                    battery("BAT1", 0.0, "Not charging"),
                ],
                at_ms,
            )
        };
        let runtime = |readings: &[(u64, &str, f64)]| {
            let measurements: Vec<Measurement> = readings
                .iter()
                .flat_map(|(at, status, watts)| reading(*at, status, *watts))
                .collect();
            battery_analytics(&measurements, &[], minute).runtime
        };

        // An old heavy discharge and a charge do not affect the estimate, and
        // the idle second battery contributes its remaining energy.
        let mut readings = vec![(0, "Discharging", 90.0), (100 * minute, "Charging", 60.0)];
        readings.extend((101..=105).map(|at| (at * minute, "Discharging", 10.0)));
        let estimate = runtime(&readings).unwrap();
        assert_eq!(estimate.observations, 5);
        assert!((estimate.minutes - 240.0).abs() < 1e-6, "{estimate:?}");

        // Charging power is never presented as a discharge rate.
        let charging: Vec<_> = (0..10).map(|at| (at * minute, "Charging", 60.0)).collect();
        assert_eq!(runtime(&charging), Err(RuntimeRefusal::TooFewPowerSamples));
    }

    #[test]
    fn energy_in_window_ignores_outside_observations_and_reports_coverage() {
        let domain = MeasurementDomain::cpu_package();
        let provenance = MeasurementProvenance::new("powercap", "sysfs", None);
        let measurements: Vec<Measurement> = [0u64, 1_000, 2_000, 3_000]
            .iter()
            .map(|at| Measurement::power(domain.clone(), Some(10.0), *at, provenance.clone()))
            .collect();
        let window = energy_in_window(&measurements, 1_000, 2_000, 5_000);
        // One second at 10 W.
        assert!((window.energy_joules.unwrap() - 10.0).abs() < 1e-9);
        assert_eq!(window.covered_ms, 1_000);
        assert_eq!(window.segments, 1);
        assert_eq!(window.coverage_percent, 100.0);
        let empty = energy_in_window(&measurements, 10_000, 20_000, 5_000);
        assert!(empty.energy_joules.is_none());
        assert!(
            empty
                .limitations
                .iter()
                .any(|line| line.contains("No interval"))
        );
    }

    #[test]
    fn benchmark_efficiency_refuses_partial_energy_coverage() {
        let domain = MeasurementDomain::cpu_package();
        let provenance = MeasurementProvenance::new("powercap", "sysfs", None);
        // Complete 2 s window.
        let complete: Vec<Measurement> = [0u64, 1_000, 2_000]
            .iter()
            .map(|at| Measurement::power(domain.clone(), Some(10.0), *at, provenance.clone()))
            .collect();
        let report = benchmark_efficiency(Some(1_000), &complete, 0, 2_000, 5_000);
        assert!(report.missing.is_empty());
        assert!((report.average_power_watts.unwrap() - 10.0).abs() < 1e-9);
        assert!((report.joules_per_operation.unwrap() - 0.02).abs() < 1e-12);
        assert!(report.performance_per_watt.unwrap() > 0.0);

        // Only 1 s of a 10 s window is observed: energy is refused.
        let partial: Vec<Measurement> = [0u64, 1_000]
            .iter()
            .map(|at| Measurement::power(domain.clone(), Some(10.0), *at, provenance.clone()))
            .collect();
        let report = benchmark_efficiency(Some(1_000), &partial, 0, 10_000, 5_000);
        assert!(report.missing.contains(&"energy_coverage".to_string()));
        assert!(report.joules_per_operation.is_none());
        assert!(report.performance_per_watt.is_none());
        assert!(
            report
                .limitations
                .iter()
                .any(|line| line.contains("coverage"))
        );
    }
}
