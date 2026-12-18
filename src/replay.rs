//! Deterministic telemetry replay for regression scenarios and investigation.
//!
//! Replay is pure data: it owns no sampler, touches no hardware and cannot
//! interfere with live collection. Every frame says whether it came from a
//! recording, an evidence bundle or a synthetic fixture.

use std::collections::{BTreeMap, HashMap};

use crate::anomaly::{
    AnomalyConfig, AnomalyDetector, AnomalyEvent, AnomalyRecovery, AnomalySample, MetricProfile,
};
use crate::evidence::EvidenceSeries;
use crate::incident::IncidentEvent;

pub const MAX_REPLAY_FRAMES: usize = 100_000;
pub const MAX_REPLAY_METRICS: usize = 4096;
pub const MIN_REPLAY_SPEED: f64 = 0.1;
pub const MAX_REPLAY_SPEED: f64 = 16.0;

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("replay exceeds the {0}-frame limit")]
    TooManyFrames(usize),
    #[error("replay exceeds the {0}-metric limit")]
    TooManyMetrics(usize),
    #[error("invalid replay speed {0}")]
    InvalidSpeed(f64),
}

/// Where replay data came from. This is shown in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaySource {
    Recording(i64),
    EvidenceBundle,
    Synthetic(String),
}

impl ReplaySource {
    pub fn label(&self) -> String {
        match self {
            Self::Recording(id) => format!("recording {id}"),
            Self::EvidenceBundle => "evidence bundle".to_string(),
            Self::Synthetic(name) => format!("synthetic: {name}"),
        }
    }

    pub fn is_synthetic(&self) -> bool {
        matches!(self, Self::Synthetic(_))
    }
}

/// One replayed metric value. `None` is an explicit gap.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayValue {
    pub metric_id: String,
    pub unit: String,
    pub value: Option<f64>,
}

/// All values at one timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayFrame {
    pub at_ms: u64,
    pub values: Vec<ReplayValue>,
}

/// Playback state with bounded, deterministic seeking.
#[derive(Debug, Clone)]
pub struct ReplaySession {
    source: ReplaySource,
    frames: Vec<ReplayFrame>,
    position: usize,
    speed: f64,
    paused: bool,
    clock_discontinuities: u64,
}

impl ReplaySession {
    /// Merge one or more series onto a common timestamp axis.
    pub fn from_series(
        series: &[EvidenceSeries],
        source: ReplaySource,
    ) -> Result<Self, ReplayError> {
        let mut frames: BTreeMap<u64, Vec<ReplayValue>> = BTreeMap::new();
        let mut metrics = 0_usize;
        let mut discontinuities = 0_u64;
        for series in series {
            metrics += 1;
            if metrics > MAX_REPLAY_METRICS {
                return Err(ReplayError::TooManyMetrics(MAX_REPLAY_METRICS));
            }
            let mut previous = None;
            for point in &series.points {
                if previous.is_some_and(|value| point.at_ms <= value) {
                    discontinuities = discontinuities.saturating_add(1);
                }
                previous = Some(point.at_ms);
                if !frames.contains_key(&point.at_ms) && frames.len() >= MAX_REPLAY_FRAMES {
                    return Err(ReplayError::TooManyFrames(MAX_REPLAY_FRAMES));
                }
                frames.entry(point.at_ms).or_default().push(ReplayValue {
                    metric_id: series.metric_id.clone(),
                    unit: series.unit.clone(),
                    value: point.value.filter(|value| value.is_finite()),
                });
            }
        }
        let frames: Vec<ReplayFrame> = frames
            .into_iter()
            .map(|(at_ms, mut values)| {
                values.sort_by(|left, right| left.metric_id.cmp(&right.metric_id));
                values.dedup_by(|left, right| left.metric_id == right.metric_id);
                ReplayFrame { at_ms, values }
            })
            .collect();
        Ok(Self {
            source,
            frames,
            position: 0,
            speed: 1.0,
            paused: false,
            clock_discontinuities: discontinuities,
        })
    }

    pub fn source(&self) -> &ReplaySource {
        &self.source
    }

    pub fn frames(&self) -> &[ReplayFrame] {
        &self.frames
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn clock_discontinuities(&self) -> u64 {
        self.clock_discontinuities
    }

    pub fn current(&self) -> Option<&ReplayFrame> {
        self.frames.get(self.position)
    }

    pub fn progress(&self) -> f32 {
        if self.frames.is_empty() {
            0.0
        } else {
            (self.position as f32 / (self.frames.len() - 1).max(1) as f32).clamp(0.0, 1.0)
        }
    }

    pub fn set_speed(&mut self, speed: f64) -> Result<(), ReplayError> {
        if !speed.is_finite() || !(MIN_REPLAY_SPEED..=MAX_REPLAY_SPEED).contains(&speed) {
            return Err(ReplayError::InvalidSpeed(speed));
        }
        self.speed = speed;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// Advance by wall-clock milliseconds at the configured speed. Returns the
    /// number of frames crossed.
    pub fn advance(&mut self, elapsed_ms: u64) -> usize {
        if self.paused || self.frames.is_empty() {
            return 0;
        }
        let Some(current) = self.current() else {
            return 0;
        };
        let target = current
            .at_ms
            .saturating_add((elapsed_ms as f64 * self.speed).round() as u64);
        let before = self.position;
        self.seek_to(target);
        self.position.saturating_sub(before)
    }

    /// Seek to the first frame at or after `at_ms`.
    pub fn seek_to(&mut self, at_ms: u64) -> usize {
        self.position = self
            .frames
            .partition_point(|frame| frame.at_ms < at_ms)
            .min(self.frames.len().saturating_sub(1));
        self.position
    }

    pub fn seek_to_fraction(&mut self, fraction: f32) -> usize {
        let fraction = fraction.clamp(0.0, 1.0) as f64;
        let index = ((self.frames.len().saturating_sub(1)) as f64 * fraction).round() as usize;
        self.position = index.min(self.frames.len().saturating_sub(1));
        self.position
    }

    /// Next timeline event strictly after the current frame.
    pub fn next_event<'a>(&self, events: &'a [IncidentEvent]) -> Option<&'a IncidentEvent> {
        let now = self.current()?.at_ms;
        events
            .iter()
            .filter(|event| event.at_ms > now)
            .min_by_key(|event| event.at_ms)
    }

    /// Previous timeline event at or before the current frame.
    pub fn previous_event<'a>(&self, events: &'a [IncidentEvent]) -> Option<&'a IncidentEvent> {
        let now = self.current()?.at_ms;
        events
            .iter()
            .filter(|event| event.at_ms <= now)
            .max_by_key(|event| event.at_ms)
    }

    /// Re-run the anomaly engine over the replay deterministically. The sample
    /// timestamp is used as `now`, so results do not depend on the wall clock.
    pub fn rerun_anomalies(&self, configs: &HashMap<String, AnomalyConfig>) -> ReplayAnalysis {
        let mut detectors: HashMap<String, AnomalyDetector> = HashMap::new();
        let mut anomalies = Vec::new();
        let mut recoveries = Vec::new();
        for frame in &self.frames {
            for value in &frame.values {
                let config = configs.get(&value.metric_id).cloned().unwrap_or_else(|| {
                    AnomalyConfig::for_profile(profile_for_metric(&value.metric_id, &value.unit))
                });
                let detector = detectors
                    .entry(value.metric_id.clone())
                    .or_insert_with(|| AnomalyDetector::new(value.metric_id.clone(), config));
                let sample = match value.value {
                    Some(value) => AnomalySample::valid(frame.at_ms, value),
                    None => AnomalySample::missing(frame.at_ms),
                };
                match detector.observe_at(sample, frame.at_ms) {
                    crate::anomaly::AnomalyUpdate::Triggered(event) => anomalies.push(event),
                    crate::anomaly::AnomalyUpdate::Recovered(recovery) => recoveries.push(recovery),
                    _ => {}
                }
            }
        }
        anomalies.sort_by(|left, right| {
            left.detected_at_ms
                .cmp(&right.detected_at_ms)
                .then_with(|| left.id.cmp(&right.id))
        });
        ReplayAnalysis {
            anomalies,
            recoveries,
        }
    }
}

fn profile_for_metric(metric_id: &str, unit: &str) -> MetricProfile {
    let id = metric_id.to_ascii_lowercase();
    if id.contains("battery") || id.contains("charge") {
        MetricProfile::BatteryLevel
    } else if id.contains("fan") || unit == "RPM" {
        MetricProfile::FanSpeed
    } else if unit == "°C" {
        MetricProfile::Temperature
    } else if id.contains("latency") || id.contains("await") || unit == "ms" {
        MetricProfile::DiskLatency
    } else if unit == "B/s" {
        MetricProfile::NetworkThroughput
    } else if unit == "%" {
        MetricProfile::Utilization
    } else {
        MetricProfile::Generic
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplayAnalysis {
    pub anomalies: Vec<AnomalyEvent>,
    pub recoveries: Vec<AnomalyRecovery>,
}

/// Difference between two detection configurations on the same replay.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayComparison {
    pub baseline: ReplayAnalysis,
    pub candidate: ReplayAnalysis,
    pub common: Vec<String>,
    pub only_baseline: Vec<String>,
    pub only_candidate: Vec<String>,
}

pub fn compare_detection(
    session: &ReplaySession,
    baseline: &HashMap<String, AnomalyConfig>,
    candidate: &HashMap<String, AnomalyConfig>,
) -> ReplayComparison {
    let baseline = session.rerun_anomalies(baseline);
    let candidate = session.rerun_anomalies(candidate);
    let baseline_ids: std::collections::HashSet<&str> = baseline
        .anomalies
        .iter()
        .map(|event| event.id.as_str())
        .collect();
    let candidate_ids: std::collections::HashSet<&str> = candidate
        .anomalies
        .iter()
        .map(|event| event.id.as_str())
        .collect();
    let mut common: Vec<String> = baseline_ids
        .intersection(&candidate_ids)
        .map(|id| (*id).to_string())
        .collect();
    let mut only_baseline: Vec<String> = baseline_ids
        .difference(&candidate_ids)
        .map(|id| (*id).to_string())
        .collect();
    let mut only_candidate: Vec<String> = candidate_ids
        .difference(&baseline_ids)
        .map(|id| (*id).to_string())
        .collect();
    common.sort();
    only_baseline.sort();
    only_candidate.sort();
    ReplayComparison {
        baseline,
        candidate,
        common,
        only_baseline,
        only_candidate,
    }
}

/// Deterministic synthetic scenarios. They are fixtures, not hardware data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticScenario {
    NormalIdle,
    ShortCpuSpike,
    SustainedCpuOverload,
    ThermalSaturation,
    MemoryPressure,
    StorageLatency,
    BatteryDischarge,
    SensorDisappearance,
    SamplingInterruption,
    CounterReset,
    Hotplug,
    ClockDiscontinuity,
    MultipleIncidents,
}

impl SyntheticScenario {
    pub const ALL: [Self; 13] = [
        Self::NormalIdle,
        Self::ShortCpuSpike,
        Self::SustainedCpuOverload,
        Self::ThermalSaturation,
        Self::MemoryPressure,
        Self::StorageLatency,
        Self::BatteryDischarge,
        Self::SensorDisappearance,
        Self::SamplingInterruption,
        Self::CounterReset,
        Self::Hotplug,
        Self::ClockDiscontinuity,
        Self::MultipleIncidents,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::NormalIdle => "normal_idle",
            Self::ShortCpuSpike => "short_cpu_spike",
            Self::SustainedCpuOverload => "sustained_cpu_overload",
            Self::ThermalSaturation => "thermal_saturation",
            Self::MemoryPressure => "memory_pressure",
            Self::StorageLatency => "storage_latency",
            Self::BatteryDischarge => "battery_discharge",
            Self::SensorDisappearance => "sensor_disappearance",
            Self::SamplingInterruption => "sampling_interruption",
            Self::CounterReset => "counter_reset",
            Self::Hotplug => "hotplug",
            Self::ClockDiscontinuity => "clock_discontinuity",
            Self::MultipleIncidents => "multiple_incidents",
        }
    }

    /// Metrics that a correct detector should flag for this scenario.
    pub fn expected_anomalies(self) -> &'static [&'static str] {
        match self {
            Self::NormalIdle
            | Self::ShortCpuSpike
            | Self::SensorDisappearance
            | Self::Hotplug
            | Self::ClockDiscontinuity => &[],
            Self::SustainedCpuOverload => &["cpu.usage.total"],
            Self::ThermalSaturation => &["cpu.temperature", "cpu.usage.total"],
            Self::MemoryPressure => &["memory.pressure"],
            Self::StorageLatency => &["disk.nvme0.latency"],
            Self::BatteryDischarge => &["battery.charge"],
            Self::SamplingInterruption | Self::CounterReset => &[],
            Self::MultipleIncidents => &["cpu.usage.total", "memory.pressure"],
        }
    }

    pub fn series(self) -> Vec<EvidenceSeries> {
        match self {
            Self::NormalIdle => vec![series("cpu.usage.total", "%", 120, |index| {
                Some(5.0 + (index % 3) as f64)
            })],
            Self::ShortCpuSpike => vec![series("cpu.usage.total", "%", 120, |index| {
                Some(if index == 60 { 98.0 } else { 8.0 })
            })],
            Self::SustainedCpuOverload => vec![series("cpu.usage.total", "%", 120, |index| {
                Some(if index >= 50 { 96.0 } else { 12.0 })
            })],
            Self::ThermalSaturation => vec![
                series("cpu.temperature", "°C", 120, |index| {
                    Some(if index >= 50 { 96.0 } else { 48.0 })
                }),
                series("cpu.usage.total", "%", 120, |index| {
                    Some(if index >= 50 { 95.0 } else { 10.0 })
                }),
            ],
            Self::MemoryPressure => vec![series("memory.pressure", "%", 120, |index| {
                Some(if index >= 50 { 55.0 } else { 3.0 })
            })],
            Self::StorageLatency => vec![series("disk.nvme0.latency", "ms", 120, |index| {
                Some(if index >= 50 { 90.0 } else { 1.0 })
            })],
            Self::BatteryDischarge => vec![series("battery.charge", "%", 120, |index| {
                Some(if index >= 50 {
                    30.0 - (index - 50) as f64 * 0.2
                } else {
                    82.0
                })
            })],
            Self::SensorDisappearance => vec![series("cpu.temperature", "°C", 120, |index| {
                if (60..70).contains(&index) {
                    None
                } else {
                    Some(50.0)
                }
            })],
            Self::SamplingInterruption => {
                let mut value = series("cpu.usage.total", "%", 60, |_| Some(20.0));
                for (index, point) in value.points.iter_mut().enumerate() {
                    point.at_ms = if index >= 30 {
                        600_000 + index as u64 * 1_000
                    } else {
                        index as u64 * 1_000
                    };
                }
                vec![value]
            }
            Self::CounterReset => vec![series("network.rx", "B/s", 120, |index| {
                Some(if index < 60 {
                    1_000.0
                } else if index == 60 {
                    10.0
                } else {
                    10.0 + (index - 60) as f64
                })
            })],
            Self::Hotplug => vec![
                series("cpu.temperature", "°C", 120, |index| {
                    if (40..55).contains(&index) {
                        None
                    } else {
                        Some(50.0)
                    }
                }),
                series("pci.device.present", "count", 120, |index| {
                    if index >= 40 { Some(1.0) } else { None }
                }),
            ],
            Self::ClockDiscontinuity => {
                let mut value = series("cpu.usage.total", "%", 60, |_| Some(20.0));
                for (index, point) in value.points.iter_mut().enumerate() {
                    if index >= 30 {
                        point.at_ms = (index - 30) as u64 * 1_000;
                    }
                }
                vec![value]
            }
            Self::MultipleIncidents => vec![
                series("cpu.usage.total", "%", 120, |index| {
                    Some(if index >= 50 { 95.0 } else { 10.0 })
                }),
                series("memory.pressure", "%", 120, |index| {
                    Some(if index >= 70 { 50.0 } else { 2.0 })
                }),
            ],
        }
    }

    pub fn replay(self) -> ReplaySession {
        ReplaySession::from_series(
            &self.series(),
            ReplaySource::Synthetic(self.name().to_string()),
        )
        .expect("bounded synthetic fixture")
    }

    /// Validate the fixture against expected anomaly metrics.
    pub fn validate(self) -> ScenarioValidation {
        let session = self.replay();
        let analysis = session.rerun_anomalies(&HashMap::new());
        let detected: Vec<String> = analysis
            .anomalies
            .iter()
            .map(|event| event.metric.clone())
            .collect();
        let expected: Vec<String> = self
            .expected_anomalies()
            .iter()
            .map(|metric| (*metric).to_string())
            .collect();
        let missing: Vec<String> = expected
            .iter()
            .filter(|metric| !detected.contains(metric))
            .cloned()
            .collect();
        let unexpected: Vec<String> = detected
            .iter()
            .filter(|metric| !expected.contains(metric))
            .cloned()
            .collect();
        ScenarioValidation {
            scenario: self,
            detected,
            expected,
            missing,
            unexpected,
        }
    }
}

fn series(
    metric_id: &str,
    unit: &str,
    count: usize,
    value: impl Fn(usize) -> Option<f64>,
) -> EvidenceSeries {
    EvidenceSeries {
        metric_id: metric_id.to_string(),
        label: metric_id.to_string(),
        unit: unit.to_string(),
        aggregate_resolution_ms: None,
        points: (0..count)
            .map(|index| crate::evidence::EvidencePoint {
                at_ms: index as u64 * 1_000,
                value: value(index),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioValidation {
    pub scenario: SyntheticScenario,
    pub detected: Vec<String>,
    pub expected: Vec<String>,
    pub missing: Vec<String>,
    pub unexpected: Vec<String>,
}

impl ScenarioValidation {
    pub fn passed(&self) -> bool {
        self.missing.is_empty() && self.unexpected.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::EvidencePoint;

    fn session() -> ReplaySession {
        let series = EvidenceSeries {
            metric_id: "cpu.usage.total".to_string(),
            label: "CPU".to_string(),
            unit: "%".to_string(),
            aggregate_resolution_ms: None,
            points: vec![
                EvidencePoint {
                    at_ms: 0,
                    value: Some(10.0),
                },
                EvidencePoint {
                    at_ms: 1_000,
                    value: None,
                },
                EvidencePoint {
                    at_ms: 2_000,
                    value: Some(20.0),
                },
            ],
        };
        ReplaySession::from_series(&[series], ReplaySource::EvidenceBundle).unwrap()
    }

    #[test]
    fn seek_and_speed_are_bounded_and_deterministic() {
        let mut replay = session();
        assert_eq!(replay.frames().len(), 3);
        replay.seek_to(1_500);
        assert_eq!(replay.current().unwrap().at_ms, 2_000);
        replay.seek_to(0);
        replay.set_speed(2.0).unwrap();
        assert_eq!(replay.advance(400), 1);
        assert_eq!(replay.current().unwrap().at_ms, 1_000);
        assert!(replay.set_speed(0.0).is_err());
        replay.pause();
        assert_eq!(replay.advance(10_000), 0);
        replay.resume();
        assert_eq!(replay.advance(1_000), 1);
        assert_eq!(replay.progress(), 1.0);
    }

    #[test]
    fn gaps_remain_gaps_and_source_is_visible() {
        let replay = session();
        assert_eq!(replay.frames()[1].values[0].value, None);
        assert_eq!(replay.source().label(), "evidence bundle");
        assert!(!replay.source().is_synthetic());
    }

    #[test]
    fn event_navigation_uses_frame_time() {
        let replay = session();
        let events = vec![
            IncidentEvent::new(
                500,
                crate::incident::EventCategory::Thermal,
                crate::incident::IncidentSeverity::Warning,
                "a",
                crate::incident::Provenance::live("test"),
            ),
            IncidentEvent::new(
                2_500,
                crate::incident::EventCategory::Thermal,
                crate::incident::IncidentSeverity::Warning,
                "b",
                crate::incident::Provenance::live("test"),
            ),
        ];
        assert_eq!(replay.next_event(&events).unwrap().at_ms, 500);
        assert_eq!(replay.previous_event(&events), None);
    }

    #[test]
    fn rerun_is_repeatable() {
        let replay = SyntheticScenario::SustainedCpuOverload.replay();
        let first = replay.rerun_anomalies(&HashMap::new());
        let second = replay.rerun_anomalies(&HashMap::new());
        assert_eq!(first, second);
        assert!(!first.anomalies.is_empty());
    }

    #[test]
    fn detection_comparison_reports_distinct_sets() {
        let replay = SyntheticScenario::SustainedCpuOverload.replay();
        let baseline = HashMap::new();
        let mut candidate = HashMap::new();
        let mut config = AnomalyConfig::for_profile(MetricProfile::Utilization);
        config.min_duration_ms = 30_000;
        config.min_baseline_samples = 120;
        candidate.insert("cpu.usage.total".to_string(), config);
        let comparison = compare_detection(&replay, &baseline, &candidate);
        assert!(!comparison.only_baseline.is_empty());
        assert!(comparison.only_candidate.is_empty());
    }

    #[test]
    fn every_synthetic_scenario_matches_its_expectation() {
        for scenario in SyntheticScenario::ALL {
            let validation = scenario.validate();
            assert!(validation.passed(), "{scenario:?} failed: {validation:?}");
            assert!(scenario.replay().source().is_synthetic());
        }
    }

    #[test]
    fn clock_discontinuities_are_counted_not_hidden() {
        let replay = SyntheticScenario::ClockDiscontinuity.replay();
        assert!(replay.clock_discontinuities() > 0);
        assert!(replay.rerun_anomalies(&HashMap::new()).anomalies.is_empty());
    }

    #[test]
    fn short_spike_is_not_promoted_to_a_sustained_incident() {
        let validation = SyntheticScenario::ShortCpuSpike.validate();
        assert!(validation.detected.is_empty());
    }
}
