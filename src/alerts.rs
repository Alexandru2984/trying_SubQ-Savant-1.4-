//! Optional local alerting with hysteresis, minimum duration and cooldown.
//!
//! Thresholds are user-defined. They are never presented as hardware safety
//! limits, and alerts never trigger hardware control or system shutdown.

use std::collections::HashMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::model::snapshot::Snapshot;

/// Metric an alert can watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertMetric {
    CpuTemperature,
    GpuTemperature,
    StorageTemperature,
    MemoryUtilization,
    StorageUtilization,
    BatteryLevel,
}

impl AlertMetric {
    pub const ALL: [Self; 6] = [
        Self::CpuTemperature,
        Self::GpuTemperature,
        Self::StorageTemperature,
        Self::MemoryUtilization,
        Self::StorageUtilization,
        Self::BatteryLevel,
    ];

    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|value| *value == self)
            .unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::CpuTemperature => "alert.metric.cpu_temperature",
            Self::GpuTemperature => "alert.metric.gpu_temperature",
            Self::StorageTemperature => "alert.metric.storage_temperature",
            Self::MemoryUtilization => "alert.metric.memory_utilization",
            Self::StorageUtilization => "alert.metric.storage_utilization",
            Self::BatteryLevel => "alert.metric.battery_level",
        }
    }

    /// Whether the alert fires when the value goes above or below the
    /// threshold.
    pub fn fires_above(self) -> bool {
        !matches!(self, Self::BatteryLevel)
    }

    pub fn unit(self) -> crate::model::Unit {
        match self {
            Self::CpuTemperature | Self::GpuTemperature | Self::StorageTemperature => {
                crate::model::Unit::Celsius
            }
            Self::MemoryUtilization | Self::StorageUtilization | Self::BatteryLevel => {
                crate::model::Unit::Percent
            }
        }
    }
}

/// A user-defined threshold rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRule {
    pub id: String,
    pub metric: AlertMetric,
    pub threshold: f64,
    /// Value the metric must fall back below (above for "low" alerts) before
    /// the rule can fire again.
    pub hysteresis: f64,
    pub min_duration_s: u64,
    pub cooldown_s: u64,
    pub enabled: bool,
    /// Optional binding to one concrete sensor. `None` uses the aggregate.
    #[serde(default)]
    pub sensor_id: Option<String>,
}

impl AlertRule {
    /// Create an enabled rule. The threshold is a user choice, not a
    /// hardware-derived limit.
    pub fn new(id: impl Into<String>, metric: AlertMetric, threshold: f64) -> Self {
        Self {
            id: id.into(),
            metric,
            threshold,
            hysteresis: 2.0,
            min_duration_s: 5,
            cooldown_s: 60,
            enabled: true,
            sensor_id: None,
        }
    }

    /// Clamp untrusted persisted values to bounded ranges.
    pub fn validated(mut self) -> Self {
        if !self.threshold.is_finite() {
            self.threshold = 0.0;
        }
        self.hysteresis = if self.hysteresis.is_finite() {
            self.hysteresis.clamp(0.0, 100.0)
        } else {
            0.0
        };
        self.min_duration_s = self.min_duration_s.min(3600);
        self.cooldown_s = self.cooldown_s.min(86_400);
        if let Some(id) = &self.sensor_id
            && (id.is_empty() || id.chars().count() > 128 || id.chars().any(char::is_control))
        {
            self.sensor_id = None;
        }
        self
    }
}

/// Emitted when a rule actually fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub rule_id: String,
    pub metric: AlertMetric,
    pub value: f64,
    pub threshold: f64,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Default)]
struct RuleState {
    breached_since: Option<Instant>,
    last_fired: Option<Instant>,
}

/// Stateful alert evaluator.
#[derive(Debug, Default)]
pub struct AlertEngine {
    states: HashMap<String, RuleState>,
    /// Recent events, bounded.
    pub history: Vec<AlertEvent>,
}

/// Maximum retained alert events in memory.
pub const ALERT_HISTORY_LIMIT: usize = 200;

impl AlertEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluate all enabled rules against current values.
    pub fn evaluate(
        &mut self,
        rules: &[AlertRule],
        values: &HashMap<AlertMetric, f64>,
        now: Instant,
        now_ms: u64,
    ) -> Vec<AlertEvent> {
        self.evaluate_with(rules, |rule| values.get(&rule.metric).copied(), now, now_ms)
    }

    /// Evaluate with a resolver so device-bound rules use their own sensor.
    pub fn evaluate_with(
        &mut self,
        rules: &[AlertRule],
        mut resolve: impl FnMut(&AlertRule) -> Option<f64>,
        now: Instant,
        now_ms: u64,
    ) -> Vec<AlertEvent> {
        let mut events = Vec::new();
        let active: Vec<&str> = rules.iter().map(|rule| rule.id.as_str()).collect();
        self.states.retain(|id, _| active.contains(&id.as_str()));
        for rule in rules.iter().filter(|rule| rule.enabled) {
            let Some(value) = resolve(rule).filter(|v| v.is_finite()) else {
                self.states.remove(&rule.id);
                continue;
            };
            let state = self.states.entry(rule.id.clone()).or_default();
            let above = rule.metric.fires_above();
            let breached = if above {
                value >= rule.threshold
            } else {
                value <= rule.threshold
            };
            let recovered = if above {
                value < rule.threshold - rule.hysteresis
            } else {
                value > rule.threshold + rule.hysteresis
            };
            if recovered {
                state.breached_since = None;
                continue;
            }
            if !breached {
                continue;
            }
            let since = *state.breached_since.get_or_insert(now);
            let sustained = now.duration_since(since).as_secs() >= rule.min_duration_s;
            let cooled_down = state
                .last_fired
                .is_none_or(|last| now.duration_since(last).as_secs() >= rule.cooldown_s);
            if sustained && cooled_down {
                state.last_fired = Some(now);
                // Require a fresh breach window after firing.
                state.breached_since = Some(now);
                let event = AlertEvent {
                    rule_id: rule.id.clone(),
                    metric: rule.metric,
                    value,
                    threshold: rule.threshold,
                    at_ms: now_ms,
                };
                self.history.push(event.clone());
                if self.history.len() > ALERT_HISTORY_LIMIT {
                    self.history
                        .drain(0..self.history.len() - ALERT_HISTORY_LIMIT);
                }
                events.push(event);
            }
        }
        events
    }
}

/// Resolve one rule's value: its bound sensor when compatible and available,
/// otherwise the aggregate metric.
pub fn rule_value(
    snapshot: &Snapshot,
    rule: &AlertRule,
    aggregates: &HashMap<AlertMetric, f64>,
) -> Option<f64> {
    if let Some(id) = &rule.sensor_id {
        let sensor = snapshot.sensors.iter().find(|sensor| &sensor.id == id)?;
        if !sensor.availability.is_available() || sensor.unit != rule.metric.unit() {
            return None;
        }
        return sensor.value.filter(|value| value.is_finite());
    }
    aggregates.get(&rule.metric).copied()
}

/// Aggregate current values for alert metrics from a snapshot.
///
/// Temperatures use the maximum across devices; utilization uses the highest
/// single device (never an overlapping sum); battery uses the lowest charge.
pub fn values_from_snapshot(snapshot: &Snapshot) -> HashMap<AlertMetric, f64> {
    let mut values = HashMap::new();

    let mut cpu_temps: Vec<f64> = snapshot
        .sensors
        .iter()
        .filter(|sensor| {
            sensor.category == crate::model::snapshot::SensorCategory::Temperature
                && matches!(
                    sensor.chip.as_str(),
                    "coretemp" | "k10temp" | "zenpower" | "cpu_thermal"
                )
        })
        .filter_map(|sensor| sensor.value)
        .collect();
    if let Some(sample) = snapshot
        .sensors
        .iter()
        .find(|s| s.chip == "thermal" && s.label.contains("x86_pkg_temp"))
        .and_then(|s| s.value)
    {
        cpu_temps.push(sample);
    }
    if let Some(max) = cpu_temps.into_iter().reduce(f64::max) {
        values.insert(AlertMetric::CpuTemperature, max);
    }

    if let Some(max) = snapshot
        .gpus
        .iter()
        .filter_map(|gpu| gpu.temperature_c)
        .reduce(f64::max)
    {
        values.insert(AlertMetric::GpuTemperature, max);
    }

    if let Some(max) = snapshot
        .sensors
        .iter()
        .filter(|sensor| {
            sensor.category == crate::model::snapshot::SensorCategory::Temperature
                && matches!(sensor.chip.as_str(), "nvme" | "drivetemp")
        })
        .filter_map(|sensor| sensor.value)
        .reduce(f64::max)
    {
        values.insert(AlertMetric::StorageTemperature, max);
    }

    if snapshot.memory.total_bytes > 0
        && let Some(available) = snapshot.memory.available_bytes
    {
        let used = snapshot.memory.total_bytes.saturating_sub(available) as f64;
        values.insert(
            AlertMetric::MemoryUtilization,
            used / snapshot.memory.total_bytes as f64 * 100.0,
        );
    }

    if let Some(max) = snapshot
        .disks
        .iter()
        .filter_map(|disk| disk.utilization_percent)
        .reduce(f64::max)
    {
        values.insert(AlertMetric::StorageUtilization, max);
    }

    if let Some(min) = snapshot
        .batteries
        .iter()
        .filter_map(|battery| battery.capacity_percent)
        .reduce(f64::min)
    {
        values.insert(AlertMetric::BatteryLevel, min);
    }

    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn values(metric: AlertMetric, value: f64) -> HashMap<AlertMetric, f64> {
        HashMap::from([(metric, value)])
    }

    #[test]
    fn requires_minimum_duration() {
        let rule = AlertRule {
            min_duration_s: 5,
            ..AlertRule::new("cpu", AlertMetric::CpuTemperature, 90.0)
        };
        let mut engine = AlertEngine::new();
        let start = Instant::now();
        assert!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::CpuTemperature, 95.0),
                    start,
                    1
                )
                .is_empty()
        );
        let later = start + Duration::from_secs(6);
        assert_eq!(
            engine
                .evaluate(
                    &[rule],
                    &values(AlertMetric::CpuTemperature, 95.0),
                    later,
                    2
                )
                .len(),
            1
        );
    }

    #[test]
    fn hysteresis_prevents_flapping() {
        let rule = AlertRule {
            min_duration_s: 0,
            cooldown_s: 0,
            hysteresis: 5.0,
            ..AlertRule::new("cpu", AlertMetric::CpuTemperature, 90.0)
        };
        let mut engine = AlertEngine::new();
        let start = Instant::now();
        assert_eq!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::CpuTemperature, 95.0),
                    start,
                    1
                )
                .len(),
            1
        );
        // 88 is below threshold but inside the hysteresis band: no new alert.
        assert!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::CpuTemperature, 88.0),
                    start,
                    2
                )
                .is_empty()
        );
        // 84 recovers; a new breach can fire immediately.
        assert!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::CpuTemperature, 84.0),
                    start,
                    3
                )
                .is_empty()
        );
        assert_eq!(
            engine
                .evaluate(
                    &[rule],
                    &values(AlertMetric::CpuTemperature, 95.0),
                    start,
                    4
                )
                .len(),
            1
        );
    }

    #[test]
    fn cooldown_limits_repeated_alerts() {
        let rule = AlertRule {
            min_duration_s: 0,
            cooldown_s: 60,
            hysteresis: 0.0,
            ..AlertRule::new("mem", AlertMetric::MemoryUtilization, 90.0)
        };
        let mut engine = AlertEngine::new();
        let start = Instant::now();
        assert_eq!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::MemoryUtilization, 95.0),
                    start,
                    1
                )
                .len(),
            1
        );
        let later = start + Duration::from_secs(10);
        assert!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::MemoryUtilization, 95.0),
                    later,
                    2
                )
                .is_empty()
        );
        let after = start + Duration::from_secs(61);
        assert_eq!(
            engine
                .evaluate(
                    &[rule],
                    &values(AlertMetric::MemoryUtilization, 95.0),
                    after,
                    3
                )
                .len(),
            1
        );
    }

    fn fixture_sensor(
        id: &str,
        unit: crate::model::Unit,
        value: Option<f64>,
        availability: crate::model::Availability,
    ) -> crate::model::snapshot::SensorReading {
        crate::model::snapshot::SensorReading {
            id: id.to_string(),
            chip: "chip".to_string(),
            device: None,
            label: "Tctl".to_string(),
            category: crate::model::snapshot::SensorCategory::Temperature,
            unit,
            availability,
            value,
            source: "fixture".to_string(),
            timestamp_ms: 0,
        }
    }

    #[test]
    fn device_bound_rules_use_their_sensor_only_when_compatible() {
        use crate::model::snapshot::Snapshot;
        use crate::model::{Availability, Unit};

        let snapshot = Snapshot {
            sensors: vec![
                fixture_sensor(
                    "k10temp:temp:Tctl",
                    Unit::Celsius,
                    Some(95.0),
                    Availability::Available,
                ),
                fixture_sensor(
                    "k10temp:temp:hidden",
                    Unit::Celsius,
                    None,
                    Availability::Unsupported,
                ),
                fixture_sensor(
                    "vdd:voltage",
                    Unit::Volts,
                    Some(1.2),
                    Availability::Available,
                ),
            ],
            ..Snapshot::default()
        };
        let aggregates = HashMap::new();
        let bound = AlertRule {
            metric: AlertMetric::CpuTemperature,
            sensor_id: Some("k10temp:temp:Tctl".to_string()),
            ..AlertRule::new("bound", AlertMetric::CpuTemperature, 90.0)
        };
        assert_eq!(rule_value(&snapshot, &bound, &aggregates), Some(95.0));

        let unavailable = AlertRule {
            sensor_id: Some("k10temp:temp:hidden".to_string()),
            ..bound.clone()
        };
        assert_eq!(rule_value(&snapshot, &unavailable, &aggregates), None);

        let wrong_unit = AlertRule {
            sensor_id: Some("vdd:voltage".to_string()),
            ..bound.clone()
        };
        assert_eq!(rule_value(&snapshot, &wrong_unit, &aggregates), None);

        let aggregate = AlertRule {
            sensor_id: None,
            ..bound.clone()
        };
        assert_eq!(rule_value(&snapshot, &aggregate, &aggregates), None);
        let with_aggregate = HashMap::from([(AlertMetric::CpuTemperature, 88.0)]);
        assert_eq!(
            rule_value(&snapshot, &aggregate, &with_aggregate),
            Some(88.0)
        );

        let mut engine = AlertEngine::new();
        let immediate = AlertRule {
            min_duration_s: 0,
            cooldown_s: 0,
            hysteresis: 0.0,
            ..bound
        };
        let events = engine.evaluate_with(
            &[immediate],
            |rule| rule_value(&snapshot, rule, &aggregates),
            Instant::now(),
            1,
        );
        assert_eq!(events.len(), 1, "the bound sensor drives the rule");
    }

    #[test]
    fn binding_identifiers_are_sanitized() {
        let long = AlertRule {
            sensor_id: Some("x".repeat(200)),
            ..AlertRule::new("a", AlertMetric::CpuTemperature, 90.0)
        }
        .validated();
        assert_eq!(long.sensor_id, None);
        let control = AlertRule {
            sensor_id: Some("bad\u{0}id".to_string()),
            ..AlertRule::new("a", AlertMetric::CpuTemperature, 90.0)
        }
        .validated();
        assert_eq!(control.sensor_id, None);
        let kept = AlertRule {
            sensor_id: Some("chip:temp:Tctl".to_string()),
            ..AlertRule::new("a", AlertMetric::CpuTemperature, 90.0)
        }
        .validated();
        assert_eq!(kept.sensor_id.as_deref(), Some("chip:temp:Tctl"));
    }

    #[test]
    fn battery_alert_fires_below_threshold() {
        let rule = AlertRule {
            min_duration_s: 0,
            cooldown_s: 0,
            hysteresis: 1.0,
            ..AlertRule::new("battery", AlertMetric::BatteryLevel, 15.0)
        };
        let mut engine = AlertEngine::new();
        let now = Instant::now();
        assert!(
            engine
                .evaluate(
                    std::slice::from_ref(&rule),
                    &values(AlertMetric::BatteryLevel, 20.0),
                    now,
                    1
                )
                .is_empty()
        );
        assert_eq!(
            engine
                .evaluate(&[rule], &values(AlertMetric::BatteryLevel, 10.0), now, 2)
                .len(),
            1
        );
    }

    #[test]
    fn missing_values_never_alert() {
        let rule = AlertRule {
            min_duration_s: 0,
            ..AlertRule::new("gpu", AlertMetric::GpuTemperature, 80.0)
        };
        let mut engine = AlertEngine::new();
        assert!(
            engine
                .evaluate(&[rule], &HashMap::new(), Instant::now(), 1)
                .is_empty()
        );
    }

    #[test]
    fn history_is_bounded() {
        let rule = AlertRule {
            min_duration_s: 0,
            cooldown_s: 0,
            hysteresis: 0.0,
            ..AlertRule::new("cpu", AlertMetric::CpuTemperature, 1.0)
        };
        let mut engine = AlertEngine::new();
        let now = Instant::now();
        for index in 0..(ALERT_HISTORY_LIMIT + 50) {
            engine.evaluate(
                std::slice::from_ref(&rule),
                &values(AlertMetric::CpuTemperature, 2.0),
                now,
                index as u64,
            );
        }
        assert!(engine.history.len() <= ALERT_HISTORY_LIMIT);
    }
}
