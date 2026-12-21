//! Versioned behavioral profiles with robust, context-aware statistics.
//!
//! A profile describes how one metric of one component behaved during a
//! documented observation period under a transparently classified workload and
//! power context. It is built from explicit observations (including missing
//! ones), never from an assumed distribution, and it carries qualitative
//! confidence plus its limitations.
//!
//! Normal behavior is never silently redefined: a significantly shifted
//! observation set becomes an explicit [`ProfileLifecycle::CandidateDrift`],
//! which an analyst may confirm, invalidate or supersede.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::snapshot::Snapshot;

/// Version of the persisted profile document.
pub const FORMAT_VERSION: u32 = 1;
/// Below this many valid observations no profile is formed.
pub const MIN_OBSERVATIONS: u64 = 10;
/// Above this many valid observations a first profile may be established.
pub const MIN_ESTABLISHED: u64 = 30;
/// Maximum observations considered in one build.
pub const MAX_SAMPLES: usize = 200_000;
/// Maximum limitations recorded.
pub const MAX_LIMITATIONS: usize = 16;
/// Robust z-score at which a shift is exposed as a drift candidate.
pub const DRIFT_ROBUST_Z: f64 = 3.0;
/// EWMA smoothing factor.
pub const EWMA_ALPHA: f64 = 0.2;
/// MAD-to-standard-deviation consistency factor for normal distributions.
pub const MAD_SCALE: f64 = 1.4826;
/// IQR-to-standard-deviation consistency factor for normal distributions.
pub const IQR_SCALE: f64 = 1.349;

/// Transparent, measurement-based workload context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadContext {
    Idle,
    CpuHeavy,
    GpuHeavy,
    StorageActive,
    MemoryIntensive,
    Mixed,
    Unknown,
}

impl WorkloadContext {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::CpuHeavy => "cpu_heavy",
            Self::GpuHeavy => "gpu_heavy",
            Self::StorageActive => "storage_active",
            Self::MemoryIntensive => "memory_intensive",
            Self::Mixed => "mixed",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a persisted slug; unknown values degrade to `Unknown` rather than
    /// guessing a context.
    pub fn from_slug(value: &str) -> Self {
        match value {
            "idle" => Self::Idle,
            "cpu_heavy" => Self::CpuHeavy,
            "gpu_heavy" => Self::GpuHeavy,
            "storage_active" => Self::StorageActive,
            "memory_intensive" => Self::MemoryIntensive,
            "mixed" => Self::Mixed,
            _ => Self::Unknown,
        }
    }
}

/// Power-source context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerContext {
    Ac,
    Battery,
    Unknown,
}

impl PowerContext {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Ac => "ac",
            Self::Battery => "battery",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_slug(value: &str) -> Self {
        match value {
            "ac" => Self::Ac,
            "battery" => Self::Battery,
            _ => Self::Unknown,
        }
    }
}

/// Classification thresholds, documented so the decision is inspectable.
pub const CPU_HEAVY_PERCENT: f64 = 70.0;
pub const GPU_HEAVY_PERCENT: f64 = 70.0;
pub const STORAGE_ACTIVE_BYTES_PER_SEC: f64 = 50.0 * 1024.0 * 1024.0;
pub const STORAGE_ACTIVE_UTILIZATION_PERCENT: f64 = 70.0;
pub const MEMORY_INTENSIVE_USED_PERCENT: f64 = 85.0;
pub const MEMORY_INTENSIVE_PRESSURE_AVG10: f64 = 10.0;
pub const IDLE_CPU_PERCENT: f64 = 10.0;

/// Classify the workload from available measurements only.
///
/// A metric that is unavailable contributes nothing; it is not treated as
/// zero. Multiple simultaneous signals become `Mixed`, and no signal with
/// usable CPU data becomes `Idle` only when CPU utilization is genuinely low.
pub fn classify_workload(snapshot: &Snapshot) -> WorkloadContext {
    let mut signals = BTreeSet::new();
    let mut idle_candidate = false;
    match snapshot
        .cpu
        .total_usage_percent
        .filter(|value| value.is_finite())
    {
        Some(usage) if usage >= CPU_HEAVY_PERCENT => {
            signals.insert(WorkloadContext::CpuHeavy);
        }
        Some(usage) if usage <= IDLE_CPU_PERCENT => idle_candidate = true,
        _ => {}
    }
    if snapshot.gpus.iter().any(|gpu| {
        gpu.utilization_percent
            .is_some_and(|value| value >= GPU_HEAVY_PERCENT)
    }) {
        signals.insert(WorkloadContext::GpuHeavy);
    }
    let storage_busy = snapshot.disks.iter().any(|disk| {
        let throughput =
            disk.read_bytes_per_sec.unwrap_or(0.0) + disk.write_bytes_per_sec.unwrap_or(0.0);
        throughput >= STORAGE_ACTIVE_BYTES_PER_SEC
            || disk
                .utilization_percent
                .is_some_and(|value| value >= STORAGE_ACTIVE_UTILIZATION_PERCENT)
    });
    if storage_busy {
        signals.insert(WorkloadContext::StorageActive);
    }
    let memory_used_percent = snapshot
        .memory
        .used_bytes
        .filter(|_| snapshot.memory.total_bytes > 0)
        .map(|used| used as f64 / snapshot.memory.total_bytes as f64 * 100.0);
    if memory_used_percent.is_some_and(|value| value >= MEMORY_INTENSIVE_USED_PERCENT)
        || snapshot
            .memory
            .pressure_some_avg10
            .is_some_and(|value| value >= MEMORY_INTENSIVE_PRESSURE_AVG10)
    {
        signals.insert(WorkloadContext::MemoryIntensive);
    }
    match signals.len() {
        0 if idle_candidate => WorkloadContext::Idle,
        0 => WorkloadContext::Unknown,
        1 => *signals.iter().next().expect("one signal"),
        _ => WorkloadContext::Mixed,
    }
}

/// Classify the power source from actually reported battery/AC data.
pub fn classify_power(snapshot: &Snapshot) -> PowerContext {
    if snapshot
        .batteries
        .iter()
        .any(|battery| battery.ac_online == Some(false))
    {
        PowerContext::Battery
    } else if snapshot
        .batteries
        .iter()
        .any(|battery| battery.ac_online == Some(true))
    {
        PowerContext::Ac
    } else {
        PowerContext::Unknown
    }
}

/// Context-aware profile key. Two profiles are only comparable when every
/// field matches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProfileKey {
    pub component_id: String,
    pub metric_id: String,
    pub unit: String,
    pub workload: WorkloadContext,
    pub power: PowerContext,
}

impl ProfileKey {
    pub fn new(
        component_id: impl Into<String>,
        metric_id: impl Into<String>,
        unit: impl Into<String>,
        workload: WorkloadContext,
        power: PowerContext,
    ) -> Self {
        Self {
            component_id: component_id.into(),
            metric_id: metric_id.into(),
            unit: unit.into(),
            workload,
            power,
        }
    }

    pub fn label(&self) -> String {
        format!(
            "{} · {} · {} · {} · {}",
            self.component_id,
            self.metric_id,
            self.unit,
            self.workload.slug(),
            self.power.slug()
        )
    }
}

/// One observation; `None` is an explicit missing value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileObservation {
    pub at_ms: u64,
    pub value: Option<f64>,
}

impl ProfileObservation {
    pub fn new(at_ms: u64, value: Option<f64>) -> Self {
        Self { at_ms, value }
    }
}

/// Robust statistical summary. All percentiles use nearest rank without
/// interpolation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RobustSummary {
    /// Observations considered (valid + missing).
    pub samples: u64,
    pub valid: u64,
    pub missing: u64,
    /// `valid / samples * 100`, or 0 when there are no observations.
    pub coverage_percent: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub median: Option<f64>,
    /// Raw median absolute deviation (not scaled).
    pub mad: Option<f64>,
    pub iqr: Option<f64>,
    pub p05: Option<f64>,
    pub p95: Option<f64>,
    /// Exponentially weighted mean over chronological valid observations.
    pub ewma: Option<f64>,
    /// True when every valid observation had the same value.
    pub zero_variance: bool,
    /// Spread estimate used for drift: MAD scaled to sigma, else IQR scaled,
    /// else `None` for zero variance / no data.
    pub effective_scale: Option<f64>,
}

impl RobustSummary {
    pub fn empty() -> Self {
        Self {
            samples: 0,
            valid: 0,
            missing: 0,
            coverage_percent: 0.0,
            min: None,
            max: None,
            mean: None,
            median: None,
            mad: None,
            iqr: None,
            p05: None,
            p95: None,
            ewma: None,
            zero_variance: false,
            effective_scale: None,
        }
    }

    /// Compute from observations already ordered chronologically.
    fn compute(ordered: &[ProfileObservation]) -> Self {
        let mut values = Vec::new();
        let mut missing = 0u64;
        let mut ewma: Option<f64> = None;
        for observation in ordered {
            match observation.value.filter(|value| value.is_finite()) {
                Some(value) => {
                    values.push(value);
                    ewma = Some(match ewma {
                        Some(previous) => EWMA_ALPHA * value + (1.0 - EWMA_ALPHA) * previous,
                        None => value,
                    });
                }
                None => missing = missing.saturating_add(1),
            }
        }
        let samples = ordered.len() as u64;
        let valid = values.len() as u64;
        if values.is_empty() {
            return Self {
                samples,
                valid: 0,
                missing,
                coverage_percent: 0.0,
                ..Self::empty()
            };
        }
        values.sort_by(f64::total_cmp);
        let min = values.first().copied();
        let max = values.last().copied();
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let median = percentile(&values, 0.5);
        let p25 = percentile(&values, 0.25);
        let p75 = percentile(&values, 0.75);
        let p05 = percentile(&values, 0.05);
        let p95 = percentile(&values, 0.95);
        let mad = median.map(|median| {
            let mut deviations: Vec<f64> =
                values.iter().map(|value| (value - median).abs()).collect();
            deviations.sort_by(f64::total_cmp);
            percentile(&deviations, 0.5).unwrap_or(0.0)
        });
        let iqr = match (p25, p75) {
            (Some(p25), Some(p75)) => Some(p75 - p25),
            _ => None,
        };
        let zero_variance = min == max;
        let effective_scale = if zero_variance {
            None
        } else {
            mad.filter(|mad| *mad > 0.0)
                .map(|mad| mad * MAD_SCALE)
                .or_else(|| iqr.filter(|iqr| *iqr > 0.0).map(|iqr| iqr / IQR_SCALE))
        };
        Self {
            samples,
            valid,
            missing,
            coverage_percent: valid as f64 / samples as f64 * 100.0,
            min,
            max,
            mean: Some(mean),
            median,
            mad,
            iqr,
            p05,
            p95,
            ewma,
            zero_variance,
            effective_scale,
        }
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((sorted.len() as f64 * fraction).ceil() as usize).clamp(1, sorted.len());
    Some(sorted[rank - 1])
}

/// Qualitative confidence. No numerical probability is claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceLevel {
    Insufficient,
    Low,
    Medium,
    High,
}

impl ConfidenceLevel {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Insufficient => "insufficient",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Explicit reason a confidence level is not higher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceReason {
    FewSamples,
    LowCoverage,
    ZeroVariance,
    ShortPeriod,
    MissingWorkloadContext,
    NoBaseline,
    DriftCandidate,
}

impl ConfidenceReason {
    pub fn slug(self) -> &'static str {
        match self {
            Self::FewSamples => "few_samples",
            Self::LowCoverage => "low_coverage",
            Self::ZeroVariance => "zero_variance",
            Self::ShortPeriod => "short_period",
            Self::MissingWorkloadContext => "missing_workload_context",
            Self::NoBaseline => "no_baseline",
            Self::DriftCandidate => "drift_candidate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confidence {
    pub level: ConfidenceLevel,
    pub reasons: Vec<ConfidenceReason>,
}

impl Confidence {
    fn evaluate(
        summary: &RobustSummary,
        period_ms: u64,
        workload: WorkloadContext,
        has_baseline: bool,
        drift: bool,
    ) -> Self {
        let mut reasons = Vec::new();
        if summary.valid < MIN_ESTABLISHED {
            reasons.push(ConfidenceReason::FewSamples);
        }
        if summary.coverage_percent < 90.0 {
            reasons.push(ConfidenceReason::LowCoverage);
        }
        if summary.zero_variance {
            reasons.push(ConfidenceReason::ZeroVariance);
        }
        if period_ms < 60_000 {
            reasons.push(ConfidenceReason::ShortPeriod);
        }
        if workload == WorkloadContext::Unknown || workload == WorkloadContext::Mixed {
            reasons.push(ConfidenceReason::MissingWorkloadContext);
        }
        if !has_baseline {
            reasons.push(ConfidenceReason::NoBaseline);
        }
        if drift {
            reasons.push(ConfidenceReason::DriftCandidate);
        }
        let level = if summary.valid < MIN_OBSERVATIONS {
            ConfidenceLevel::Insufficient
        } else if summary.valid >= 200
            && summary.coverage_percent >= 90.0
            && period_ms >= 60_000
            && !matches!(workload, WorkloadContext::Unknown | WorkloadContext::Mixed)
        {
            ConfidenceLevel::High
        } else if summary.valid >= 50 && summary.coverage_percent >= 70.0 {
            ConfidenceLevel::Medium
        } else {
            ConfidenceLevel::Low
        };
        Self { level, reasons }
    }
}

/// Explicit profile state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileLifecycle {
    InsufficientObservations,
    Initial,
    Established,
    CandidateDrift,
    ConfirmedChange,
    Superseded,
    Invalidated,
}

impl ProfileLifecycle {
    pub fn slug(self) -> &'static str {
        match self {
            Self::InsufficientObservations => "insufficient_observations",
            Self::Initial => "initial",
            Self::Established => "established",
            Self::CandidateDrift => "candidate_drift",
            Self::ConfirmedChange => "confirmed_change",
            Self::Superseded => "superseded",
            Self::Invalidated => "invalidated",
        }
    }

    /// Terminal states are never overwritten by a build.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Superseded | Self::Invalidated)
    }
}

/// Direction of an observed shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftDirection {
    Increased,
    Decreased,
}

impl DriftDirection {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Increased => "increased",
            Self::Decreased => "decreased",
        }
    }
}

/// Explicit drift candidate; not a diagnosis and not an automatic baseline
/// update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriftCandidate {
    pub baseline_revision: u32,
    pub baseline_median: f64,
    pub current_median: f64,
    pub delta: f64,
    pub robust_z: Option<f64>,
    pub threshold: f64,
    pub direction: DriftDirection,
    pub explanation: String,
}

/// One versioned behavioral profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehavioralProfile {
    pub format_version: u32,
    pub key: ProfileKey,
    pub revision: u32,
    pub created_at_ms: u64,
    pub period_start_ms: u64,
    pub period_end_ms: u64,
    pub summary: RobustSummary,
    pub confidence: Confidence,
    pub lifecycle: ProfileLifecycle,
    pub baseline_revision: Option<u32>,
    pub drift: Option<DriftCandidate>,
    pub limitations: Vec<String>,
    pub app_version: String,
}

impl BehavioralProfile {
    /// Build a profile from observations. Ordering is normalized by timestamp;
    /// only the most recent [`MAX_SAMPLES`] are considered when oversized.
    pub fn build(
        key: ProfileKey,
        observations: &[ProfileObservation],
        baseline: Option<&BehavioralProfile>,
    ) -> Self {
        let mut limitations = Vec::new();
        let mut indexed: Vec<(u64, usize, ProfileObservation)> = observations
            .iter()
            .enumerate()
            .map(|(index, observation)| (observation.at_ms, index, *observation))
            .collect();
        indexed.sort_by_key(|(at_ms, index, _)| (*at_ms, *index));
        if indexed.len() > MAX_SAMPLES {
            let omitted = indexed.len() - MAX_SAMPLES;
            indexed.drain(..omitted);
            limitations.push(format!(
                "Observation limit reached; {omitted} oldest observations were not considered"
            ));
        }
        let ordered: Vec<ProfileObservation> = indexed
            .iter()
            .map(|(_, _, observation)| *observation)
            .collect();
        let non_finite = ordered
            .iter()
            .filter(|observation| observation.value.is_some_and(|value| !value.is_finite()))
            .count() as u64;
        if non_finite > 0 {
            limitations.push(format!(
                "{non_finite} non-finite observation(s) were treated as missing"
            ));
        }
        let summary = RobustSummary::compute(&ordered);
        let period_start_ms = ordered
            .first()
            .map(|observation| observation.at_ms)
            .unwrap_or(0);
        let period_end_ms = ordered
            .last()
            .map(|observation| observation.at_ms)
            .unwrap_or(0);
        let period_ms = period_end_ms.saturating_sub(period_start_ms);

        let baseline = baseline.filter(|baseline| baseline.key == key);
        let drift = baseline.and_then(|baseline| drift_candidate(baseline, &summary));
        let lifecycle = if summary.valid < MIN_OBSERVATIONS {
            ProfileLifecycle::InsufficientObservations
        } else if drift.is_some() {
            ProfileLifecycle::CandidateDrift
        } else if baseline.is_none() {
            if summary.valid >= MIN_ESTABLISHED {
                ProfileLifecycle::Established
            } else {
                ProfileLifecycle::Initial
            }
        } else {
            ProfileLifecycle::Established
        };
        let confidence = Confidence::evaluate(
            &summary,
            period_ms,
            key.workload,
            baseline.is_some(),
            drift.is_some(),
        );
        Self {
            format_version: FORMAT_VERSION,
            revision: baseline
                .map(|baseline| baseline.revision.saturating_add(1))
                .unwrap_or(1),
            baseline_revision: baseline.map(|baseline| baseline.revision),
            key,
            created_at_ms: period_end_ms,
            period_start_ms,
            period_end_ms,
            summary,
            confidence,
            lifecycle,
            drift,
            limitations,
            app_version: crate::VERSION.to_string(),
        }
    }

    pub fn canonical_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn digest(&self) -> Result<String, serde_json::Error> {
        let canonical = self.canonical_json()?;
        let mut hasher = Sha256::new();
        hasher.update(canonical.as_bytes());
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let profile: Self = serde_json::from_str(json)?;
        if profile.format_version > FORMAT_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported behavioral profile version {}",
                profile.format_version
            )));
        }
        Ok(profile)
    }

    /// Mark a candidate as an accepted change. Returns false when there is no
    /// candidate to confirm.
    pub fn confirm_drift(&mut self) -> bool {
        if self.lifecycle != ProfileLifecycle::CandidateDrift {
            return false;
        }
        self.lifecycle = ProfileLifecycle::ConfirmedChange;
        true
    }

    /// Reject this profile; it must not be used as a baseline afterwards.
    pub fn invalidate(&mut self) {
        self.lifecycle = ProfileLifecycle::Invalidated;
    }

    /// Mark this revision as replaced by a newer one.
    pub fn supersede(&mut self) {
        self.lifecycle = ProfileLifecycle::Superseded;
    }

    pub fn is_usable_baseline(&self) -> bool {
        matches!(
            self.lifecycle,
            ProfileLifecycle::Initial
                | ProfileLifecycle::Established
                | ProfileLifecycle::ConfirmedChange
        )
    }

    /// Compare with another profile of the same component/metric/context.
    pub fn compare(&self, other: &Self) -> ProfileComparison {
        let mut incompatibilities = Vec::new();
        if self.format_version != other.format_version {
            incompatibilities.push(ProfileIncompatibility::DifferentFormat);
        }
        if self.key.component_id != other.key.component_id {
            incompatibilities.push(ProfileIncompatibility::DifferentComponent);
        }
        if self.key.metric_id != other.key.metric_id {
            incompatibilities.push(ProfileIncompatibility::DifferentMetric);
        }
        if self.key.unit != other.key.unit {
            incompatibilities.push(ProfileIncompatibility::DifferentUnit);
        }
        if self.key.workload != other.key.workload {
            incompatibilities.push(ProfileIncompatibility::DifferentWorkload);
        }
        if self.key.power != other.key.power {
            incompatibilities.push(ProfileIncompatibility::DifferentPower);
        }
        let compatible = incompatibilities.is_empty();
        let median_delta = match (self.summary.median, other.summary.median) {
            (Some(baseline), Some(candidate)) => Some(candidate - baseline),
            _ => None,
        };
        let relative_median_change = match (self.summary.median, median_delta) {
            (Some(baseline), Some(delta)) if baseline != 0.0 => Some(delta / baseline * 100.0),
            _ => None,
        };
        let mad_ratio = match (self.summary.mad, other.summary.mad) {
            (Some(baseline), Some(candidate)) if baseline > 0.0 => Some(candidate / baseline),
            _ => None,
        };
        ProfileComparison {
            compatible,
            incompatibilities,
            median_delta,
            relative_median_change,
            mad_ratio,
            coverage_delta: Some(other.summary.coverage_percent - self.summary.coverage_percent),
        }
    }
}

fn drift_candidate(
    baseline: &BehavioralProfile,
    summary: &RobustSummary,
) -> Option<DriftCandidate> {
    if !baseline.is_usable_baseline() || baseline.lifecycle == ProfileLifecycle::ConfirmedChange {
        // A confirmed change is the new accepted normal; do not re-flag it.
        return None;
    }
    let baseline_median = baseline.summary.median?;
    let current_median = summary.median?;
    let delta = current_median - baseline_median;
    let direction = if delta >= 0.0 {
        DriftDirection::Increased
    } else {
        DriftDirection::Decreased
    };
    match baseline.summary.effective_scale {
        Some(scale) if scale > 0.0 => {
            let robust_z = delta.abs() / scale;
            (robust_z >= DRIFT_ROBUST_Z).then(|| DriftCandidate {
                baseline_revision: baseline.revision,
                baseline_median,
                current_median,
                delta,
                robust_z: Some(robust_z),
                threshold: DRIFT_ROBUST_Z,
                direction,
                explanation: format!(
                    "median shifted by {delta:.6} ({robust_z:.2} robust sigma, threshold {DRIFT_ROBUST_Z})"
                ),
            })
        }
        _ if baseline.summary.zero_variance && delta.abs() > f64::EPSILON => Some(DriftCandidate {
            baseline_revision: baseline.revision,
            baseline_median,
            current_median,
            delta,
            robust_z: None,
            threshold: DRIFT_ROBUST_Z,
            direction,
            explanation: "baseline had zero variance; any sustained difference is a candidate"
                .to_string(),
        }),
        _ => None,
    }
}

/// One reason two profiles cannot be meaningfully compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileIncompatibility {
    DifferentFormat,
    DifferentComponent,
    DifferentMetric,
    DifferentUnit,
    DifferentWorkload,
    DifferentPower,
}

impl ProfileIncompatibility {
    pub fn slug(self) -> &'static str {
        match self {
            Self::DifferentFormat => "different_format",
            Self::DifferentComponent => "different_component",
            Self::DifferentMetric => "different_metric",
            Self::DifferentUnit => "different_unit",
            Self::DifferentWorkload => "different_workload",
            Self::DifferentPower => "different_power",
        }
    }
}

/// Deterministic comparison result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileComparison {
    pub compatible: bool,
    pub incompatibilities: Vec<ProfileIncompatibility>,
    pub median_delta: Option<f64>,
    pub relative_median_change: Option<f64>,
    pub mad_ratio: Option<f64>,
    pub coverage_delta: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::snapshot::{BatterySample, DiskSample, GpuSample, MemorySample};

    fn observations(values: &[Option<f64>]) -> Vec<ProfileObservation> {
        values
            .iter()
            .enumerate()
            .map(|(index, value)| ProfileObservation::new(index as u64 * 1_000, *value))
            .collect()
    }

    fn key() -> ProfileKey {
        ProfileKey::new(
            "cpu:package:0",
            "cpu.usage.total",
            "percent",
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        )
    }

    #[test]
    fn robust_statistics_are_independently_correct() {
        let values = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 100.0];
        let summary = RobustSummary::compute(
            &values
                .iter()
                .enumerate()
                .map(|(index, value)| ProfileObservation::new(index as u64 * 1_000, Some(*value)))
                .collect::<Vec<_>>(),
        );
        assert_eq!(summary.samples, 10);
        assert_eq!(summary.valid, 10);
        assert_eq!(summary.missing, 0);
        assert_eq!(summary.coverage_percent, 100.0);
        assert_eq!(summary.min, Some(1.0));
        assert_eq!(summary.max, Some(100.0));
        // Nearest rank, no interpolation: p50 is the 5th value.
        assert_eq!(summary.median, Some(5.0));
        assert_eq!(summary.p05, Some(1.0));
        assert_eq!(summary.p95, Some(100.0));
        // p25 = 3rd value, p75 = 8th value.
        assert_eq!(summary.iqr, Some(8.0 - 3.0));
        // Deviations from 5: [4,3,2,1,0,1,2,3,4,95] -> median 2.5.
        assert_eq!(summary.mad, Some(2.0));
        assert_eq!(summary.mean, Some(14.5));
        assert!(!summary.zero_variance);
        assert_eq!(summary.effective_scale, Some(2.0 * MAD_SCALE));
    }

    #[test]
    fn sparse_missing_and_non_finite_observations_are_explicit() {
        let summary = RobustSummary::compute(&observations(&[
            Some(1.0),
            None,
            Some(f64::NAN),
            Some(3.0),
            Some(f64::INFINITY),
        ]));
        assert_eq!(summary.samples, 5);
        assert_eq!(summary.valid, 2);
        assert_eq!(summary.missing, 3);
        assert!((summary.coverage_percent - 40.0).abs() < f64::EPSILON);
        assert_eq!(summary.median, Some(1.0));

        let flat = RobustSummary::compute(&observations(&[Some(4.0), Some(4.0)]));
        assert!(flat.zero_variance);
        assert_eq!(flat.effective_scale, None);

        let empty = RobustSummary::compute(&[]);
        assert_eq!(empty, RobustSummary::empty());
    }

    #[test]
    fn ewma_is_chronological_and_alpha_weighted() {
        let summary = RobustSummary::compute(&observations(&[Some(10.0), Some(20.0)]));
        // 0.2*20 + 0.8*10 = 12
        assert!((summary.ewma.unwrap() - 12.0).abs() < 1e-9);
    }

    #[test]
    fn workload_and_power_contexts_use_only_available_measurements() {
        let idle = Snapshot {
            cpu: crate::model::snapshot::CpuSample {
                total_usage_percent: Some(3.0),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(classify_workload(&idle), WorkloadContext::Idle);
        assert_eq!(classify_power(&idle), PowerContext::Unknown);

        let busy = Snapshot {
            cpu: crate::model::snapshot::CpuSample {
                total_usage_percent: Some(90.0),
                ..Default::default()
            },
            gpus: vec![GpuSample {
                utilization_percent: Some(80.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(classify_workload(&busy), WorkloadContext::Mixed);

        let storage = Snapshot {
            disks: vec![DiskSample {
                read_bytes_per_sec: Some(60.0 * 1024.0 * 1024.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(classify_workload(&storage), WorkloadContext::StorageActive);

        let memory = Snapshot {
            memory: MemorySample {
                total_bytes: 100,
                used_bytes: Some(90),
                pressure_some_avg10: Some(1.0),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(classify_workload(&memory), WorkloadContext::MemoryIntensive);

        let battery = Snapshot {
            batteries: vec![BatterySample {
                ac_online: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(classify_power(&battery), PowerContext::Battery);

        let gpu_only = Snapshot {
            gpus: vec![GpuSample {
                utilization_percent: Some(90.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(classify_workload(&gpu_only), WorkloadContext::GpuHeavy);
    }

    #[test]
    fn hardware_metric_categories_keep_units_and_contexts() {
        let categories = [
            (
                "gpu:0000:01:00.0",
                "gpu.utilization",
                "percent",
                WorkloadContext::GpuHeavy,
                PowerContext::Ac,
                40.0,
            ),
            (
                "system",
                "memory.used.percent",
                "percent",
                WorkloadContext::MemoryIntensive,
                PowerContext::Ac,
                70.0,
            ),
            (
                "storage:nvme0n1",
                "disk.latency_ms",
                "ms",
                WorkloadContext::StorageActive,
                PowerContext::Ac,
                2.0,
            ),
            (
                "battery:BAT0",
                "battery.charge.percent",
                "percent",
                WorkloadContext::Idle,
                PowerContext::Battery,
                80.0,
            ),
            (
                "thermal:0",
                "cpu.temperature",
                "celsius",
                WorkloadContext::CpuHeavy,
                PowerContext::Ac,
                55.0,
            ),
            (
                "cpu:package:0",
                "cpu.power",
                "W",
                WorkloadContext::CpuHeavy,
                PowerContext::Ac,
                35.0,
            ),
        ];
        let mut profiles = Vec::new();
        for (component, metric, unit, workload, power, base) in categories {
            let key = ProfileKey::new(component, metric, unit, workload, power);
            let values: Vec<ProfileObservation> = (0..40)
                .map(|index| {
                    ProfileObservation::new(index * 1_000, Some(base + (index % 5) as f64))
                })
                .collect();
            let profile = BehavioralProfile::build(key.clone(), &values, None);
            assert_eq!(profile.key, key);
            assert_eq!(profile.summary.valid, 40);
            assert_eq!(profile.summary.samples, 40);
            assert!(profile.summary.median.is_some());
            assert!(
                profile
                    .confidence
                    .reasons
                    .contains(&ConfidenceReason::NoBaseline)
            );
            assert_eq!(
                BehavioralProfile::from_json(&profile.canonical_json().unwrap()).unwrap(),
                profile
            );
            profiles.push(profile);
        }
        // Profiles of different metrics/contexts are never compared as if
        // they measured the same thing.
        for (index, first) in profiles.iter().enumerate() {
            for second in profiles.iter().skip(index + 1) {
                let comparison = first.compare(second);
                assert!(
                    !comparison.compatible,
                    "{} vs {}",
                    first.key.metric_id, second.key.metric_id
                );
            }
        }
    }

    #[test]
    fn lifecycle_moves_from_insufficient_to_initial_and_established() {
        let few = BehavioralProfile::build(key(), &observations(&[Some(1.0); 5]), None);
        assert_eq!(few.lifecycle, ProfileLifecycle::InsufficientObservations);
        assert_eq!(few.confidence.level, ConfidenceLevel::Insufficient);
        assert_eq!(few.revision, 1);

        let initial = BehavioralProfile::build(key(), &observations(&[Some(1.0); 20]), None);
        assert_eq!(initial.lifecycle, ProfileLifecycle::Initial);

        let established = BehavioralProfile::build(key(), &observations(&[Some(1.0); 40]), None);
        assert_eq!(established.lifecycle, ProfileLifecycle::Established);
        assert_eq!(established.baseline_revision, None);
    }

    #[test]
    fn drift_is_a_candidate_until_explicitly_confirmed() {
        // Varied baseline so MAD is non-zero.
        let baseline_values: Vec<Option<f64>> = (0..60)
            .map(|index| Some(10.0 + (index % 5) as f64))
            .collect();
        let baseline = BehavioralProfile::build(key(), &observations(&baseline_values), None);
        assert_eq!(baseline.lifecycle, ProfileLifecycle::Established);
        let shifted =
            BehavioralProfile::build(key(), &observations(&[Some(40.0); 60]), Some(&baseline));
        assert_eq!(shifted.lifecycle, ProfileLifecycle::CandidateDrift);
        assert_eq!(shifted.revision, 2);
        assert_eq!(shifted.baseline_revision, Some(1));
        let drift = shifted.drift.clone().unwrap();
        assert_eq!(drift.direction, DriftDirection::Increased);
        assert!(drift.robust_z.unwrap() >= DRIFT_ROBUST_Z);
        assert!(
            shifted
                .confidence
                .reasons
                .contains(&ConfidenceReason::DriftCandidate)
        );

        let mut confirmed = shifted.clone();
        assert!(confirmed.confirm_drift());
        assert_eq!(confirmed.lifecycle, ProfileLifecycle::ConfirmedChange);
        assert!(!confirmed.confirm_drift());
        // A confirmed change is accepted as the new baseline.
        let next =
            BehavioralProfile::build(key(), &observations(&[Some(40.0); 60]), Some(&confirmed));
        assert_eq!(next.lifecycle, ProfileLifecycle::Established);
        assert!(next.drift.is_none());

        let mut invalidated = shifted.clone();
        invalidated.invalidate();
        assert_eq!(invalidated.lifecycle, ProfileLifecycle::Invalidated);
        assert!(!invalidated.is_usable_baseline());
        let mut superseded = shifted;
        superseded.supersede();
        assert_eq!(superseded.lifecycle, ProfileLifecycle::Superseded);
    }

    #[test]
    fn zero_variance_baseline_still_exposes_a_shift() {
        let baseline = BehavioralProfile::build(key(), &observations(&[Some(5.0); 40]), None);
        assert!(baseline.summary.zero_variance);
        let shifted =
            BehavioralProfile::build(key(), &observations(&[Some(6.0); 40]), Some(&baseline));
        assert_eq!(shifted.lifecycle, ProfileLifecycle::CandidateDrift);
        assert_eq!(shifted.drift.unwrap().robust_z, None);
    }

    #[test]
    fn comparison_refuses_incompatible_keys() {
        let first = BehavioralProfile::build(key(), &observations(&[Some(1.0); 40]), None);
        let same = BehavioralProfile::build(key(), &observations(&[Some(2.0); 40]), None);
        let comparison = first.compare(&same);
        assert!(comparison.compatible);
        assert_eq!(comparison.median_delta, Some(1.0));

        let other = BehavioralProfile::build(
            ProfileKey::new(
                "gpu:0000:01:00.0",
                "gpu.utilization",
                "percent",
                WorkloadContext::GpuHeavy,
                PowerContext::Ac,
            ),
            &observations(&[Some(2.0); 40]),
            None,
        );
        let comparison = first.compare(&other);
        assert!(!comparison.compatible);
        assert!(
            comparison
                .incompatibilities
                .contains(&ProfileIncompatibility::DifferentComponent)
        );
        assert!(
            comparison
                .incompatibilities
                .contains(&ProfileIncompatibility::DifferentWorkload)
        );
        assert_eq!(comparison.median_delta, Some(1.0));
    }

    #[test]
    fn profile_round_trips_and_refuses_a_future_format() {
        let profile = BehavioralProfile::build(key(), &observations(&[Some(1.0); 40]), None);
        let json = profile.canonical_json().unwrap();
        assert_eq!(BehavioralProfile::from_json(&json).unwrap(), profile);
        assert_eq!(profile.digest().unwrap().len(), 64);
        let future = json.replace(
            &format!("\"format_version\":{FORMAT_VERSION}"),
            "\"format_version\":99",
        );
        assert!(BehavioralProfile::from_json(&future).is_err());
    }

    #[test]
    fn oversized_observation_sets_are_bounded_and_counted() {
        let values: Vec<Option<f64>> = (0..(MAX_SAMPLES + 5))
            .map(|index| Some(index as f64))
            .collect();
        let profile = BehavioralProfile::build(key(), &observations(&values), None);
        assert_eq!(profile.summary.samples, MAX_SAMPLES as u64);
        assert!(profile.limitations[0].contains("Observation limit"));
    }
}
