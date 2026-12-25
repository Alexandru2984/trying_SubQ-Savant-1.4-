//! Deterministic infrastructure alerting for the collector.
//!
//! Rules are user-defined; the engine never invents universal hardware safety
//! limits. Evaluation is deterministic and evidence-based: every alert event
//! records the metric, observed value, threshold, breach duration and the
//! samples that supported it. Hysteresis, minimum duration, cooldown,
//! deduplication, acknowledgment, silencing and maintenance windows are
//! supported.
//!
//! Alert rules can only produce local alert rows. They cannot execute
//! commands or change monitored hosts.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::protocol::{EventSeverity, TelemetryBatch};
use super::storage::{FleetStorage, FleetStorageError};

/// Minimum seconds between reloading rules from the database.
const RULE_RELOAD_MS: u64 = 5_000;
/// Maximum tracked (rule, host) pairs before idle ones are dropped.
const MAX_STATES: usize = 10_000;
/// Bounded evidence sample list per alert event.
const MAX_EVIDENCE_SAMPLES: usize = 16;

/// What a rule watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    Above,
    Below,
}

impl Comparison {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Above => "above",
            Self::Below => "below",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "above" => Some(Self::Above),
            "below" => Some(Self::Below),
            _ => None,
        }
    }

    fn breaches(self, value: f64, threshold: f64) -> bool {
        match self {
            Self::Above => value >= threshold,
            Self::Below => value <= threshold,
        }
    }

    /// The value closest to (or furthest into) a breach.
    fn worst(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Above => left.max(right),
            Self::Below => left.min(right),
        }
    }

    fn recovered(self, value: f64, threshold: f64, hysteresis: f64) -> bool {
        match self {
            Self::Above => value <= threshold - hysteresis,
            Self::Below => value >= threshold + hysteresis,
        }
    }
}

/// Which hosts a rule applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertScope {
    Host(String),
    Group(String),
    All,
}

impl AlertScope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Host(_) => "host",
            Self::Group(_) => "group",
            Self::All => "all",
        }
    }

    pub fn value(&self) -> &str {
        match self {
            Self::Host(value) | Self::Group(value) => value,
            Self::All => "",
        }
    }

    pub fn parse(kind: &str, value: &str) -> Option<Self> {
        match kind {
            "host" => Some(Self::Host(value.to_string())),
            "group" => Some(Self::Group(value.to_string())),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// One configurable alert rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRule {
    pub rule_id: String,
    pub name: String,
    pub enabled: bool,
    pub scope: AlertScope,
    /// Metric name such as `cpu.utilization`.
    pub metric: String,
    pub comparison: Comparison,
    pub threshold: f64,
    pub min_duration_ms: u64,
    pub hysteresis: f64,
    pub cooldown_ms: u64,
    pub severity: EventSeverity,
    pub description: String,
}

impl AlertRule {
    /// Validate a rule before storing it.
    pub fn validate(&self) -> Result<(), String> {
        if self.rule_id.is_empty() || self.rule_id.len() > 64 {
            return Err("rule_id must be 1..=64 characters".into());
        }
        if self.name.trim().is_empty() || self.name.len() > 128 {
            return Err("name must be 1..=128 characters".into());
        }
        if self.metric.is_empty()
            || self.metric.len() > 96
            || !self
                .metric
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err("metric name is invalid".into());
        }
        if !self.threshold.is_finite() {
            return Err("threshold must be finite".into());
        }
        if !self.hysteresis.is_finite() || self.hysteresis < 0.0 {
            return Err("hysteresis must be finite and non-negative".into());
        }
        if self.min_duration_ms > 7 * 24 * 60 * 60 * 1000 {
            return Err("min_duration_ms is too large".into());
        }
        if self.cooldown_ms > 7 * 24 * 60 * 60 * 1000 {
            return Err("cooldown_ms is too large".into());
        }
        if self.description.len() > 1024 {
            return Err("description is too long".into());
        }
        if let AlertScope::Host(host) = &self.scope
            && !super::identity::valid_host_id(host)
        {
            return Err("host scope is not a valid host identifier".into());
        }
        Ok(())
    }
}

/// Result of evaluating one rule for one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertOutcome {
    Pending,
    Fired,
    Recovered,
}

/// In-memory breach tracking for one (rule, host).
#[derive(Debug, Clone, Default)]
struct BreachState {
    first_breach_ms: Option<u64>,
    last_recovered_ms: Option<u64>,
    open_event_id: Option<i64>,
    samples: Vec<f64>,
}

/// The alerting engine. Bounded: state exists only for rules currently
/// matching hosts that report telemetry.
pub struct AlertEngine {
    rules: Vec<AlertRule>,
    states: HashMap<(String, String), BreachState>,
    last_reload_ms: u64,
}

impl AlertEngine {
    /// Load enabled rules from storage.
    pub fn load(storage: &FleetStorage) -> Result<Self, FleetStorageError> {
        Ok(Self {
            rules: storage.alert_rules(true)?,
            states: open_states(storage)?,
            last_reload_ms: 0,
        })
    }

    /// Reload rules if they may have changed.
    pub fn maybe_reload(&mut self, storage: &FleetStorage, now: u64) {
        if now.saturating_sub(self.last_reload_ms) < RULE_RELOAD_MS {
            return;
        }
        if let Ok(rules) = storage.alert_rules(true) {
            self.rules = rules;
            // Forget alerts closed elsewhere: a rule that was disabled or
            // deleted starts from scratch if it returns.
            if let Ok(open) = storage.open_alerts(None) {
                let rules = &self.rules;
                self.states.retain(|(rule_id, _), state| {
                    rules.iter().any(|rule| &rule.rule_id == rule_id)
                        && state
                            .open_event_id
                            .is_none_or(|id| open.iter().any(|event| event.id == id))
                });
            }
        }
        self.last_reload_ms = now;
    }

    /// Evaluate one batch against all matching rules.
    pub fn evaluate_batch(
        &mut self,
        storage: &FleetStorage,
        batch: &TelemetryBatch,
        now: u64,
    ) -> Result<Vec<AlertOutcome>, FleetStorageError> {
        self.maybe_reload(storage, now);
        let host = storage.host(&batch.host_id)?;
        let Some(host) = host else {
            return Ok(Vec::new());
        };
        if !matches!(
            host.status,
            super::storage::HostStatus::Registered | super::storage::HostStatus::Active
        ) {
            return Ok(Vec::new());
        }
        let mut outcomes = Vec::new();
        let rules = self.rules.clone();
        for rule in &rules {
            if !matches_scope(&rule.scope, &host.host_id, &host.group) {
                continue;
            }
            // A metric can carry one sample per device (disk, filesystem,
            // sensor). The worst device decides, so the alert fires when any
            // of them breaches and recovers only when all of them have.
            let Some(value) = batch
                .samples
                .iter()
                .filter(|sample| sample.metric == rule.metric && sample.availability.is_available())
                .filter_map(|sample| sample.value.filter(|value| value.is_finite()))
                .reduce(|left, right| rule.comparison.worst(left, right))
            else {
                continue;
            };
            if let Some(outcome) = self.evaluate_value(storage, rule, &host.host_id, value, now)? {
                outcomes.push(outcome);
            }
        }
        // Bound state to rules and hosts that still exist. Open alerts are
        // restored so they can still recover.
        if self.states.len() > MAX_STATES {
            self.states = open_states(storage)?;
        }
        Ok(outcomes)
    }

    fn evaluate_value(
        &mut self,
        storage: &FleetStorage,
        rule: &AlertRule,
        host_id: &str,
        value: f64,
        now: u64,
    ) -> Result<Option<AlertOutcome>, FleetStorageError> {
        let key = (rule.rule_id.clone(), host_id.to_string());
        let state = self.states.entry(key).or_default();
        let breaching = rule.comparison.breaches(value, rule.threshold);

        if breaching {
            if state.first_breach_ms.is_none() {
                state.first_breach_ms = Some(now);
                state.samples.clear();
            }
            if state.samples.len() < MAX_EVIDENCE_SAMPLES {
                state.samples.push(value);
            }
            let duration = now.saturating_sub(state.first_breach_ms.unwrap_or(now));
            if duration < rule.min_duration_ms {
                return Ok(Some(AlertOutcome::Pending));
            }
            if state.open_event_id.is_some() {
                return Ok(None);
            }
            if let Some(recovered) = state.last_recovered_ms
                && now.saturating_sub(recovered) < rule.cooldown_ms
            {
                return Ok(None);
            }
            if storage.in_maintenance("host", host_id, now)?
                || storage.in_maintenance(rule.scope.kind(), rule.scope.value(), now)?
                || storage.in_maintenance("all", "", now)?
            {
                return Ok(Some(AlertOutcome::Pending));
            }
            let evidence = Evidence {
                metric: rule.metric.clone(),
                value,
                threshold: rule.threshold,
                comparison: rule.comparison,
                breached_since_ms: state.first_breach_ms.unwrap_or(now),
                evaluated_at_ms: now,
                samples: state.samples.clone(),
            };
            let event_id = storage.open_alert_event(rule, host_id, &evidence, now)?;
            state.open_event_id = Some(event_id);
            return Ok(Some(AlertOutcome::Fired));
        }

        // Not breaching: recover only after hysteresis is satisfied.
        if let Some(open_id) = state.open_event_id.take() {
            if rule
                .comparison
                .recovered(value, rule.threshold, rule.hysteresis)
            {
                storage.close_alert_event(open_id, value, now)?;
                state.first_breach_ms = None;
                state.samples.clear();
                state.last_recovered_ms = Some(now);
                return Ok(Some(AlertOutcome::Recovered));
            }
            // Still inside the hysteresis band: keep the alert open.
            state.open_event_id = Some(open_id);
            return Ok(None);
        }
        state.first_breach_ms = None;
        state.samples.clear();
        Ok(None)
    }
}

/// Tracking state for alerts that are still open in storage. Without it a
/// restarted or failed-over collector could never close them.
fn open_states(
    storage: &FleetStorage,
) -> Result<HashMap<(String, String), BreachState>, FleetStorageError> {
    Ok(storage
        .open_alerts(None)?
        .into_iter()
        .map(|event| {
            (
                (event.rule_id, event.host_id),
                BreachState {
                    first_breach_ms: Some(event.started_at_ms),
                    open_event_id: Some(event.id),
                    ..BreachState::default()
                },
            )
        })
        .collect())
}

fn matches_scope(scope: &AlertScope, host_id: &str, group: &str) -> bool {
    match scope {
        AlertScope::Host(value) => value == host_id,
        AlertScope::Group(value) => value == group,
        AlertScope::All => true,
    }
}

/// Serializable evidence stored with an alert event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub metric: String,
    pub value: f64,
    pub threshold: f64,
    pub comparison: Comparison,
    pub breached_since_ms: u64,
    pub evaluated_at_ms: u64,
    pub samples: Vec<f64>,
}

/// One stored alert event.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertEventRow {
    pub id: i64,
    pub rule_id: String,
    pub host_id: String,
    pub severity: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub value: Option<f64>,
    pub threshold: Option<f64>,
    pub message: String,
    pub acknowledged_at_ms: Option<u64>,
    pub silenced_until_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::protocol::{HostRegistration, MetricSample};
    use crate::fleet::storage::HostStatus;
    use crate::model::availability::Availability;
    use std::collections::BTreeMap;

    const HOST: &str = "h_cccccccccccccccccccccccccccccccc";

    fn storage_with_host() -> FleetStorage {
        let storage = FleetStorage::in_memory().unwrap();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "server".into(),
                    group: "prod".into(),
                    ..Default::default()
                },
                HOST,
                1,
                1_000,
            )
            .unwrap();
        storage
    }

    fn rule(id: &str, comparison: Comparison, threshold: f64, min_duration: u64) -> AlertRule {
        AlertRule {
            rule_id: id.into(),
            name: format!("rule {id}"),
            enabled: true,
            scope: AlertScope::All,
            metric: "cpu.utilization".into(),
            comparison,
            threshold,
            min_duration_ms: min_duration,
            hysteresis: 5.0,
            cooldown_ms: 60_000,
            severity: EventSeverity::Warning,
            description: "test".into(),
        }
    }

    fn batch(value: f64, timestamp: u64) -> TelemetryBatch {
        TelemetryBatch {
            batch_id: format!("b_{timestamp}"),
            host_id: HOST.into(),
            agent_instance_id: "i_1".into(),
            session_id: "s_1".into(),
            boot_id: "boot-1".into(),
            sequence: timestamp,
            collected_at_ms: timestamp,
            samples: vec![MetricSample {
                metric: "cpu.utilization".into(),
                device: None,
                labels: BTreeMap::new(),
                unit: "percent".into(),
                value: Some(value),
                availability: Availability::Available,
                source: "test".into(),
                timestamp_ms: timestamp,
            }],
            events: Vec::new(),
            anomalies: Vec::new(),
            collector_health: Vec::new(),
            containers: Vec::new(),
            services: Vec::new(),
            service_checks: Vec::new(),
        }
    }

    #[test]
    fn sustained_breach_fires_and_hysteresis_recovers() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 2_000))
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();

        assert_eq!(
            engine
                .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
                .unwrap(),
            vec![AlertOutcome::Pending]
        );
        assert_eq!(
            engine
                .evaluate_batch(&storage, &batch(91.0, 2_000), 2_000)
                .unwrap(),
            vec![AlertOutcome::Pending]
        );
        assert_eq!(
            engine
                .evaluate_batch(&storage, &batch(92.0, 3_000), 3_000)
                .unwrap(),
            vec![AlertOutcome::Fired]
        );
        // Deduplicated while open.
        assert!(
            engine
                .evaluate_batch(&storage, &batch(93.0, 3_500), 3_500)
                .unwrap()
                .is_empty()
        );
        // Inside the hysteresis band (80..=75) the alert stays open.
        assert!(
            engine
                .evaluate_batch(&storage, &batch(78.0, 4_000), 4_000)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            engine
                .evaluate_batch(&storage, &batch(70.0, 5_000), 5_000)
                .unwrap(),
            vec![AlertOutcome::Recovered]
        );

        let open = storage.open_alerts(None).unwrap();
        assert!(open.is_empty());
        let history = storage.alert_history(HOST, 100).unwrap();
        assert_eq!(history.len(), 1);
        assert!(history[0].ended_at_ms.is_some());
    }

    #[test]
    fn cooldown_prevents_immediate_refire() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        engine
            .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
            .unwrap();
        engine
            .evaluate_batch(&storage, &batch(10.0, 2_000), 2_000)
            .unwrap();
        let outcomes = engine
            .evaluate_batch(&storage, &batch(90.0, 3_000), 3_000)
            .unwrap();
        assert!(
            outcomes.is_empty(),
            "cooldown must suppress an immediate refire: {outcomes:?}"
        );
    }

    #[test]
    fn cooldown_runs_from_the_recovery() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        let mut evaluate = |value, at| {
            engine
                .evaluate_batch(&storage, &batch(value, at), at)
                .unwrap()
        };
        // Open for far longer than the 60 s cooldown before recovering.
        assert_eq!(evaluate(90.0, 1_000), vec![AlertOutcome::Fired]);
        assert_eq!(evaluate(10.0, 500_000), vec![AlertOutcome::Recovered]);
        assert!(evaluate(90.0, 501_000).is_empty());
        assert_eq!(evaluate(90.0, 560_000), vec![AlertOutcome::Fired]);
    }

    #[test]
    fn every_device_of_a_metric_is_evaluated() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        let mut evaluate = |values: [f64; 2], at: u64| {
            let mut batch = batch(values[0], at);
            let mut second = batch.samples[0].clone();
            batch.samples[0].device = Some("/".into());
            second.device = Some("/data".into());
            second.value = Some(values[1]);
            batch.samples.push(second);
            engine.evaluate_batch(&storage, &batch, at).unwrap()
        };
        assert_eq!(evaluate([10.0, 95.0], 1_000), vec![AlertOutcome::Fired]);
        assert!(evaluate([95.0, 10.0], 2_000).is_empty(), "still breaching");
        assert_eq!(evaluate([10.0, 10.0], 3_000), vec![AlertOutcome::Recovered]);
    }

    #[test]
    fn a_restarted_engine_can_still_recover_open_alerts() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        AlertEngine::load(&storage)
            .unwrap()
            .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
            .unwrap();
        assert_eq!(storage.open_alerts(None).unwrap().len(), 1);

        let mut restarted = AlertEngine::load(&storage).unwrap();
        assert_eq!(
            restarted
                .evaluate_batch(&storage, &batch(10.0, 2_000), 2_000)
                .unwrap(),
            vec![AlertOutcome::Recovered]
        );
        assert!(storage.open_alerts(None).unwrap().is_empty());
    }

    #[test]
    fn disabling_or_deleting_a_rule_closes_its_open_alerts() {
        let storage = storage_with_host();
        for id in ["r1", "r2"] {
            storage
                .save_alert_rule(&rule(id, Comparison::Above, 80.0, 0))
                .unwrap();
        }
        let mut engine = AlertEngine::load(&storage).unwrap();
        engine
            .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
            .unwrap();
        assert_eq!(storage.open_alerts(None).unwrap().len(), 2);

        assert!(storage.set_alert_rule_enabled("r1", false).unwrap());
        assert!(storage.delete_alert_rule("r2").unwrap());
        assert!(!storage.delete_alert_rule("r2").unwrap());
        assert!(storage.open_alerts(None).unwrap().is_empty());
        // The hardware did not recover, so no recovery is announced.
        assert!(storage.recent_alert_events(0, 10).unwrap().is_empty());

        assert!(storage.set_alert_rule_enabled("r1", true).unwrap());
        assert_eq!(
            engine
                .evaluate_batch(&storage, &batch(90.0, 9_000), 9_000)
                .unwrap(),
            vec![AlertOutcome::Fired]
        );
    }

    #[test]
    fn maintenance_window_suppresses_but_does_not_delete_evidence() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        storage
            .add_maintenance_window("host", HOST, 500, 5_000, "upgrade")
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        assert_eq!(
            engine
                .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
                .unwrap(),
            vec![AlertOutcome::Pending]
        );
        assert!(storage.open_alerts(None).unwrap().is_empty());
    }

    #[test]
    fn group_and_host_scopes_are_respected() {
        let storage = storage_with_host();
        let mut host_rule = rule("r1", Comparison::Above, 80.0, 0);
        host_rule.scope = AlertScope::Host(HOST.into());
        let mut other_rule = rule("r2", Comparison::Above, 80.0, 0);
        other_rule.scope = AlertScope::Host("h_dddddddddddddddddddddddddddddddd".into());
        storage.save_alert_rule(&host_rule).unwrap();
        storage.save_alert_rule(&other_rule).unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        engine
            .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
            .unwrap();
        let open = storage.open_alerts(None).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].rule_id, "r1");
    }

    #[test]
    fn unavailable_samples_never_fire() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        let mut b = batch(90.0, 1_000);
        b.samples[0].availability = Availability::Unsupported;
        b.samples[0].value = None;
        engine.evaluate_batch(&storage, &b, 1_000).unwrap();
        assert!(storage.open_alerts(None).unwrap().is_empty());
    }

    #[test]
    fn acknowledging_and_silencing_are_persisted() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        let mut engine = AlertEngine::load(&storage).unwrap();
        engine
            .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
            .unwrap();
        let open = storage.open_alerts(None).unwrap();
        assert_eq!(open.len(), 1);
        assert!(storage.acknowledge_alert(open[0].id, 2_000).unwrap());
        assert!(storage.silence_alert(open[0].id, 10_000).unwrap());
        let open = storage.open_alerts(None).unwrap();
        assert_eq!(open[0].acknowledged_at_ms, Some(2_000));
        assert_eq!(open[0].silenced_until_ms, Some(10_000));
    }

    #[test]
    fn revoked_hosts_stop_generating_alerts() {
        let storage = storage_with_host();
        storage
            .save_alert_rule(&rule("r1", Comparison::Above, 80.0, 0))
            .unwrap();
        storage.revoke_host(HOST, 2_000).unwrap();
        assert_eq!(
            storage.host(HOST).unwrap().unwrap().status,
            HostStatus::Revoked
        );
        let mut engine = AlertEngine::load(&storage).unwrap();
        assert!(
            engine
                .evaluate_batch(&storage, &batch(90.0, 1_000), 1_000)
                .unwrap()
                .is_empty()
        );
    }
}
