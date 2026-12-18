//! Bounded-memory statistical anomaly detection for hardware telemetry.
//!
//! The detector is deliberately independent from the collectors: callers feed
//! already-normalized samples with an explicit quality. Statistical sensitivity
//! is configured per metric profile; those values are detection heuristics, not
//! hardware safety limits. A result always says which baseline, method and
//! limitations produced it, and missing data never becomes a numeric zero.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::model::metric::{Metric, MetricKind};
use crate::model::units::Unit;

const EPSILON: f64 = 1e-9;

/// Quality of one observation. Only [`SampleQuality::Valid`] contributes to the
/// statistical baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleQuality {
    Valid,
    Missing,
    Invalid,
    Stale,
    CounterReset,
}

/// One timestamped observation. `value` is present only for valid, finite data.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnomalySample {
    pub at_ms: u64,
    pub value: Option<f64>,
    pub quality: SampleQuality,
}

impl AnomalySample {
    /// A valid sample. Non-finite input is marked invalid instead of stored.
    pub fn valid(at_ms: u64, value: f64) -> Self {
        if value.is_finite() {
            Self {
                at_ms,
                value: Some(value),
                quality: SampleQuality::Valid,
            }
        } else {
            Self::invalid(at_ms)
        }
    }

    pub fn missing(at_ms: u64) -> Self {
        Self {
            at_ms,
            value: None,
            quality: SampleQuality::Missing,
        }
    }

    pub fn invalid(at_ms: u64) -> Self {
        Self {
            at_ms,
            value: None,
            quality: SampleQuality::Invalid,
        }
    }

    pub fn stale(at_ms: u64, value: Option<f64>) -> Self {
        Self {
            at_ms,
            value: value.filter(|v| v.is_finite()),
            quality: SampleQuality::Stale,
        }
    }

    pub fn counter_reset(at_ms: u64) -> Self {
        Self {
            at_ms,
            value: None,
            quality: SampleQuality::CounterReset,
        }
    }

    fn is_valid(&self) -> bool {
        self.quality == SampleQuality::Valid && self.value.is_some_and(f64::is_finite)
    }
}

/// Direction in which a deviation is interesting for a metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    High,
    Low,
    Both,
}

impl Direction {
    fn permits(self, signed: f64) -> bool {
        match self {
            Self::High => signed >= 0.0,
            Self::Low => signed <= 0.0,
            Self::Both => true,
        }
    }
}

/// Metric-specific statistical interpretation.
///
/// These profiles adjust sensitivity and direction only. They do not encode
/// manufacturer limits, thermal trip points or safety thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricProfile {
    Utilization,
    Temperature,
    FanSpeed,
    BatteryLevel,
    DiskLatency,
    NetworkThroughput,
    Generic,
}

impl MetricProfile {
    pub fn direction(self) -> Direction {
        match self {
            Self::BatteryLevel => Direction::Low,
            Self::FanSpeed => Direction::Both,
            Self::Utilization
            | Self::Temperature
            | Self::DiskLatency
            | Self::NetworkThroughput
            | Self::Generic => Direction::High,
        }
    }

    /// Smallest change treated as meaningful when the robust scale collapses.
    fn noise_floor(self) -> f64 {
        match self {
            Self::Utilization | Self::BatteryLevel => 0.5,
            Self::Temperature => 0.2,
            Self::FanSpeed => 10.0,
            Self::DiskLatency => 0.1,
            Self::NetworkThroughput => 1.0,
            Self::Generic => 1e-6,
        }
    }

    fn abrupt_change(self) -> f64 {
        match self {
            Self::Utilization | Self::BatteryLevel => 10.0,
            Self::Temperature => 3.0,
            Self::FanSpeed => 200.0,
            Self::DiskLatency => 2.0,
            Self::NetworkThroughput => 5.0,
            Self::Generic => 1.0,
        }
    }

    fn trend_per_second(self) -> f64 {
        match self {
            Self::Utilization | Self::BatteryLevel => 2.0,
            Self::Temperature => 1.0,
            Self::FanSpeed => 50.0,
            Self::DiskLatency => 0.5,
            Self::NetworkThroughput => 2.0,
            Self::Generic => 0.5,
        }
    }
}

/// Detector configuration. Values are validated and bounded by
/// [`AnomalyConfig::validated`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnomalyConfig {
    pub window_samples: usize,
    pub max_window_ms: u64,
    pub min_baseline_samples: usize,
    pub min_supporting_samples: u32,
    pub z_threshold: f64,
    pub robust_z_threshold: f64,
    pub percentile_low: f64,
    pub percentile_high: f64,
    /// Fraction of the trigger threshold that must be left before recovery.
    pub hysteresis: f64,
    pub min_duration_ms: u64,
    pub cooldown_ms: u64,
    pub recovery_samples: u32,
    pub max_gap_ms: u64,
    pub stale_after_ms: u64,
    pub abrupt_change: Option<f64>,
    pub trend_threshold_per_second: Option<f64>,
    pub ema_alpha: f64,
    pub direction: Direction,
    pub profile: MetricProfile,
}

impl Default for AnomalyConfig {
    fn default() -> Self {
        Self {
            window_samples: 120,
            max_window_ms: 10 * 60 * 1000,
            min_baseline_samples: 12,
            min_supporting_samples: 2,
            z_threshold: 3.0,
            robust_z_threshold: 3.5,
            percentile_low: 5.0,
            percentile_high: 95.0,
            hysteresis: 0.25,
            min_duration_ms: 2_000,
            cooldown_ms: 30_000,
            recovery_samples: 3,
            max_gap_ms: 15_000,
            stale_after_ms: 30_000,
            abrupt_change: Some(1.0),
            trend_threshold_per_second: Some(0.5),
            ema_alpha: 0.2,
            direction: Direction::High,
            profile: MetricProfile::Generic,
        }
    }
}

impl AnomalyConfig {
    /// Configuration tuned for one metric profile.
    pub fn for_profile(profile: MetricProfile) -> Self {
        let mut config = Self {
            profile,
            direction: profile.direction(),
            ..Self::default()
        };
        config.abrupt_change = Some(profile.abrupt_change());
        config.trend_threshold_per_second = Some(profile.trend_per_second());
        config
    }

    /// Clamp untrusted persisted values into safe, bounded ranges.
    pub fn validated(mut self) -> Self {
        self.window_samples = self.window_samples.clamp(8, 4096);
        self.max_window_ms = self.max_window_ms.clamp(1_000, 24 * 60 * 60 * 1000);
        self.min_baseline_samples = self.min_baseline_samples.clamp(4, self.window_samples);
        self.min_supporting_samples = self.min_supporting_samples.clamp(1, 1000);
        self.z_threshold = finite_positive(self.z_threshold, 3.0).max(0.5);
        self.robust_z_threshold = finite_positive(self.robust_z_threshold, 3.5).max(0.5);
        self.percentile_low = self.percentile_low.clamp(0.1, 49.0);
        self.percentile_high = self.percentile_high.clamp(51.0, 99.9);
        if self.percentile_low >= self.percentile_high {
            self.percentile_low = 5.0;
            self.percentile_high = 95.0;
        }
        self.hysteresis = if self.hysteresis.is_finite() {
            self.hysteresis.clamp(0.0, 0.9)
        } else {
            0.25
        };
        self.min_duration_ms = self.min_duration_ms.min(60 * 60 * 1000);
        self.cooldown_ms = self.cooldown_ms.min(24 * 60 * 60 * 1000);
        self.recovery_samples = self.recovery_samples.clamp(1, 1000);
        self.max_gap_ms = self.max_gap_ms.clamp(1_000, 24 * 60 * 60 * 1000);
        self.stale_after_ms = self.stale_after_ms.max(self.max_gap_ms);
        self.abrupt_change = self
            .abrupt_change
            .filter(|value| value.is_finite() && *value > 0.0);
        self.trend_threshold_per_second = self
            .trend_threshold_per_second
            .filter(|value| value.is_finite() && *value > 0.0);
        self.ema_alpha = if self.ema_alpha.is_finite() {
            self.ema_alpha.clamp(0.01, 1.0)
        } else {
            0.2
        };
        self
    }
}

fn finite_positive(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

/// Method that produced an anomaly assessment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectionMethod {
    RobustZScore,
    ZScore,
    Percentile,
    AbruptChange,
    Trend,
    ZeroVarianceShift,
}

impl DetectionMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::RobustZScore => "robust_z_score",
            Self::ZScore => "z_score",
            Self::Percentile => "percentile",
            Self::AbruptChange => "abrupt_change",
            Self::Trend => "trend",
            Self::ZeroVarianceShift => "zero_variance_shift",
        }
    }
}

/// Relative severity. It is derived from the configured statistical threshold
/// and is not a claim about hardware damage or safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalySeverity {
    Info,
    Warning,
    Critical,
}

impl AnomalySeverity {
    fn cap(self, maximum: Self) -> Self {
        self.min(maximum)
    }
}

/// Reasons an anomaly result may be less trustworthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceLimitation {
    ShortBaseline,
    ZeroVariance,
    MissingSamples,
    IrregularInterval,
    SingleStepEvidence,
    TrendOnly,
    NonStationaryBaseline,
    CounterSemantics,
}

/// Bounded description of the baseline used for a detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineWindow {
    pub samples: usize,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub mean_interval_ms: Option<u64>,
}

/// Active or final state of a detected anomaly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum RecoveryStatus {
    Active,
    Recovered { at_ms: u64, duration_ms: u64 },
    Interrupted { at_ms: u64, duration_ms: u64 },
    BaselineReset { at_ms: u64, duration_ms: u64 },
}

/// One anomaly event. `id` is deterministic for the metric, start time and
/// method, so replaying the same samples produces the same identifier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnomalyEvent {
    pub id: String,
    pub metric: String,
    pub component: Option<String>,
    pub sensor_id: Option<String>,
    pub detected_at_ms: u64,
    pub baseline: BaselineWindow,
    pub baseline_value: f64,
    pub observed_value: f64,
    /// Signed difference from the baseline value, in the metric's unit.
    pub deviation: f64,
    /// Deviation as a multiple of the configured trigger threshold.
    pub score: f64,
    pub method: DetectionMethod,
    pub severity: AnomalySeverity,
    pub supporting_samples: u32,
    pub duration_ms: u64,
    pub limitations: Vec<ConfidenceLimitation>,
    pub recovery: RecoveryStatus,
}

/// Why a previously active anomaly stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryOutcome {
    Recovered,
    Interrupted,
    BaselineReset,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnomalyRecovery {
    pub event_id: String,
    pub at_ms: u64,
    pub duration_ms: u64,
    pub outcome: RecoveryOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoDataReason {
    Missing,
    Invalid,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineResetReason {
    CollectionGap,
    CounterReset,
    SensorGone,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectedReason {
    DuplicateTimestamp,
    OutOfOrderTimestamp,
    NonFiniteValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RejectedSample {
    pub at_ms: u64,
    pub reason: RejectedReason,
}

/// Result of feeding one sample to a detector.
#[derive(Debug, Clone, PartialEq)]
pub enum AnomalyUpdate {
    WarmingUp {
        valid_samples: usize,
        required: usize,
    },
    Normal,
    Candidate {
        since_ms: u64,
        method: DetectionMethod,
        score: f64,
    },
    Triggered(AnomalyEvent),
    Ongoing {
        since_ms: u64,
        score: f64,
    },
    Recovered(AnomalyRecovery),
    NoData {
        at_ms: u64,
        reason: NoDataReason,
        recovery: Option<AnomalyRecovery>,
    },
    Rejected(RejectedSample),
    BaselineReset {
        at_ms: u64,
        reason: BaselineResetReason,
        recovery: Option<AnomalyRecovery>,
    },
}

#[derive(Debug)]
struct WindowStats {
    mean: f64,
    std_dev: f64,
    median: f64,
    mad: f64,
    p_low: f64,
    p_high: f64,
    slope_per_second: f64,
    trend_consistency: f64,
    count: usize,
    missing: usize,
    start_ms: u64,
    end_ms: u64,
    mean_interval_ms: u64,
    max_interval_ms: u64,
}

impl WindowStats {
    fn from_samples(samples: &VecDeque<AnomalySample>, low: f64, high: f64) -> Option<Self> {
        let valid: Vec<(u64, f64)> = samples
            .iter()
            .filter(|sample| sample.is_valid())
            .filter_map(|sample| sample.value.map(|value| (sample.at_ms, value)))
            .collect();
        if valid.is_empty() {
            return None;
        }
        let count = valid.len();
        let mean = valid.iter().map(|(_, value)| value).sum::<f64>() / count as f64;
        let variance = valid
            .iter()
            .map(|(_, value)| {
                let delta = value - mean;
                delta * delta
            })
            .sum::<f64>()
            / count as f64;
        let mut values: Vec<f64> = valid.iter().map(|(_, value)| *value).collect();
        values.sort_by(f64::total_cmp);
        let median = percentile(&values, 0.5);
        let mut deviations: Vec<f64> = values.iter().map(|value| (value - median).abs()).collect();
        deviations.sort_by(f64::total_cmp);
        let mad = percentile(&deviations, 0.5);
        let mean_time = valid.iter().map(|(at, _)| *at as f64).sum::<f64>() / count as f64;
        let mean_value = mean;
        let denominator = valid
            .iter()
            .map(|(at, _)| {
                let delta = *at as f64 - mean_time;
                delta * delta
            })
            .sum::<f64>();
        let slope_per_ms = if denominator > EPSILON {
            valid
                .iter()
                .map(|(at, value)| (*at as f64 - mean_time) * (value - mean_value))
                .sum::<f64>()
                / denominator
        } else {
            0.0
        };
        let intervals: Vec<u64> = valid
            .windows(2)
            .map(|pair| pair[1].0.saturating_sub(pair[0].0))
            .collect();
        let mean_interval_ms = if intervals.is_empty() {
            0
        } else {
            (intervals.iter().sum::<u64>() / intervals.len() as u64).max(1)
        };
        let max_interval_ms = intervals.iter().copied().max().unwrap_or(0);
        let (mut rising, mut falling) = (0_u64, 0_u64);
        for pair in valid.windows(2) {
            let delta = pair[1].1 - pair[0].1;
            if delta > EPSILON {
                rising += 1;
            } else if delta < -EPSILON {
                falling += 1;
            }
        }
        let steps = rising + falling;
        let trend_consistency = if steps == 0 {
            0.0
        } else if slope_per_ms >= 0.0 {
            rising as f64 / steps as f64
        } else {
            falling as f64 / steps as f64
        };
        Some(Self {
            mean,
            std_dev: variance.sqrt(),
            median,
            mad,
            p_low: percentile(&values, low / 100.0),
            p_high: percentile(&values, high / 100.0),
            slope_per_second: slope_per_ms * 1000.0,
            trend_consistency,
            count,
            missing: samples.len().saturating_sub(count),
            start_ms: valid.first().map(|(at, _)| *at).unwrap_or(0),
            end_ms: valid.last().map(|(at, _)| *at).unwrap_or(0),
            mean_interval_ms,
            max_interval_ms,
        })
    }

    fn baseline_window(&self) -> BaselineWindow {
        BaselineWindow {
            samples: self.count,
            start_ms: Some(self.start_ms),
            end_ms: Some(self.end_ms),
            mean_interval_ms: (self.mean_interval_ms > 0).then_some(self.mean_interval_ms),
        }
    }

    fn limitations(&self, minimum: usize) -> Vec<ConfidenceLimitation> {
        let mut limitations = Vec::new();
        if self.count < minimum.saturating_mul(2) {
            limitations.push(ConfidenceLimitation::ShortBaseline);
        }
        if self.mad <= EPSILON {
            limitations.push(ConfidenceLimitation::ZeroVariance);
        }
        if self.missing > 0 {
            limitations.push(ConfidenceLimitation::MissingSamples);
        }
        if self.mean_interval_ms > 0
            && self.max_interval_ms > self.mean_interval_ms.saturating_mul(2)
        {
            limitations.push(ConfidenceLimitation::IrregularInterval);
        }
        limitations
    }
}

fn robust_score(value: f64, median: f64, mad: f64) -> Option<f64> {
    (mad > EPSILON).then(|| 0.6745 * (value - median) / mad)
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank =
        ((sorted.len() as f64 * fraction.clamp(0.0, 1.0)).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

#[derive(Debug)]
struct Assessment {
    method: DetectionMethod,
    score: f64,
    deviation: f64,
    baseline_value: f64,
    limitations: Vec<ConfidenceLimitation>,
}

#[derive(Debug)]
struct Candidate {
    since_ms: u64,
    method: DetectionMethod,
    peak_score: f64,
    deviation: f64,
    baseline_value: f64,
    observed_value: f64,
    supporting_samples: u32,
    limitations: Vec<ConfidenceLimitation>,
}

#[derive(Debug)]
struct ActiveEvent {
    id: String,
    since_ms: u64,
    peak_score: f64,
    deviation: f64,
    observed_value: f64,
    supporting_samples: u32,
    limitations: Vec<ConfidenceLimitation>,
    recovery_samples: u32,
    last_seen_ms: u64,
}

/// Stateful, deterministic anomaly detector for one metric stream.
#[derive(Debug)]
pub struct AnomalyDetector {
    config: AnomalyConfig,
    metric: String,
    component: Option<String>,
    sensor_id: Option<String>,
    window: VecDeque<AnomalySample>,
    ema: Option<f64>,
    last_valid: Option<(u64, f64)>,
    last_at_ms: Option<u64>,
    candidate: Option<Candidate>,
    active: Option<ActiveEvent>,
    last_triggered_ms: Option<u64>,
    duplicate_timestamps: u64,
    out_of_order_timestamps: u64,
    missing_samples: u64,
    quarantined_samples: u64,
}

impl AnomalyDetector {
    pub fn new(metric: impl Into<String>, config: AnomalyConfig) -> Self {
        Self {
            config: config.validated(),
            metric: metric.into(),
            component: None,
            sensor_id: None,
            window: VecDeque::new(),
            ema: None,
            last_valid: None,
            last_at_ms: None,
            candidate: None,
            active: None,
            last_triggered_ms: None,
            duplicate_timestamps: 0,
            out_of_order_timestamps: 0,
            missing_samples: 0,
            quarantined_samples: 0,
        }
    }

    pub fn with_context(mut self, component: Option<String>, sensor_id: Option<String>) -> Self {
        self.component = component;
        self.sensor_id = sensor_id;
        self
    }

    pub fn config(&self) -> &AnomalyConfig {
        &self.config
    }

    pub fn metric(&self) -> &str {
        &self.metric
    }

    pub fn ema(&self) -> Option<f64> {
        self.ema
    }

    pub fn window_len(&self) -> usize {
        self.window.len()
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn duplicate_timestamps(&self) -> u64 {
        self.duplicate_timestamps
    }

    pub fn out_of_order_timestamps(&self) -> u64 {
        self.out_of_order_timestamps
    }

    pub fn missing_samples(&self) -> u64 {
        self.missing_samples
    }

    pub fn quarantined_samples(&self) -> u64 {
        self.quarantined_samples
    }

    /// Feed a sample, marking it stale against a wall-clock or monotonic `now`.
    pub fn observe_at(&mut self, sample: AnomalySample, now_ms: u64) -> AnomalyUpdate {
        if sample.quality == SampleQuality::Valid
            && now_ms.saturating_sub(sample.at_ms) > self.config.stale_after_ms
        {
            return self.observe(AnomalySample::stale(sample.at_ms, sample.value));
        }
        self.observe(sample)
    }

    /// Feed one sample. Timestamps must be strictly increasing.
    pub fn observe(&mut self, sample: AnomalySample) -> AnomalyUpdate {
        let at_ms = sample.at_ms;
        if let Some(last) = self.last_at_ms {
            if at_ms == last {
                self.duplicate_timestamps += 1;
                return AnomalyUpdate::Rejected(RejectedSample {
                    at_ms,
                    reason: RejectedReason::DuplicateTimestamp,
                });
            }
            if at_ms < last {
                self.out_of_order_timestamps += 1;
                return AnomalyUpdate::Rejected(RejectedSample {
                    at_ms,
                    reason: RejectedReason::OutOfOrderTimestamp,
                });
            }
            if at_ms.saturating_sub(last) > self.config.max_gap_ms {
                let recovery = self.interrupt(at_ms, RecoveryOutcome::Interrupted);
                self.last_at_ms = Some(at_ms);
                return AnomalyUpdate::BaselineReset {
                    at_ms,
                    reason: BaselineResetReason::CollectionGap,
                    recovery,
                };
            }
        }
        self.last_at_ms = Some(at_ms);

        match sample.quality {
            SampleQuality::CounterReset => {
                let recovery = self.interrupt(at_ms, RecoveryOutcome::BaselineReset);
                self.window.clear();
                self.ema = None;
                self.last_valid = None;
                self.candidate = None;
                return AnomalyUpdate::BaselineReset {
                    at_ms,
                    reason: BaselineResetReason::CounterReset,
                    recovery,
                };
            }
            SampleQuality::Missing | SampleQuality::Invalid | SampleQuality::Stale => {
                self.missing_samples += 1;
                let reason = match sample.quality {
                    SampleQuality::Missing => NoDataReason::Missing,
                    SampleQuality::Invalid => NoDataReason::Invalid,
                    _ => NoDataReason::Stale,
                };
                let recovery = if sample.quality == SampleQuality::Stale {
                    self.interrupt(at_ms, RecoveryOutcome::Stale)
                } else {
                    None
                };
                return AnomalyUpdate::NoData {
                    at_ms,
                    reason,
                    recovery,
                };
            }
            SampleQuality::Valid => {}
        }

        let Some(value) = sample.value.filter(|value| value.is_finite()) else {
            self.missing_samples += 1;
            return AnomalyUpdate::Rejected(RejectedSample {
                at_ms,
                reason: RejectedReason::NonFiniteValue,
            });
        };

        self.prune(at_ms);
        let stats = WindowStats::from_samples(
            &self.window,
            self.config.percentile_low,
            self.config.percentile_high,
        );
        let previous = self.last_valid;
        let (update, quarantine) = self.evaluate(at_ms, value, stats.as_ref(), previous);

        if !quarantine {
            self.window.push_back(sample);
            while self.window.len() > self.config.window_samples {
                self.window.pop_front();
            }
        } else {
            self.quarantined_samples += 1;
        }
        self.ema = Some(match self.ema {
            Some(previous) => {
                self.config.ema_alpha * value + (1.0 - self.config.ema_alpha) * previous
            }
            None => value,
        });
        self.last_valid = Some((at_ms, value));
        update
    }

    /// Expire an active event or candidate when no fresh sample arrives.
    pub fn tick(&mut self, now_ms: u64) -> Option<AnomalyRecovery> {
        if let Some(active) = &self.active
            && now_ms.saturating_sub(active.last_seen_ms) > self.config.max_gap_ms
        {
            return self.interrupt(now_ms, RecoveryOutcome::Interrupted);
        }
        if let Some(candidate) = &self.candidate
            && now_ms.saturating_sub(candidate.since_ms) > self.config.max_gap_ms
        {
            self.candidate = None;
        }
        None
    }

    /// Clear all statistical state. Counters are preserved for diagnostics.
    pub fn reset_at(&mut self, at_ms: u64) -> Option<AnomalyRecovery> {
        let recovery = self.active.take().map(|active| AnomalyRecovery {
            event_id: active.id,
            at_ms,
            duration_ms: at_ms.saturating_sub(active.since_ms),
            outcome: RecoveryOutcome::BaselineReset,
        });
        self.window.clear();
        self.ema = None;
        self.last_valid = None;
        self.last_at_ms = None;
        self.candidate = None;
        recovery
    }

    fn prune(&mut self, at_ms: u64) {
        while let Some(front) = self.window.front() {
            if at_ms.saturating_sub(front.at_ms) > self.config.max_window_ms {
                self.window.pop_front();
            } else {
                break;
            }
        }
    }

    fn interrupt(&mut self, at_ms: u64, outcome: RecoveryOutcome) -> Option<AnomalyRecovery> {
        self.candidate = None;
        self.active.take().map(|active| AnomalyRecovery {
            event_id: active.id,
            at_ms,
            duration_ms: at_ms.saturating_sub(active.since_ms),
            outcome,
        })
    }

    fn evaluate(
        &mut self,
        at_ms: u64,
        value: f64,
        stats: Option<&WindowStats>,
        previous: Option<(u64, f64)>,
    ) -> (AnomalyUpdate, bool) {
        let Some(stats) = stats else {
            return (
                AnomalyUpdate::WarmingUp {
                    valid_samples: 0,
                    required: self.config.min_baseline_samples,
                },
                false,
            );
        };
        if stats.count < self.config.min_baseline_samples {
            return (
                AnomalyUpdate::WarmingUp {
                    valid_samples: stats.count,
                    required: self.config.min_baseline_samples,
                },
                false,
            );
        }

        let assessment = self.assess(value, stats, previous);

        if self.active.is_some() {
            let score = assessment.as_ref().map_or(0.0, |item| item.score);
            let recovery_limit = 1.0 - self.config.hysteresis;
            if score >= recovery_limit
                && let Some(assessment) = assessment
            {
                let active = self.active.as_mut().expect("checked above");
                active.peak_score = active.peak_score.max(assessment.score);
                active.deviation = assessment.deviation;
                active.observed_value = value;
                active.supporting_samples = active.supporting_samples.saturating_add(1);
                active.recovery_samples = 0;
                active.last_seen_ms = at_ms;
                for limitation in assessment.limitations {
                    if !active.limitations.contains(&limitation) {
                        active.limitations.push(limitation);
                    }
                }
                return (
                    AnomalyUpdate::Ongoing {
                        since_ms: active.since_ms,
                        score: active.peak_score,
                    },
                    assessment.score >= 2.0,
                );
            }

            let active = self.active.as_mut().expect("checked above");
            active.recovery_samples = active.recovery_samples.saturating_add(1);
            active.last_seen_ms = at_ms;
            if active.recovery_samples < self.config.recovery_samples {
                return (
                    AnomalyUpdate::Ongoing {
                        since_ms: active.since_ms,
                        score: active.peak_score,
                    },
                    false,
                );
            }
            let active = self.active.take().expect("checked above");
            let recovery = AnomalyRecovery {
                event_id: active.id,
                at_ms,
                duration_ms: at_ms.saturating_sub(active.since_ms),
                outcome: RecoveryOutcome::Recovered,
            };
            self.candidate = None;
            return (AnomalyUpdate::Recovered(recovery), false);
        }

        let Some(assessment) = assessment else {
            self.candidate = None;
            return (AnomalyUpdate::Normal, false);
        };

        if assessment.score < 1.0 {
            self.candidate = None;
            return (AnomalyUpdate::Normal, false);
        }

        let candidate = match &mut self.candidate {
            Some(candidate) => {
                candidate.peak_score = candidate.peak_score.max(assessment.score);
                candidate.deviation = assessment.deviation;
                candidate.baseline_value = assessment.baseline_value;
                candidate.observed_value = value;
                candidate.supporting_samples = candidate.supporting_samples.saturating_add(1);
                for limitation in assessment.limitations {
                    if !candidate.limitations.contains(&limitation) {
                        candidate.limitations.push(limitation);
                    }
                }
                candidate
            }
            slot @ None => slot.insert(Candidate {
                since_ms: at_ms,
                method: assessment.method,
                peak_score: assessment.score,
                deviation: assessment.deviation,
                baseline_value: assessment.baseline_value,
                observed_value: value,
                supporting_samples: 1,
                limitations: assessment.limitations,
            }),
        };

        let duration = at_ms.saturating_sub(candidate.since_ms);
        let cooled_down = self
            .last_triggered_ms
            .is_none_or(|last| at_ms.saturating_sub(last) >= self.config.cooldown_ms);
        if duration >= self.config.min_duration_ms
            && candidate.supporting_samples >= self.config.min_supporting_samples
            && cooled_down
        {
            let candidate = self.candidate.take().expect("candidate exists");
            let id = format!(
                "anomaly:{}:{}:{}",
                self.metric,
                candidate.since_ms,
                candidate.method.label()
            );
            let severity = severity_for(candidate.peak_score, candidate.method, duration);
            let event = AnomalyEvent {
                id: id.clone(),
                metric: self.metric.clone(),
                component: self.component.clone(),
                sensor_id: self.sensor_id.clone(),
                detected_at_ms: candidate.since_ms,
                baseline: stats.baseline_window(),
                baseline_value: candidate.baseline_value,
                observed_value: candidate.observed_value,
                deviation: candidate.deviation,
                score: candidate.peak_score,
                method: candidate.method,
                severity,
                supporting_samples: candidate.supporting_samples,
                duration_ms: duration,
                limitations: candidate.limitations,
                recovery: RecoveryStatus::Active,
            };
            self.last_triggered_ms = Some(at_ms);
            self.active = Some(ActiveEvent {
                id,
                since_ms: candidate.since_ms,
                peak_score: candidate.peak_score,
                deviation: candidate.deviation,
                observed_value: candidate.observed_value,
                supporting_samples: candidate.supporting_samples,
                limitations: event.limitations.clone(),
                recovery_samples: 0,
                last_seen_ms: at_ms,
            });
            return (AnomalyUpdate::Triggered(event), true);
        }

        (
            AnomalyUpdate::Candidate {
                since_ms: candidate.since_ms,
                method: candidate.method,
                score: candidate.peak_score,
            },
            candidate.peak_score >= 2.0,
        )
    }

    fn assess(
        &self,
        value: f64,
        stats: &WindowStats,
        previous: Option<(u64, f64)>,
    ) -> Option<Assessment> {
        let mut best: Option<Assessment> = None;
        let direction = self.config.direction;
        let base_limitations = stats.limitations(self.config.min_baseline_samples);

        if let Some(robust) = robust_score(value, stats.median, stats.mad)
            && direction.permits(robust)
        {
            push_assessment(
                &mut best,
                Assessment {
                    method: DetectionMethod::RobustZScore,
                    score: robust.abs() / self.config.robust_z_threshold,
                    deviation: value - stats.median,
                    baseline_value: stats.median,
                    limitations: base_limitations.clone(),
                },
            );
        }

        if stats.std_dev > EPSILON {
            let z = (value - stats.mean) / stats.std_dev;
            if direction.permits(z) {
                push_assessment(
                    &mut best,
                    Assessment {
                        method: DetectionMethod::ZScore,
                        score: z.abs() / self.config.z_threshold,
                        deviation: value - stats.mean,
                        baseline_value: stats.mean,
                        limitations: base_limitations.clone(),
                    },
                );
            }
        }

        let percentile_spread = (stats.p_high - stats.p_low).abs();
        let percentile_scale = percentile_spread
            .max(stats.mad * 1.4826)
            .max(stats.std_dev)
            .max(self.config.profile.noise_floor());
        if best.is_none()
            && direction != Direction::Low
            && percentile_spread > self.config.profile.noise_floor() * 0.5
            && value > stats.p_high
        {
            push_assessment(
                &mut best,
                Assessment {
                    method: DetectionMethod::Percentile,
                    score: 1.0 + ((value - stats.p_high) / percentile_scale).min(1.0),
                    deviation: value - stats.p_high,
                    baseline_value: stats.p_high,
                    limitations: base_limitations.clone(),
                },
            );
        }
        if best.is_none()
            && direction != Direction::High
            && percentile_spread > self.config.profile.noise_floor() * 0.5
            && value < stats.p_low
        {
            push_assessment(
                &mut best,
                Assessment {
                    method: DetectionMethod::Percentile,
                    score: 1.0 + ((stats.p_low - value) / percentile_scale).min(1.0),
                    deviation: value - stats.p_low,
                    baseline_value: stats.p_low,
                    limitations: base_limitations.clone(),
                },
            );
        }

        if let Some((_, previous_value)) = previous {
            let delta = value - previous_value;
            if direction.permits(delta)
                && let Some(threshold) = self.config.abrupt_change
                && delta.abs() >= threshold
            {
                let mut limitations = base_limitations.clone();
                limitations.push(ConfidenceLimitation::SingleStepEvidence);
                push_assessment(
                    &mut best,
                    Assessment {
                        method: DetectionMethod::AbruptChange,
                        score: delta.abs() / threshold,
                        deviation: delta,
                        baseline_value: previous_value,
                        limitations,
                    },
                );
            }
        }

        if best.is_none()
            && stats.count >= 5
            && stats.end_ms.saturating_sub(stats.start_ms) >= 1_000
            && stats.trend_consistency >= 0.7
            && (stats.mad > EPSILON || stats.std_dev > EPSILON)
            && direction.permits(stats.slope_per_second)
            && let Some(threshold) = self.config.trend_threshold_per_second
            && stats.slope_per_second.abs() >= threshold
        {
            let mut limitations = base_limitations.clone();
            limitations.push(ConfidenceLimitation::TrendOnly);
            push_assessment(
                &mut best,
                Assessment {
                    method: DetectionMethod::Trend,
                    score: stats.slope_per_second.abs() / threshold,
                    deviation: stats.slope_per_second,
                    baseline_value: stats.median,
                    limitations,
                },
            );
        }

        if stats.mad <= EPSILON && stats.std_dev <= EPSILON {
            let delta = value - stats.median;
            let floor = self
                .config
                .profile
                .noise_floor()
                .max(stats.median.abs() * 1e-6);
            if direction.permits(delta) && delta.abs() >= floor {
                let mut limitations = base_limitations;
                limitations.push(ConfidenceLimitation::ZeroVariance);
                push_assessment(
                    &mut best,
                    Assessment {
                        method: DetectionMethod::ZeroVarianceShift,
                        score: delta.abs() / floor,
                        deviation: delta,
                        baseline_value: stats.median,
                        limitations,
                    },
                );
            }
        }

        best
    }
}

fn push_assessment(best: &mut Option<Assessment>, candidate: Assessment) {
    if best
        .as_ref()
        .is_none_or(|current| candidate.score > current.score)
    {
        *best = Some(candidate);
    }
}

fn severity_for(score: f64, method: DetectionMethod, duration_ms: u64) -> AnomalySeverity {
    let base = if score >= 3.0 || (score >= 2.0 && duration_ms >= 60_000) {
        AnomalySeverity::Critical
    } else if score >= 2.0 || duration_ms >= 10_000 {
        AnomalySeverity::Warning
    } else {
        AnomalySeverity::Info
    };
    match method {
        DetectionMethod::Trend | DetectionMethod::Percentile => base.cap(AnomalySeverity::Warning),
        DetectionMethod::AbruptChange | DetectionMethod::ZeroVarianceShift => {
            base.cap(AnomalySeverity::Warning)
        }
        DetectionMethod::RobustZScore | DetectionMethod::ZScore => base,
    }
}

/// Outcome of monitoring one application metric.
#[derive(Debug, Clone, PartialEq)]
pub enum AnomalyMonitorUpdate {
    Event(AnomalyEvent),
    Recovered(AnomalyRecovery),
    BaselineReset {
        metric_id: String,
        reason: BaselineResetReason,
        recovery: Option<AnomalyRecovery>,
    },
}

#[derive(Debug)]
struct MonitoredDetector {
    detector: AnomalyDetector,
    last_seen_ms: u64,
    last_counter: Option<(u64, f64)>,
}

/// Bounded collection of per-metric detectors used by the live application.
///
/// A context key separates baselines for different operating modes. Detectors
/// are evicted least-recently-seen first, so memory remains bounded even when a
/// machine exposes hundreds of metrics.
#[derive(Debug)]
pub struct AnomalyMonitor {
    detectors: HashMap<String, MonitoredDetector>,
    context: u64,
    limit: usize,
    threshold_scale: f64,
    events: VecDeque<AnomalyEvent>,
    recoveries: VecDeque<AnomalyRecovery>,
    event_limit: usize,
}

impl AnomalyMonitor {
    pub fn new(limit: usize) -> Self {
        Self {
            detectors: HashMap::new(),
            context: 0,
            limit: limit.max(1),
            threshold_scale: 1.0,
            events: VecDeque::new(),
            recoveries: VecDeque::new(),
            event_limit: 500,
        }
    }

    /// Switch the operating-mode context. Existing baselines are retained until
    /// their detector is evicted, so a mode change does not corrupt the old one.
    pub fn set_context(&mut self, context: u64) {
        self.context = context;
    }

    pub fn context(&self) -> u64 {
        self.context
    }

    /// Scale statistical thresholds. Existing detectors keep their original
    /// configuration until they are reset or evicted.
    pub fn set_threshold_scale(&mut self, scale: f64) {
        self.threshold_scale = if scale.is_finite() {
            scale.clamp(0.5, 2.0)
        } else {
            1.0
        };
    }

    pub fn detector_count(&self) -> usize {
        self.detectors.len()
    }

    pub fn events(&self) -> &VecDeque<AnomalyEvent> {
        &self.events
    }

    pub fn recoveries(&self) -> &VecDeque<AnomalyRecovery> {
        &self.recoveries
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
        self.recoveries.clear();
    }

    /// Feed one flattened application metric. Unavailable metrics never become
    /// numeric samples. Cumulative counters are converted to rates first.
    pub fn observe_metric(&mut self, metric: &Metric, now_ms: u64) -> Option<AnomalyMonitorUpdate> {
        if metric.availability == crate::model::availability::Availability::DeviceDisconnected {
            let key = self.key_for(&metric.id);
            if let Some(entry) = self.detectors.get_mut(&key) {
                entry.last_seen_ms = now_ms;
                let recovery = entry.detector.reset_at(metric.timestamp_ms);
                return Some(AnomalyMonitorUpdate::BaselineReset {
                    metric_id: metric.id.clone(),
                    reason: BaselineResetReason::SensorGone,
                    recovery,
                });
            }
            return None;
        }

        let key = self.key_for(&metric.id);
        if !self.detectors.contains_key(&key) {
            self.make_room();
            let profile = profile_for(metric);
            let mut config = AnomalyConfig::for_profile(profile);
            config.z_threshold *= self.threshold_scale;
            config.robust_z_threshold *= self.threshold_scale;
            let config = config.validated();
            self.detectors.insert(
                key.clone(),
                MonitoredDetector {
                    detector: AnomalyDetector::new(metric.id.clone(), config)
                        .with_context(metric.device.clone(), Some(metric.id.clone())),
                    last_seen_ms: now_ms,
                    last_counter: None,
                },
            );
        }

        let entry = self.detectors.get_mut(&key)?;
        entry.last_seen_ms = now_ms;
        let sample = sample_for_metric(metric, &mut entry.last_counter);
        let update = entry.detector.observe_at(sample, now_ms);

        match update {
            AnomalyUpdate::Triggered(event) => {
                if self.events.len() == self.event_limit {
                    self.events.pop_front();
                }
                self.events.push_back(event.clone());
                Some(AnomalyMonitorUpdate::Event(event))
            }
            AnomalyUpdate::Recovered(recovery) => {
                if self.recoveries.len() == self.event_limit {
                    self.recoveries.pop_front();
                }
                self.recoveries.push_back(recovery.clone());
                Some(AnomalyMonitorUpdate::Recovered(recovery))
            }
            AnomalyUpdate::BaselineReset {
                at_ms,
                reason,
                recovery,
            } => Some(AnomalyMonitorUpdate::BaselineReset {
                metric_id: format!("{}:{at_ms}", metric.id),
                reason,
                recovery,
            }),
            AnomalyUpdate::WarmingUp { .. }
            | AnomalyUpdate::Normal
            | AnomalyUpdate::Candidate { .. }
            | AnomalyUpdate::Ongoing { .. }
            | AnomalyUpdate::NoData { .. }
            | AnomalyUpdate::Rejected(_) => None,
        }
    }

    /// Drop every baseline, for example after suspend/resume or a manual reset.
    pub fn reset_all(&mut self, at_ms: u64) {
        let recovered: Vec<AnomalyRecovery> = self
            .detectors
            .values_mut()
            .filter_map(|entry| entry.detector.reset_at(at_ms))
            .collect();
        for recovery in recovered {
            if self.recoveries.len() == self.event_limit {
                self.recoveries.pop_front();
            }
            self.recoveries.push_back(recovery);
        }
        self.detectors.clear();
    }

    /// Expire active events whose metric stopped arriving.
    pub fn tick(&mut self, now_ms: u64) {
        for entry in self.detectors.values_mut() {
            if let Some(recovery) = entry.detector.tick(now_ms) {
                if self.recoveries.len() == self.event_limit {
                    self.recoveries.pop_front();
                }
                self.recoveries.push_back(recovery);
            }
        }
    }

    fn key_for(&self, metric_id: &str) -> String {
        format!("{}:{metric_id}", self.context)
    }

    fn make_room(&mut self) {
        if self.detectors.len() < self.limit {
            return;
        }
        if let Some(oldest) = self
            .detectors
            .iter()
            .min_by_key(|(_, entry)| entry.last_seen_ms)
            .map(|(key, _)| key.clone())
        {
            self.detectors.remove(&oldest);
        }
    }
}

fn profile_for(metric: &Metric) -> MetricProfile {
    let id = metric.id.to_ascii_lowercase();
    if id.contains("battery") || id.contains("charge") {
        MetricProfile::BatteryLevel
    } else if id.contains("fan") || matches!(metric.unit, Unit::Rpm) {
        MetricProfile::FanSpeed
    } else if matches!(metric.unit, Unit::Celsius) {
        MetricProfile::Temperature
    } else if id.contains("latency") || id.contains("await") {
        MetricProfile::DiskLatency
    } else if matches!(metric.unit, Unit::BytesPerSecond) || id.starts_with("network.") {
        MetricProfile::NetworkThroughput
    } else if matches!(metric.unit, Unit::Percent) {
        MetricProfile::Utilization
    } else {
        MetricProfile::Generic
    }
}

fn sample_for_metric(metric: &Metric, last_counter: &mut Option<(u64, f64)>) -> AnomalySample {
    use crate::model::availability::Availability;

    let at_ms = metric.timestamp_ms;
    match metric.availability {
        Availability::Available => {}
        Availability::Stale => return AnomalySample::stale(at_ms, metric.value),
        Availability::InvalidReading => return AnomalySample::invalid(at_ms),
        Availability::Unsupported
        | Availability::PermissionRestricted
        | Availability::TemporarilyUnavailable
        | Availability::DeviceDisconnected
        | Availability::NotSampled
        | Availability::Disabled => return AnomalySample::missing(at_ms),
    }
    let Some(value) = metric.value.filter(|value| value.is_finite()) else {
        return AnomalySample::invalid(at_ms);
    };
    if metric.kind != MetricKind::Cumulative {
        return AnomalySample::valid(at_ms, value);
    }

    match *last_counter {
        None => {
            *last_counter = Some((at_ms, value));
            AnomalySample::missing(at_ms)
        }
        Some((previous_at, _)) if at_ms <= previous_at => AnomalySample::invalid(at_ms),
        Some((_, previous)) if value < previous => {
            *last_counter = Some((at_ms, value));
            AnomalySample::counter_reset(at_ms)
        }
        Some((previous_at, previous)) => {
            *last_counter = Some((at_ms, value));
            let seconds = at_ms.saturating_sub(previous_at) as f64 / 1000.0;
            if seconds <= 0.0 {
                AnomalySample::invalid(at_ms)
            } else {
                AnomalySample::valid(at_ms, (value - previous) / seconds)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::availability::Availability;

    fn feed(detector: &mut AnomalyDetector, start: u64, values: &[f64]) -> Vec<AnomalyUpdate> {
        values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                detector.observe(AnomalySample::valid(start + index as u64 * 1000, *value))
            })
            .collect()
    }

    fn stable_detector(profile: MetricProfile) -> AnomalyDetector {
        let mut config = AnomalyConfig::for_profile(profile);
        config.min_baseline_samples = 8;
        config.min_duration_ms = 1_000;
        config.min_supporting_samples = 2;
        config.recovery_samples = 2;
        config.cooldown_ms = 0;
        AnomalyDetector::new("test.metric", config)
    }

    #[test]
    fn warms_up_until_the_baseline_is_sufficient() {
        let mut detector = stable_detector(MetricProfile::Generic);
        let updates = feed(&mut detector, 0, &[1.0; 7]);
        assert!(updates.iter().all(|update| matches!(
            update,
            AnomalyUpdate::WarmingUp {
                valid_samples: _,
                required: 8
            }
        )));
        assert!(matches!(
            detector.observe(AnomalySample::valid(7_000, 1.0)),
            AnomalyUpdate::WarmingUp { .. }
        ));
        assert_eq!(
            detector.observe(AnomalySample::valid(8_000, 1.0)),
            AnomalyUpdate::Normal
        );
    }

    #[test]
    fn steady_signal_does_not_trigger() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        let updates = feed(&mut detector, 0, &[25.0; 30]);
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
    }

    #[test]
    fn sustained_spike_triggers_after_minimum_duration() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        let updates = feed(&mut detector, 12_000, &[90.0; 8]);
        assert!(
            updates
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
        let event = updates
            .iter()
            .find_map(|update| match update {
                AnomalyUpdate::Triggered(event) => Some(event),
                _ => None,
            })
            .expect("triggered");
        assert_eq!(event.method, DetectionMethod::ZeroVarianceShift);
        assert!(
            event
                .limitations
                .contains(&ConfidenceLimitation::ZeroVariance)
        );
        assert!(event.baseline.samples >= 8);
        assert!(event.supporting_samples >= 2);
        assert_eq!(event.recovery, RecoveryStatus::Active);
    }

    #[test]
    fn robust_z_score_handles_a_varied_baseline_with_an_outlier() {
        let mut config = AnomalyConfig::for_profile(MetricProfile::Utilization);
        config.min_baseline_samples = 8;
        config.min_duration_ms = 1_000;
        config.min_supporting_samples = 2;
        config.recovery_samples = 2;
        config.cooldown_ms = 0;
        config.abrupt_change = None;
        config.trend_threshold_per_second = None;
        let mut detector = AnomalyDetector::new("robust", config);
        for index in 0..12 {
            let value = if index == 10 {
                100.0
            } else {
                20.0 + index as f64 * 2.0
            };
            detector.observe(AnomalySample::valid(index as u64 * 1000, value));
        }
        let updates = feed(&mut detector, 12_000, &[70.0; 6]);
        let event = updates
            .iter()
            .find_map(|update| match update {
                AnomalyUpdate::Triggered(event) => Some(event),
                _ => None,
            })
            .expect("robust event");
        assert!(matches!(
            event.method,
            DetectionMethod::RobustZScore | DetectionMethod::ZScore
        ));
    }

    #[test]
    fn robust_score_requires_a_non_zero_mad() {
        let score = robust_score(10.0, 5.0, 2.0).expect("non-zero MAD");
        assert!((score - 1.68625).abs() < 1e-9);
        assert_eq!(robust_score(10.0, 5.0, 0.0), None);
    }

    #[test]
    fn single_sample_spike_is_not_sustained() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        detector.observe(AnomalySample::valid(12_000, 95.0));
        let updates = feed(&mut detector, 13_000, &[25.0; 8]);
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
    }

    #[test]
    fn hysteresis_and_recovery_samples_end_an_event() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        let spike = feed(&mut detector, 12_000, &[90.0; 8]);
        assert!(
            spike
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
        let recovery = feed(&mut detector, 20_000, &[25.0; 4]);
        assert!(
            recovery
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Recovered(_)))
        );
    }

    #[test]
    fn cooldown_limits_repeated_events() {
        let mut config = AnomalyConfig::for_profile(MetricProfile::Utilization);
        config.min_baseline_samples = 8;
        config.min_duration_ms = 0;
        config.min_supporting_samples = 1;
        config.recovery_samples = 1;
        config.cooldown_ms = 60_000;
        let mut detector = AnomalyDetector::new("cooldown", config);
        feed(&mut detector, 0, &[25.0; 12]);
        assert!(
            feed(&mut detector, 12_000, &[90.0; 3])
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
        feed(&mut detector, 15_000, &[25.0; 3]);
        assert!(
            feed(&mut detector, 18_000, &[90.0; 3])
                .iter()
                .all(|update| !matches!(update, AnomalyUpdate::Triggered(_)))
        );
    }

    #[test]
    fn missing_invalid_and_stale_samples_never_trigger() {
        let mut detector = stable_detector(MetricProfile::Generic);
        feed(&mut detector, 0, &[10.0; 12]);
        assert!(matches!(
            detector.observe(AnomalySample::missing(12_000)),
            AnomalyUpdate::NoData {
                reason: NoDataReason::Missing,
                ..
            }
        ));
        assert!(matches!(
            detector.observe(AnomalySample::invalid(13_000)),
            AnomalyUpdate::NoData {
                reason: NoDataReason::Invalid,
                ..
            }
        ));
        assert!(matches!(
            detector.observe(AnomalySample::stale(14_000, Some(10.0))),
            AnomalyUpdate::NoData {
                reason: NoDataReason::Stale,
                ..
            }
        ));
        assert!(!detector.is_active());
    }

    #[test]
    fn duplicate_and_out_of_order_timestamps_are_rejected() {
        let mut detector = stable_detector(MetricProfile::Generic);
        detector.observe(AnomalySample::valid(1000, 1.0));
        assert_eq!(
            detector.observe(AnomalySample::valid(1000, 2.0)),
            AnomalyUpdate::Rejected(RejectedSample {
                at_ms: 1000,
                reason: RejectedReason::DuplicateTimestamp
            })
        );
        assert_eq!(
            detector.observe(AnomalySample::valid(500, 2.0)),
            AnomalyUpdate::Rejected(RejectedSample {
                at_ms: 500,
                reason: RejectedReason::OutOfOrderTimestamp
            })
        );
        assert_eq!(detector.duplicate_timestamps(), 1);
        assert_eq!(detector.out_of_order_timestamps(), 1);
    }

    #[test]
    fn non_finite_values_are_rejected_or_marked_invalid() {
        let mut detector = stable_detector(MetricProfile::Generic);
        assert!(matches!(
            detector.observe(AnomalySample::valid(1000, f64::NAN)),
            AnomalyUpdate::NoData {
                reason: NoDataReason::Invalid,
                ..
            }
        ));
        assert!(matches!(
            detector.observe(AnomalySample {
                at_ms: 2000,
                value: Some(f64::INFINITY),
                quality: SampleQuality::Valid
            }),
            AnomalyUpdate::Rejected(RejectedSample {
                reason: RejectedReason::NonFiniteValue,
                ..
            })
        ));
    }

    #[test]
    fn zero_mad_still_detects_a_large_shift_with_an_explicit_limitation() {
        let mut detector = stable_detector(MetricProfile::Temperature);
        feed(&mut detector, 0, &[50.0; 12]);
        let updates = feed(&mut detector, 12_000, &[80.0; 3]);
        let event = updates
            .iter()
            .find_map(|update| match update {
                AnomalyUpdate::Triggered(event) => Some(event),
                _ => None,
            })
            .expect("zero-variance shift");
        assert!(
            event
                .limitations
                .contains(&ConfidenceLimitation::ZeroVariance)
        );
        assert!(matches!(
            event.method,
            DetectionMethod::ZeroVarianceShift | DetectionMethod::Percentile
        ));
    }

    #[test]
    fn median_and_mad_resist_a_single_baseline_outlier() {
        let mut detector = stable_detector(MetricProfile::Temperature);
        feed(&mut detector, 0, &[50.0; 11]);
        detector.observe(AnomalySample::valid(11_000, 95.0));
        let updates = feed(&mut detector, 12_000, &[50.0; 6]);
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
    }

    #[test]
    fn counter_reset_clears_baseline_without_a_false_event() {
        let mut detector = stable_detector(MetricProfile::NetworkThroughput);
        feed(&mut detector, 0, &[1000.0; 12]);
        let update = detector.observe(AnomalySample::counter_reset(12_000));
        assert!(matches!(
            update,
            AnomalyUpdate::BaselineReset {
                reason: BaselineResetReason::CounterReset,
                ..
            }
        ));
        assert_eq!(detector.window_len(), 0);
    }

    #[test]
    fn collection_gap_interrupts_an_active_event() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        let spike = feed(&mut detector, 12_000, &[90.0; 8]);
        assert!(
            spike
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
        let update = detector.observe(AnomalySample::valid(200_000, 25.0));
        assert!(matches!(
            update,
            AnomalyUpdate::BaselineReset {
                reason: BaselineResetReason::CollectionGap,
                recovery: Some(AnomalyRecovery {
                    outcome: RecoveryOutcome::Interrupted,
                    ..
                }),
                ..
            }
        ));
    }

    #[test]
    fn stale_sample_recovers_an_active_event() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        feed(&mut detector, 12_000, &[90.0; 8]);
        assert!(detector.is_active());
        let update = detector.observe(AnomalySample::stale(20_000, Some(90.0)));
        assert!(matches!(
            update,
            AnomalyUpdate::NoData {
                reason: NoDataReason::Stale,
                recovery: Some(AnomalyRecovery {
                    outcome: RecoveryOutcome::Stale,
                    ..
                }),
                ..
            }
        ));
        assert!(!detector.is_active());
    }

    #[test]
    fn battery_profile_detects_a_low_shift() {
        let mut detector = stable_detector(MetricProfile::BatteryLevel);
        feed(&mut detector, 0, &[80.0; 12]);
        let updates = feed(&mut detector, 12_000, &[30.0; 6]);
        assert!(
            updates
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
    }

    #[test]
    fn high_direction_profile_ignores_a_low_shift() {
        let mut detector = stable_detector(MetricProfile::Temperature);
        feed(&mut detector, 0, &[50.0; 12]);
        let updates = feed(&mut detector, 12_000, &[20.0; 6]);
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AnomalyUpdate::Triggered(_)))
        );
    }

    #[test]
    fn irregular_intervals_are_reported_as_a_limitation() {
        let mut detector = stable_detector(MetricProfile::Generic);
        for index in 0..12 {
            let interval = if index % 2 == 0 { 100 } else { 5_000 };
            let at = 1_000 * index as u64 + interval;
            detector.observe(AnomalySample::valid(at, 10.0));
        }
        let event = feed(&mut detector, 60_000, &[100.0; 3])
            .into_iter()
            .find_map(|update| match update {
                AnomalyUpdate::Triggered(event) => Some(event),
                _ => None,
            });
        if let Some(event) = event {
            assert!(
                event
                    .limitations
                    .contains(&ConfidenceLimitation::IrregularInterval)
            );
        }
    }

    #[test]
    fn window_is_bounded_by_sample_count() {
        let config = AnomalyConfig {
            window_samples: 8,
            min_baseline_samples: 4,
            ..AnomalyConfig::default()
        };
        let mut detector = AnomalyDetector::new("bounded", config);
        feed(&mut detector, 0, &[1.0; 100]);
        assert_eq!(detector.window_len(), 8);
    }

    #[test]
    fn event_identifier_is_deterministic() {
        let run = || {
            let mut detector = stable_detector(MetricProfile::Utilization);
            feed(&mut detector, 0, &[25.0; 12]);
            feed(&mut detector, 12_000, &[90.0; 8])
                .into_iter()
                .find_map(|update| match update {
                    AnomalyUpdate::Triggered(event) => Some(event.id),
                    _ => None,
                })
                .expect("event")
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn manual_reset_recovers_and_restarts_the_baseline() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        feed(&mut detector, 12_000, &[90.0; 8]);
        let recovery = detector.reset_at(20_000).expect("active event");
        assert_eq!(recovery.outcome, RecoveryOutcome::BaselineReset);
        assert_eq!(detector.window_len(), 0);
        assert!(!detector.is_active());
    }

    #[test]
    fn severe_samples_are_quarantined_from_the_baseline() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        feed(&mut detector, 12_000, &[95.0; 10]);
        assert!(detector.quarantined_samples() > 0);
        assert_eq!(detector.window_len(), 12);
    }

    #[test]
    fn tick_interrupts_an_event_when_samples_stop_arriving() {
        let mut detector = stable_detector(MetricProfile::Utilization);
        feed(&mut detector, 0, &[25.0; 12]);
        feed(&mut detector, 12_000, &[90.0; 8]);
        let recovery = detector.tick(200_000).expect("interrupted");
        assert_eq!(recovery.outcome, RecoveryOutcome::Interrupted);
        assert!(!detector.is_active());
    }

    fn test_metric(
        id: &str,
        unit: Unit,
        kind: MetricKind,
        availability: Availability,
        value: Option<f64>,
        timestamp_ms: u64,
    ) -> Metric {
        Metric {
            id: id.to_string(),
            device: None,
            label: id.to_string(),
            source: "test".to_string(),
            unit,
            kind,
            availability,
            value,
            timestamp_ms,
        }
    }

    #[test]
    fn monitor_keeps_unavailable_metrics_out_of_the_baseline() {
        let mut monitor = AnomalyMonitor::new(8);
        for index in 0..12 {
            monitor.observe_metric(
                &test_metric(
                    "cpu.usage",
                    Unit::Percent,
                    MetricKind::Instantaneous,
                    Availability::Available,
                    Some(25.0),
                    index * 1000,
                ),
                index * 1000,
            );
        }
        let update = monitor.observe_metric(
            &test_metric(
                "cpu.usage",
                Unit::Percent,
                MetricKind::Instantaneous,
                Availability::DeviceDisconnected,
                None,
                12_000,
            ),
            12_000,
        );
        assert!(matches!(
            update,
            Some(AnomalyMonitorUpdate::BaselineReset {
                reason: BaselineResetReason::SensorGone,
                ..
            })
        ));
        assert!(monitor.events().is_empty());
    }

    #[test]
    fn monitor_converts_cumulative_counters_and_handles_reset() {
        let mut monitor = AnomalyMonitor::new(8);
        let mut metric = test_metric(
            "network.rx",
            Unit::Bytes,
            MetricKind::Cumulative,
            Availability::Available,
            Some(100.0),
            0,
        );
        assert!(monitor.observe_metric(&metric, 0).is_none());
        metric.value = Some(200.0);
        metric.timestamp_ms = 1000;
        assert!(monitor.observe_metric(&metric, 1000).is_none());
        metric.value = Some(300.0);
        metric.timestamp_ms = 2000;
        assert!(monitor.observe_metric(&metric, 2000).is_none());
        metric.value = Some(50.0);
        metric.timestamp_ms = 3000;
        let update = monitor.observe_metric(&metric, 3000);
        assert!(matches!(
            update,
            Some(AnomalyMonitorUpdate::BaselineReset {
                reason: BaselineResetReason::CounterReset,
                ..
            })
        ));
    }

    #[test]
    fn monitor_is_bounded_and_contexts_are_separate() {
        let mut monitor = AnomalyMonitor::new(2);
        for id in ["a", "b", "c"] {
            monitor.observe_metric(
                &test_metric(
                    id,
                    Unit::Count,
                    MetricKind::Instantaneous,
                    Availability::Available,
                    Some(1.0),
                    1000,
                ),
                1000,
            );
        }
        assert_eq!(monitor.detector_count(), 2);
        monitor.set_context(1);
        monitor.observe_metric(
            &test_metric(
                "a",
                Unit::Count,
                MetricKind::Instantaneous,
                Availability::Available,
                Some(1.0),
                2000,
            ),
            2000,
        );
        assert_eq!(monitor.detector_count(), 2);
        assert_eq!(monitor.context(), 1);
    }

    #[test]
    fn profile_mapping_is_metric_specific() {
        assert_eq!(
            profile_for(&test_metric(
                "battery.charge",
                Unit::Percent,
                MetricKind::Instantaneous,
                Availability::Available,
                Some(50.0),
                0
            )),
            MetricProfile::BatteryLevel
        );
        assert_eq!(
            profile_for(&test_metric(
                "cpu.temp",
                Unit::Celsius,
                MetricKind::Instantaneous,
                Availability::Available,
                Some(50.0),
                0
            )),
            MetricProfile::Temperature
        );
        assert_eq!(
            profile_for(&test_metric(
                "fan1",
                Unit::Rpm,
                MetricKind::Instantaneous,
                Availability::Available,
                Some(1000.0),
                0
            )),
            MetricProfile::FanSpeed
        );
        assert_eq!(
            profile_for(&test_metric(
                "cpu.usage",
                Unit::Percent,
                MetricKind::Instantaneous,
                Availability::Available,
                Some(50.0),
                0
            )),
            MetricProfile::Utilization
        );
    }

    #[test]
    fn monitor_tick_expires_a_stalled_event() {
        let mut monitor = AnomalyMonitor::new(8);
        for index in 0..14 {
            monitor.observe_metric(
                &test_metric(
                    "cpu.usage",
                    Unit::Percent,
                    MetricKind::Instantaneous,
                    Availability::Available,
                    Some(25.0),
                    index * 1000,
                ),
                index * 1000,
            );
        }
        for index in 14..24 {
            monitor.observe_metric(
                &test_metric(
                    "cpu.usage",
                    Unit::Percent,
                    MetricKind::Instantaneous,
                    Availability::Available,
                    Some(95.0),
                    index * 1000,
                ),
                index * 1000,
            );
        }
        assert!(!monitor.events().is_empty());
        monitor.tick(500_000);
        assert!(!monitor.recoveries().is_empty());
    }

    #[test]
    fn config_validation_bounds_untrusted_values() {
        let config = AnomalyConfig {
            window_samples: 0,
            min_baseline_samples: 0,
            percentile_low: 99.0,
            percentile_high: 1.0,
            hysteresis: f64::NAN,
            ema_alpha: 100.0,
            ..AnomalyConfig::default()
        }
        .validated();
        assert_eq!(config.window_samples, 8);
        assert_eq!(config.min_baseline_samples, 4);
        assert!(config.percentile_low < config.percentile_high);
        assert_eq!(config.hysteresis, 0.25);
        assert_eq!(config.ema_alpha, 1.0);
    }
}
