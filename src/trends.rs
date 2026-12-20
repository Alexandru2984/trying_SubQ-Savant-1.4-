//! Longitudinal behavioral trends.
//!
//! Trends are derived deterministically from the persisted behavioral profile
//! revisions (schema v13) rather than stored again: a trend is a bounded view
//! of evidence that can always be rebuilt, so it cannot grow without limit or
//! drift from its source. Configuration changes are attached as explicit
//! **temporal associations only**; they are never presented as causes.

use serde::{Deserialize, Serialize};

use crate::configuration::{ChangeCategory, ChangeCertainty, ConfigurationDiff};
use crate::profile::{
    BehavioralProfile, ConfidenceLevel, ProfileKey, ProfileLifecycle, WorkloadContext,
};

/// Maximum revisions considered in one trend.
pub const MAX_TREND_POINTS: usize = 1_000;
/// Consecutive shifted revisions required before a change is persistent.
pub const PERSISTENT_REVISIONS: usize = 3;
/// Robust sigma threshold for a shifted revision.
pub const SHIFT_SIGMA: f64 = 3.0;
/// Maximum configuration markers attached to one trend.
pub const MAX_CONFIGURATION_MARKERS: usize = 100;

/// Overall direction of the latest accepted median relative to the reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendDirection {
    Rising,
    Falling,
    Flat,
    Unknown,
}

impl TrendDirection {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Rising => "rising",
            Self::Falling => "falling",
            Self::Flat => "flat",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether an observed shift lasted or was a short deviation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendState {
    /// Fewer than two usable revisions.
    Insufficient,
    /// No revision beyond the shift threshold.
    Stable,
    /// One or two consecutive shifted revisions.
    TemporaryDeviation,
    /// At least [`PERSISTENT_REVISIONS`] consecutive shifted revisions.
    PersistentChange,
}

impl TrendState {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Insufficient => "insufficient",
            Self::Stable => "stable",
            Self::TemporaryDeviation => "temporary_deviation",
            Self::PersistentChange => "persistent_change",
        }
    }
}

/// One revision rendered for a trend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrendPoint {
    pub revision: u32,
    pub at_ms: u64,
    pub median: Option<f64>,
    pub mad: Option<f64>,
    pub coverage_percent: f64,
    pub valid: u64,
    pub confidence: ConfidenceLevel,
    pub lifecycle: ProfileLifecycle,
    /// Whether this revision exceeded the shift threshold.
    pub shifted: bool,
    /// Robust z-score against the trend reference; `None` when the reference
    /// had zero variance or the value was missing.
    pub deviation: Option<f64>,
}

/// A configuration change near the trend, explicitly non-causal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationMarker {
    pub at_ms: u64,
    pub component_id: String,
    pub category: ChangeCategory,
    pub attribute: Option<String>,
    pub certainty: ChangeCertainty,
    /// Always a statement that this is a temporal association.
    pub note: String,
}

/// Bounded longitudinal view of one profile key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricTrend {
    pub key: ProfileKey,
    pub points: Vec<TrendPoint>,
    pub state: TrendState,
    pub direction: TrendDirection,
    pub consecutive_shift: usize,
    pub reference_median: Option<f64>,
    pub latest_median: Option<f64>,
    pub median_change: Option<f64>,
    pub relative_change_percent: Option<f64>,
    pub configuration_markers: Vec<ConfigurationMarker>,
    pub limitations: Vec<String>,
}

impl MetricTrend {
    /// Degradation indicator: a persistent shift in the unfavorable direction.
    ///
    /// It is a statistical indicator, not a prediction or a defect.
    pub fn persistent_shift(&self) -> bool {
        self.state == TrendState::PersistentChange
    }
}

/// A shift is either measurable in robust sigma or only known to exist
/// because the reference had zero variance.
enum Shift {
    Sigma(f64),
    Undefined,
}

fn shifted(reference_median: f64, reference_scale: Option<f64>, median: f64) -> Option<Shift> {
    let delta = (median - reference_median).abs();
    match reference_scale.filter(|scale| *scale > 0.0) {
        Some(scale) => {
            let z = delta / scale;
            (z >= SHIFT_SIGMA).then_some(Shift::Sigma(z))
        }
        // A zero-variance reference exposes any sustained difference, with an
        // explicit limitation instead of an invented sigma.
        None if delta > f64::EPSILON => Some(Shift::Undefined),
        None => None,
    }
}

fn configuration_markers(
    key: &ProfileKey,
    diff: Option<&ConfigurationDiff>,
) -> Vec<ConfigurationMarker> {
    let Some(diff) = diff else {
        return Vec::new();
    };
    let mut markers: Vec<ConfigurationMarker> = diff
        .changes
        .iter()
        .filter(|change| change.component_id == key.component_id || change.component_id == "system")
        .take(MAX_CONFIGURATION_MARKERS)
        .map(|change| ConfigurationMarker {
            at_ms: diff.to_observed_at_ms,
            component_id: change.component_id.clone(),
            category: change.category,
            attribute: change.attribute.clone(),
            certainty: change.certainty,
            note: "temporal association only; not evidence of causation".to_string(),
        })
        .collect();
    markers.sort_by(|left, right| {
        (
            left.at_ms,
            &left.component_id,
            left.category,
            &left.attribute,
        )
            .cmp(&(
                right.at_ms,
                &right.component_id,
                right.category,
                &right.attribute,
            ))
    });
    markers.dedup();
    markers
}

/// Build a trend from stored revisions of one key (any order) and an optional
/// configuration diff.
pub fn build_trend(
    key: &ProfileKey,
    revisions: &[BehavioralProfile],
    diff: Option<&ConfigurationDiff>,
) -> MetricTrend {
    let mut matching: Vec<&BehavioralProfile> = revisions
        .iter()
        .filter(|profile| &profile.key == key)
        .collect();
    matching.sort_by_key(|profile| (profile.revision, profile.created_at_ms));
    matching.dedup_by_key(|profile| profile.revision);
    let mut limitations = Vec::new();
    if matching.len() > MAX_TREND_POINTS {
        let omitted = matching.len() - MAX_TREND_POINTS;
        matching.drain(..omitted);
        limitations.push(format!(
            "Trend point limit reached; {omitted} oldest revisions were omitted"
        ));
    }

    // The reference is the oldest usable baseline with a median.
    let reference = matching
        .iter()
        .copied()
        .find(|profile| {
            profile.is_usable_baseline()
                && profile.summary.median.is_some()
                && profile.confidence.level != ConfidenceLevel::Insufficient
        })
        .or_else(|| {
            matching
                .iter()
                .copied()
                .find(|profile| profile.summary.median.is_some())
        });
    let reference_median = reference.and_then(|profile| profile.summary.median);
    let reference_scale = reference.and_then(|profile| profile.summary.effective_scale);
    if reference.is_none() {
        limitations.push("No usable baseline revision with a median".to_string());
    } else if reference_scale.is_none() {
        limitations.push(
            "Baseline spread is zero or unknown; any sustained difference is treated as a shift"
                .to_string(),
        );
    }
    if key.workload == WorkloadContext::Unknown || key.workload == WorkloadContext::Mixed {
        limitations.push("Workload context is coarse (unknown or mixed)".to_string());
    }

    let mut points = Vec::with_capacity(matching.len());
    let mut consecutive_shift = 0usize;
    for profile in &matching {
        let shift = match (reference_median, profile.summary.median) {
            (Some(reference), Some(median)) if profile.summary.valid > 0 => {
                shifted(reference, reference_scale, median)
            }
            _ => None,
        };
        let (shifted_flag, deviation) = match shift {
            Some(Shift::Sigma(z)) => (true, Some(z)),
            Some(Shift::Undefined) => (true, None),
            None => (false, None),
        };
        if shifted_flag {
            consecutive_shift += 1;
        } else if profile.summary.median.is_some() {
            consecutive_shift = 0;
        }
        points.push(TrendPoint {
            revision: profile.revision,
            at_ms: profile.created_at_ms,
            median: profile.summary.median,
            mad: profile.summary.mad,
            coverage_percent: profile.summary.coverage_percent,
            valid: profile.summary.valid,
            confidence: profile.confidence.level,
            lifecycle: profile.lifecycle,
            shifted: shifted_flag,
            deviation,
        });
    }

    let state = if points.len() < 2 || reference_median.is_none() {
        TrendState::Insufficient
    } else if consecutive_shift >= PERSISTENT_REVISIONS {
        TrendState::PersistentChange
    } else if consecutive_shift > 0 {
        TrendState::TemporaryDeviation
    } else {
        TrendState::Stable
    };

    let latest_median = points.iter().rev().find_map(|point| point.median);
    let median_change = match (reference_median, latest_median) {
        (Some(reference), Some(latest)) => Some(latest - reference),
        _ => None,
    };
    let relative_change_percent = match (reference_median, median_change) {
        (Some(reference), Some(delta)) if reference != 0.0 => Some(delta / reference * 100.0),
        _ => None,
    };
    let direction = if state == TrendState::Insufficient {
        TrendDirection::Unknown
    } else {
        match median_change {
            Some(delta) if consecutive_shift > 0 && delta > 0.0 => TrendDirection::Rising,
            Some(delta) if consecutive_shift > 0 && delta < 0.0 => TrendDirection::Falling,
            Some(_) => TrendDirection::Flat,
            None => TrendDirection::Unknown,
        }
    };

    MetricTrend {
        key: key.clone(),
        points,
        state,
        direction,
        consecutive_shift,
        reference_median,
        latest_median,
        median_change,
        relative_change_percent,
        configuration_markers: configuration_markers(key, diff),
        limitations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::{ChangeKind, ConfigurationChange};
    use crate::model::availability::Availability;
    use crate::profile::{BehavioralProfile, PowerContext, ProfileObservation, WorkloadContext};

    fn key() -> ProfileKey {
        ProfileKey::new(
            "cpu:package:0",
            "cpu.temperature",
            "celsius",
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        )
    }

    fn varied(base: f64) -> Vec<ProfileObservation> {
        (0..60)
            .map(|index| ProfileObservation::new(index * 1_000, Some(base + (index % 5) as f64)))
            .collect()
    }

    /// Build a revision chain; each entry is a median offset from the baseline.
    fn chain(offsets: &[f64]) -> Vec<BehavioralProfile> {
        let mut profiles = Vec::new();
        for (index, offset) in offsets.iter().enumerate() {
            let baseline = profiles.last();
            let profile = BehavioralProfile::build(key(), &varied(50.0 + offset), baseline);
            assert_eq!(profile.revision, index as u32 + 1);
            profiles.push(profile);
        }
        profiles
    }

    #[test]
    fn stable_revisions_produce_a_stable_trend() {
        let trend = build_trend(&key(), &chain(&[0.0, 0.1, 0.2, 0.1]), None);
        assert_eq!(trend.state, TrendState::Stable);
        assert_eq!(trend.points.len(), 4);
        assert_eq!(trend.consecutive_shift, 0);
        assert!(trend.reference_median.is_some());
    }

    #[test]
    fn one_or_two_shifted_revisions_are_temporary() {
        let trend = build_trend(&key(), &chain(&[0.0, 40.0]), None);
        assert_eq!(trend.state, TrendState::TemporaryDeviation);
        assert_eq!(trend.consecutive_shift, 1);
        let trend = build_trend(&key(), &chain(&[0.0, 40.0, 40.0]), None);
        assert_eq!(trend.state, TrendState::TemporaryDeviation);
        assert_eq!(trend.consecutive_shift, 2);
    }

    #[test]
    fn three_consecutive_shifted_revisions_are_persistent() {
        let trend = build_trend(&key(), &chain(&[0.0, 40.0, 40.0, 40.0]), None);
        assert_eq!(trend.state, TrendState::PersistentChange);
        assert!(trend.persistent_shift());
        assert_eq!(trend.direction, TrendDirection::Rising);
        assert!(trend.relative_change_percent.unwrap() > 0.0);
    }

    #[test]
    fn too_few_revisions_are_explicitly_insufficient() {
        let trend = build_trend(&key(), &chain(&[0.0]), None);
        assert_eq!(trend.state, TrendState::Insufficient);
        assert_eq!(trend.direction, TrendDirection::Unknown);
        let empty = build_trend(&key(), &[], None);
        assert_eq!(empty.state, TrendState::Insufficient);
        assert!(
            empty
                .limitations
                .iter()
                .any(|line| line.contains("baseline"))
        );
    }

    #[test]
    fn zero_variance_reference_reports_the_limitation() {
        let observations: Vec<ProfileObservation> = (0..40)
            .map(|index| ProfileObservation::new(index * 1_000, Some(5.0)))
            .collect();
        let baseline = BehavioralProfile::build(key(), &observations, None);
        let shifted = BehavioralProfile::build(key(), &varied(40.0), Some(&baseline));
        let trend = build_trend(&key(), &[baseline, shifted], None);
        assert_eq!(trend.state, TrendState::TemporaryDeviation);
        assert!(
            trend
                .limitations
                .iter()
                .any(|line| line.contains("zero or unknown"))
        );
    }

    #[test]
    fn configuration_changes_are_temporal_associations_only() {
        let profiles = chain(&[0.0, 40.0, 40.0, 40.0]);
        let diff = ConfigurationDiff {
            from_observed_at_ms: 1_000,
            to_observed_at_ms: 2_000,
            changes: vec![ConfigurationChange {
                component_id: "cpu:package:0".to_string(),
                component_kind: crate::configuration::ComponentKind::CpuPackage,
                change: ChangeKind::AttributeChanged,
                category: ChangeCategory::DriverChange,
                attribute: Some("driver".to_string()),
                before: Some(crate::configuration::Attribute {
                    value: Some("old".into()),
                    availability: Availability::Available,
                    source: "sysfs".into(),
                }),
                after: Some(crate::configuration::Attribute {
                    value: Some("new".into()),
                    availability: Availability::Available,
                    source: "sysfs".into(),
                }),
                certainty: ChangeCertainty::Observed,
                explanation: "driver changed".to_string(),
            }],
            notes: Vec::new(),
        };
        let trend = build_trend(&key(), &profiles, Some(&diff));
        assert_eq!(trend.configuration_markers.len(), 1);
        let marker = &trend.configuration_markers[0];
        assert_eq!(marker.at_ms, 2_000);
        assert_eq!(marker.category, ChangeCategory::DriverChange);
        assert!(marker.note.contains("not evidence of causation"));
    }

    #[test]
    fn revisions_are_bounded_and_deduplicated() {
        let profiles = chain(&[0.0; 4]);
        let mut duplicated = profiles.clone();
        duplicated.push(profiles[1].clone());
        let trend = build_trend(&key(), &duplicated, None);
        assert_eq!(trend.points.len(), 4);
    }
}
