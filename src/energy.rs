//! Unified power and energy measurement model.
//!
//! The model keeps units, measurement domain, provenance and quality explicit.
//! It never treats an unavailable measurement as zero, never sums overlapping
//! domains, and never turns a decreasing counter into a rollover without a
//! documented counter range.

use serde::{Deserialize, Serialize};

use crate::model::availability::Availability;

/// Version of the persisted measurement document.
pub const FORMAT_VERSION: u32 = 1;
/// Maximum samples accepted by one integration.
pub const MAX_SAMPLES: usize = 100_000;

// ---------------------------------------------------------------- units

/// Power unit as reported by a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerUnit {
    Watts,
    Milliwatts,
    Microwatts,
}

impl PowerUnit {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Watts => "W",
            Self::Milliwatts => "mW",
            Self::Microwatts => "µW",
        }
    }

    /// Convert to the internal watt representation.
    pub fn to_watts(self, value: f64) -> f64 {
        match self {
            Self::Watts => value,
            Self::Milliwatts => value / 1_000.0,
            Self::Microwatts => value / 1_000_000.0,
        }
    }
}

/// Energy unit as reported by a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnergyUnit {
    Joules,
    Millijoules,
    Microjoules,
    WattHours,
    MilliwattHours,
}

impl EnergyUnit {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Joules => "J",
            Self::Millijoules => "mJ",
            Self::Microjoules => "µJ",
            Self::WattHours => "Wh",
            Self::MilliwattHours => "mWh",
        }
    }

    /// Convert to the internal joule representation. One watt-hour is exactly
    /// 3,600 joules.
    pub fn to_joules(self, value: f64) -> f64 {
        match self {
            Self::Joules => value,
            Self::Millijoules => value / 1_000.0,
            Self::Microjoules => value / 1_000_000.0,
            Self::WattHours => value * 3_600.0,
            Self::MilliwattHours => value * 3.6,
        }
    }
}

// ---------------------------------------------------------------- domains

/// Kind of measurement boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainKind {
    CpuPackage,
    CpuSubdomain,
    Gpu,
    Battery,
    Storage,
    Platform,
    ExternalPower,
    Unknown,
}

/// One measurement boundary with an optional stable device identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MeasurementDomain {
    pub kind: DomainKind,
    pub identity: Option<String>,
}

impl MeasurementDomain {
    fn new(kind: DomainKind, identity: Option<impl Into<String>>) -> Self {
        Self {
            kind,
            identity: identity.map(Into::into),
        }
    }

    pub fn cpu_package() -> Self {
        Self::new(DomainKind::CpuPackage, None::<String>)
    }

    pub fn cpu_subdomain(identity: impl Into<String>) -> Self {
        Self::new(DomainKind::CpuSubdomain, Some(identity))
    }

    pub fn gpu(identity: impl Into<String>) -> Self {
        Self::new(DomainKind::Gpu, Some(identity))
    }

    pub fn battery(identity: impl Into<String>) -> Self {
        Self::new(DomainKind::Battery, Some(identity))
    }

    pub fn storage(identity: impl Into<String>) -> Self {
        Self::new(DomainKind::Storage, Some(identity))
    }

    pub fn platform() -> Self {
        Self::new(DomainKind::Platform, None::<String>)
    }

    pub fn external_power() -> Self {
        Self::new(DomainKind::ExternalPower, None::<String>)
    }

    pub fn unknown() -> Self {
        Self::new(DomainKind::Unknown, None::<String>)
    }

    pub fn slug(&self) -> String {
        match &self.identity {
            Some(identity) => format!("{:?}:{}", self.kind, identity).to_ascii_lowercase(),
            None => format!("{:?}", self.kind).to_ascii_lowercase(),
        }
    }

    /// True when the two domains describe the same or a nested boundary.
    pub fn overlaps(&self, other: &Self) -> bool {
        if self.kind == DomainKind::Platform || other.kind == DomainKind::Platform {
            return true;
        }
        match (self.kind, other.kind) {
            (DomainKind::CpuPackage, DomainKind::CpuSubdomain)
            | (DomainKind::CpuSubdomain, DomainKind::CpuPackage) => true,
            (left, right) if left == right => self.identity == other.identity,
            _ => false,
        }
    }
}

/// Whether a set of domains may be aggregated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregationVerdict {
    /// Non-overlapping component domains; the sum is a *partial* total.
    AllowedPartial,
    /// Nothing to aggregate.
    Empty,
    /// At least two domains overlap (for example package and subdomain).
    Overlapping { first: usize, second: usize },
    /// A platform measurement was mixed with component measurements.
    PlatformMixed { component: usize },
}

/// Check that domains do not overlap before any addition.
pub fn aggregation_verdict(domains: &[MeasurementDomain]) -> AggregationVerdict {
    if domains.is_empty() {
        return AggregationVerdict::Empty;
    }
    if domains.len() > 1
        && let Some(component) = domains
            .iter()
            .position(|domain| domain.kind == DomainKind::Platform)
    {
        return AggregationVerdict::PlatformMixed { component };
    }
    for first in 0..domains.len() {
        for second in first + 1..domains.len() {
            if domains[first].overlaps(&domains[second]) {
                return AggregationVerdict::Overlapping { first, second };
            }
        }
    }
    AggregationVerdict::AllowedPartial
}

// ---------------------------------------------------------------- quality

/// What a measurement represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementKind {
    InstantaneousPower,
    AveragePower,
    CumulativeEnergyCounter,
    IntervalEnergy,
    BatteryEnergyState,
    BatteryChargeState,
}

/// Quality of one measurement, extending the existing availability states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementQuality {
    DirectlyObserved,
    ReliablyDerived,
    Estimated,
    Unsupported,
    PermissionRestricted,
    Stale,
    Invalid,
    TemporarilyUnavailable,
    InsufficientCoverage,
}

impl MeasurementQuality {
    pub fn slug(self) -> &'static str {
        match self {
            Self::DirectlyObserved => "directly_observed",
            Self::ReliablyDerived => "reliably_derived",
            Self::Estimated => "estimated",
            Self::Unsupported => "unsupported",
            Self::PermissionRestricted => "permission_restricted",
            Self::Stale => "stale",
            Self::Invalid => "invalid",
            Self::TemporarilyUnavailable => "temporarily_unavailable",
            Self::InsufficientCoverage => "insufficient_coverage",
        }
    }

    /// True only for values that may be used as measured evidence.
    pub fn has_value(self) -> bool {
        matches!(
            self,
            Self::DirectlyObserved | Self::ReliablyDerived | Self::Estimated
        )
    }

    /// Map the existing availability model without upgrading a state.
    pub fn from_availability(availability: Availability) -> Self {
        match availability {
            Availability::Available => Self::DirectlyObserved,
            Availability::Unsupported => Self::Unsupported,
            Availability::PermissionRestricted => Self::PermissionRestricted,
            Availability::TemporarilyUnavailable | Availability::DeviceDisconnected => {
                Self::TemporarilyUnavailable
            }
            Availability::Stale => Self::Stale,
            Availability::InvalidReading => Self::Invalid,
            Availability::NotSampled | Availability::Disabled => Self::InsufficientCoverage,
        }
    }
}

/// Where a measurement came from. Not a trust or accuracy claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasurementProvenance {
    pub source: String,
    pub interface: String,
    pub hardware_identity: Option<String>,
}

impl MeasurementProvenance {
    pub fn new(
        source: impl Into<String>,
        interface: impl Into<String>,
        hardware_identity: Option<&str>,
    ) -> Self {
        Self {
            source: source.into(),
            interface: interface.into(),
            hardware_identity: hardware_identity.map(str::to_string),
        }
    }
}

/// Explicit uncertainty. Unknown is the default, never a fabricated number.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Uncertainty {
    Unknown,
    Relative { fraction: f64 },
    AbsoluteJoules { joules: f64 },
}

/// One power or energy observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub format_version: u32,
    pub domain: MeasurementDomain,
    pub kind: MeasurementKind,
    pub quality: MeasurementQuality,
    /// Instantaneous or interval-average power in watts.
    pub power_watts: Option<f64>,
    /// Interval energy or cumulative counter value in joules.
    pub energy_joules: Option<f64>,
    pub at_ms: u64,
    pub interval_ms: Option<u64>,
    pub provenance: MeasurementProvenance,
    pub uncertainty: Uncertainty,
    pub note: Option<String>,
}

impl Measurement {
    fn base(
        domain: MeasurementDomain,
        kind: MeasurementKind,
        at_ms: u64,
        provenance: MeasurementProvenance,
    ) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            domain,
            kind,
            quality: MeasurementQuality::DirectlyObserved,
            power_watts: None,
            energy_joules: None,
            at_ms,
            interval_ms: None,
            provenance,
            uncertainty: Uncertainty::Unknown,
            note: None,
        }
    }

    pub fn power(
        domain: MeasurementDomain,
        watts: Option<f64>,
        at_ms: u64,
        provenance: MeasurementProvenance,
    ) -> Self {
        let quality = match watts {
            Some(value) if value.is_finite() && value >= 0.0 => {
                MeasurementQuality::DirectlyObserved
            }
            Some(_) => MeasurementQuality::Invalid,
            None => MeasurementQuality::TemporarilyUnavailable,
        };
        Self {
            power_watts: watts.filter(|value| value.is_finite() && *value >= 0.0),
            quality,
            ..Self::base(
                domain,
                MeasurementKind::InstantaneousPower,
                at_ms,
                provenance,
            )
        }
    }

    pub fn average_power(
        domain: MeasurementDomain,
        watts: Option<f64>,
        interval_ms: u64,
        at_ms: u64,
        provenance: MeasurementProvenance,
    ) -> Self {
        Self {
            interval_ms: Some(interval_ms),
            ..Self::power(domain, watts, at_ms, provenance)
        }
        .with_kind(MeasurementKind::AveragePower)
    }

    pub fn energy_counter(
        domain: MeasurementDomain,
        joules: Option<f64>,
        at_ms: u64,
        provenance: MeasurementProvenance,
    ) -> Self {
        let quality = match joules {
            Some(value) if value.is_finite() && value >= 0.0 => {
                MeasurementQuality::DirectlyObserved
            }
            Some(_) => MeasurementQuality::Invalid,
            None => MeasurementQuality::TemporarilyUnavailable,
        };
        Self {
            energy_joules: joules.filter(|value| value.is_finite() && *value >= 0.0),
            quality,
            ..Self::base(
                domain,
                MeasurementKind::CumulativeEnergyCounter,
                at_ms,
                provenance,
            )
        }
    }

    fn with_kind(mut self, kind: MeasurementKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn with_quality(mut self, quality: MeasurementQuality) -> Self {
        self.quality = quality;
        self
    }

    pub fn with_uncertainty(mut self, uncertainty: Uncertainty) -> Self {
        self.uncertainty = uncertainty;
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// True only when a usable numeric value exists.
    pub fn has_value(&self) -> bool {
        self.quality.has_value() && (self.power_watts.is_some() || self.energy_joules.is_some())
    }
}

// ---------------------------------------------------------------- counters

/// Result of comparing two cumulative counter values.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CounterOutcome {
    /// A monotonic increase.
    Delta { joules: f64 },
    /// A decrease inside the documented counter range.
    Wrapped { joules: f64 },
    /// A decrease that cannot be distinguished from a reset.
    Reset { ambiguous: bool },
    /// Missing, non-finite or negative input.
    Unavailable,
}

/// Interpret a cumulative counter change.
///
/// A decrease is only a wrap when the counter's known maximum explains it
/// (previous near the top, current near the bottom). Otherwise it is an
/// ambiguous reset and the interval is not reconstructed.
pub fn counter_delta(
    previous: Option<f64>,
    current: Option<f64>,
    counter_max_joules: Option<f64>,
) -> CounterOutcome {
    let (Some(previous), Some(current)) = (previous, current) else {
        return CounterOutcome::Unavailable;
    };
    if !previous.is_finite() || !current.is_finite() || previous < 0.0 || current < 0.0 {
        return CounterOutcome::Unavailable;
    }
    if current >= previous {
        return CounterOutcome::Delta {
            joules: current - previous,
        };
    }
    if let Some(maximum) = counter_max_joules.filter(|value| value.is_finite() && *value > 0.0)
        && previous <= maximum
        && current <= maximum
        && previous > maximum * 0.9
        && current < maximum * 0.1
    {
        return CounterOutcome::Wrapped {
            joules: maximum - previous + current,
        };
    }
    CounterOutcome::Reset { ambiguous: true }
}

// ---------------------------------------------------------------- integration

/// One power observation for integration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PowerSample {
    pub at_ms: u64,
    pub watts: Option<f64>,
}

/// How the integrated energy was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationMethod {
    /// Trapezoidal rule over adjacent valid samples.
    Trapezoidal,
    /// No interval could be integrated.
    None,
}

/// Bounded integration result with explicit coverage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnergyIntegration {
    pub energy_joules: Option<f64>,
    pub covered_ms: u64,
    pub span_ms: u64,
    pub coverage_percent: f64,
    /// Number of integrated adjacent intervals.
    pub segments: usize,
    /// Forward gaps skipped because they exceeded the maximum.
    pub gaps: usize,
    /// Invalid or unavailable samples skipped.
    pub skipped: usize,
    /// Input was not in timestamp order and was sorted.
    pub out_of_order: bool,
    pub method: IntegrationMethod,
    pub limitations: Vec<String>,
}

/// Trapezoidal integration of bounded power samples.
///
/// Intervals longer than `max_gap_ms` are not integrated: an unobserved gap is
/// not assumed to hold the last value. Duplicate timestamps keep the last
/// observation. Non-finite or negative power is skipped and counted.
pub fn integrate_power(samples: &[PowerSample], max_gap_ms: u64) -> EnergyIntegration {
    let mut out_of_order = false;
    for pair in samples.windows(2) {
        if pair[1].at_ms < pair[0].at_ms {
            out_of_order = true;
            break;
        }
    }
    let mut ordered: Vec<PowerSample> = samples.iter().rev().take(MAX_SAMPLES).copied().collect();
    ordered.reverse();
    if out_of_order {
        ordered.sort_by_key(|sample| sample.at_ms);
    }
    // Deduplicate timestamps, keeping the last observation.
    let mut deduped: Vec<PowerSample> = Vec::with_capacity(ordered.len());
    for sample in ordered {
        if let Some(last) = deduped.last_mut()
            && last.at_ms == sample.at_ms
        {
            *last = sample;
        } else {
            deduped.push(sample);
        }
    }

    let mut energy = 0.0;
    let mut covered_ms = 0u64;
    let mut segments = 0usize;
    let mut gaps = 0usize;
    let mut skipped = 0usize;
    for pair in deduped.windows(2) {
        let (first, second) = (pair[0], pair[1]);
        let dt = second.at_ms.saturating_sub(first.at_ms);
        if dt == 0 {
            continue;
        }
        let (Some(a), Some(b)) = (
            first
                .watts
                .filter(|value| value.is_finite() && *value >= 0.0),
            second
                .watts
                .filter(|value| value.is_finite() && *value >= 0.0),
        ) else {
            skipped += 1;
            continue;
        };
        if dt > max_gap_ms {
            gaps += 1;
            continue;
        }
        energy += (a + b) / 2.0 * dt as f64 / 1_000.0;
        covered_ms += dt;
        segments += 1;
    }
    let span_ms = match (deduped.first(), deduped.last()) {
        (Some(first), Some(last)) => last.at_ms.saturating_sub(first.at_ms),
        _ => 0,
    };
    let coverage_percent = if span_ms == 0 {
        0.0
    } else {
        covered_ms as f64 / span_ms as f64 * 100.0
    };
    let mut limitations = vec![
        "Trapezoidal integration assumes linear power between adjacent samples".to_string(),
        "Only intervals within the maximum gap are integrated".to_string(),
    ];
    if out_of_order {
        limitations.push("Input was out of timestamp order and was sorted".to_string());
    }
    if gaps > 0 {
        limitations.push(format!("{gaps} unobserved gap(s) were not integrated"));
    }
    if skipped > 0 {
        limitations.push(format!(
            "{skipped} interval(s) had invalid or missing power"
        ));
    }
    if segments == 0 {
        limitations.push("No interval could be integrated".to_string());
    }
    if coverage_percent < 50.0 && segments > 0 {
        limitations.push("Observation coverage is below 50%".to_string());
    }
    EnergyIntegration {
        energy_joules: (segments > 0).then_some(energy),
        covered_ms,
        span_ms,
        coverage_percent,
        segments,
        gaps,
        skipped,
        out_of_order,
        method: if segments > 0 {
            IntegrationMethod::Trapezoidal
        } else {
            IntegrationMethod::None
        },
        limitations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_conversions_are_exact() {
        assert_eq!(PowerUnit::Milliwatts.to_watts(1_500.0), 1.5);
        assert_eq!(PowerUnit::Microwatts.to_watts(1_000_000.0), 1.0);
        assert_eq!(EnergyUnit::WattHours.to_joules(1.0), 3_600.0);
        assert_eq!(EnergyUnit::MilliwattHours.to_joules(1_000.0), 3_600.0);
        assert_eq!(EnergyUnit::Millijoules.to_joules(1_000.0), 1.0);
    }

    #[test]
    fn constant_power_integrates_to_the_analytic_energy() {
        // 10 W for 60 s = 600 J.
        let samples: Vec<PowerSample> = (0..=60)
            .map(|second| PowerSample {
                at_ms: second * 1_000,
                watts: Some(10.0),
            })
            .collect();
        let result = integrate_power(&samples, 2_000);
        assert_eq!(result.method, IntegrationMethod::Trapezoidal);
        assert!((result.energy_joules.unwrap() - 600.0).abs() < 1e-9);
        assert_eq!(result.covered_ms, 60_000);
        assert_eq!(result.span_ms, 60_000);
        assert_eq!(result.coverage_percent, 100.0);
        assert_eq!(result.gaps, 0);
    }

    #[test]
    fn linear_ramp_integrates_to_the_triangle_area() {
        // 0 -> 10 W over 10 s = 50 J.
        let mut samples = Vec::new();
        for second in 0..=10 {
            samples.push(PowerSample {
                at_ms: second * 1_000,
                watts: Some(second as f64),
            });
        }
        let result = integrate_power(&samples, 2_000);
        assert!((result.energy_joules.unwrap() - 50.0).abs() < 1e-9);
    }

    #[test]
    fn gaps_are_not_integrated_and_coverage_reports_them() {
        let samples = [
            PowerSample {
                at_ms: 0,
                watts: Some(10.0),
            },
            PowerSample {
                at_ms: 1_000,
                watts: Some(10.0),
            },
            // 99 s unobserved
            PowerSample {
                at_ms: 100_000,
                watts: Some(10.0),
            },
            PowerSample {
                at_ms: 101_000,
                watts: Some(10.0),
            },
        ];
        let result = integrate_power(&samples, 5_000);
        // Only the two 1 s intervals are integrated: 20 J.
        assert!((result.energy_joules.unwrap() - 20.0).abs() < 1e-9);
        assert_eq!(result.gaps, 1);
        assert_eq!(result.covered_ms, 2_000);
        assert_eq!(result.span_ms, 101_000);
        assert!(result.coverage_percent < 50.0);
        assert!(result.limitations.iter().any(|line| line.contains("gap")));
    }

    #[test]
    fn duplicates_invalid_values_and_order_are_handled() {
        let samples = [
            PowerSample {
                at_ms: 2_000,
                watts: Some(20.0),
            },
            PowerSample {
                at_ms: 0,
                watts: Some(10.0),
            },
            PowerSample {
                at_ms: 1_000,
                watts: Some(10.0),
            },
            PowerSample {
                at_ms: 1_000,
                watts: Some(10.0),
            },
            PowerSample {
                at_ms: 3_000,
                watts: Some(f64::NAN),
            },
        ];
        let result = integrate_power(&samples, 5_000);
        assert!(result.out_of_order);
        assert_eq!(result.skipped, 1);
        // 0..1 s: 10 J; 1..2 s: 15 J = 25 J.
        assert!((result.energy_joules.unwrap() - 25.0).abs() < 1e-9);
    }

    #[test]
    fn no_integratable_interval_is_explicit() {
        let result = integrate_power(
            &[PowerSample {
                at_ms: 1_000,
                watts: None,
            }],
            5_000,
        );
        assert_eq!(result.method, IntegrationMethod::None);
        assert!(result.energy_joules.is_none());
        assert!(
            result
                .limitations
                .iter()
                .any(|line| line.contains("No interval"))
        );
    }

    #[test]
    fn counter_semantics_distinguish_increase_reset_and_wrap() {
        assert_eq!(
            counter_delta(Some(10.0), Some(15.0), None),
            CounterOutcome::Delta { joules: 5.0 }
        );
        // A plain decrease with no documented range is an ambiguous reset.
        assert_eq!(
            counter_delta(Some(15.0), Some(2.0), None),
            CounterOutcome::Reset { ambiguous: true }
        );
        // A documented maximum near the top explains the wrap.
        assert_eq!(
            counter_delta(Some(990.0), Some(5.0), Some(1_000.0)),
            CounterOutcome::Wrapped { joules: 15.0 }
        );
        // The same decrease far from the top is not a wrap.
        assert_eq!(
            counter_delta(Some(500.0), Some(5.0), Some(1_000.0)),
            CounterOutcome::Reset { ambiguous: true }
        );
        assert_eq!(
            counter_delta(None, Some(5.0), None),
            CounterOutcome::Unavailable
        );
        assert_eq!(
            counter_delta(Some(1.0), Some(f64::NAN), None),
            CounterOutcome::Unavailable
        );
    }

    #[test]
    fn aggregation_refuses_overlapping_and_platform_mixes() {
        assert_eq!(
            aggregation_verdict(&[
                MeasurementDomain::cpu_package(),
                MeasurementDomain::gpu("g0")
            ]),
            AggregationVerdict::AllowedPartial
        );
        assert_eq!(
            aggregation_verdict(&[
                MeasurementDomain::cpu_package(),
                MeasurementDomain::cpu_subdomain("core")
            ]),
            AggregationVerdict::Overlapping {
                first: 0,
                second: 1
            }
        );
        assert_eq!(
            aggregation_verdict(&[MeasurementDomain::gpu("g0"), MeasurementDomain::gpu("g0")]),
            AggregationVerdict::Overlapping {
                first: 0,
                second: 1
            }
        );
        assert_eq!(
            aggregation_verdict(&[
                MeasurementDomain::platform(),
                MeasurementDomain::cpu_package()
            ]),
            AggregationVerdict::PlatformMixed { component: 0 }
        );
        assert_eq!(aggregation_verdict(&[]), AggregationVerdict::Empty);
    }

    #[test]
    fn unavailable_measurements_never_become_zero() {
        let measurement = Measurement::power(
            MeasurementDomain::cpu_package(),
            None,
            1_000,
            MeasurementProvenance::new("test", "none", None),
        );
        assert_eq!(
            measurement.quality,
            MeasurementQuality::TemporarilyUnavailable
        );
        assert_eq!(measurement.power_watts, None);
        assert!(!measurement.has_value());

        let invalid = Measurement::power(
            MeasurementDomain::cpu_package(),
            Some(f64::INFINITY),
            1_000,
            MeasurementProvenance::new("test", "none", None),
        );
        assert_eq!(invalid.quality, MeasurementQuality::Invalid);
        assert_eq!(invalid.power_watts, None);

        let counter = Measurement::energy_counter(
            MeasurementDomain::cpu_package(),
            Some(12.0),
            1_000,
            MeasurementProvenance::new("rapl", "powercap", None),
        );
        assert_eq!(counter.kind, MeasurementKind::CumulativeEnergyCounter);
        assert!(counter.has_value());
    }

    #[test]
    fn availability_mapping_never_upgrades_a_state() {
        assert_eq!(
            MeasurementQuality::from_availability(Availability::Available),
            MeasurementQuality::DirectlyObserved
        );
        assert_eq!(
            MeasurementQuality::from_availability(Availability::PermissionRestricted),
            MeasurementQuality::PermissionRestricted
        );
        assert_eq!(
            MeasurementQuality::from_availability(Availability::InvalidReading),
            MeasurementQuality::Invalid
        );
        assert_eq!(
            MeasurementQuality::from_availability(Availability::NotSampled),
            MeasurementQuality::InsufficientCoverage
        );
    }
}
