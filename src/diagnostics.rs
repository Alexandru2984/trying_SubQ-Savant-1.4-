//! Evidence-based local diagnostics.
//!
//! Rules are small typed functions over data already collected by the
//! monitoring engine. They never perform hardware access themselves, never
//! infer throttling from frequency alone, and never trigger repair actions.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::model::devices::SmartData;
use crate::model::snapshot::Snapshot;

/// Maximum retained observations.
pub const MAX_OBSERVATIONS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCategory {
    Processor,
    Thermal,
    Graphics,
    Memory,
    Storage,
    Power,
    Network,
    SystemPressure,
    DeviceAvailability,
}

impl DiagnosticCategory {
    pub const ALL: [Self; 9] = [
        Self::Processor,
        Self::Thermal,
        Self::Graphics,
        Self::Memory,
        Self::Storage,
        Self::Power,
        Self::Network,
        Self::SystemPressure,
        Self::DeviceAvailability,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Processor => "processor",
            Self::Thermal => "thermal",
            Self::Graphics => "graphics",
            Self::Memory => "memory",
            Self::Storage => "storage",
            Self::Power => "power",
            Self::Network => "network",
            Self::SystemPressure => "pressure",
            Self::DeviceAvailability => "availability",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Processor => "diagnostics.category.processor",
            Self::Thermal => "diagnostics.category.thermal",
            Self::Graphics => "diagnostics.category.graphics",
            Self::Memory => "diagnostics.category.memory",
            Self::Storage => "diagnostics.category.storage",
            Self::Power => "diagnostics.category.power",
            Self::Network => "diagnostics.category.network",
            Self::SystemPressure => "diagnostics.category.pressure",
            Self::DeviceAvailability => "diagnostics.category.availability",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Info,
    Warning,
    Critical,
}

impl DiagnosticSeverity {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Info => "diagnostics.severity.info",
            Self::Warning => "diagnostics.severity.warning",
            Self::Critical => "diagnostics.severity.critical",
        }
    }
}

/// How the evidence was obtained. Kept separate from severity so an
/// application-derived warning is never confused with a hardware report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    HardwareReported,
    CounterIncrease,
    SustainedThreshold,
    Informational,
}

impl EvidenceKind {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::HardwareReported => "diagnostics.evidence.hardware",
            Self::CounterIncrease => "diagnostics.evidence.counter",
            Self::SustainedThreshold => "diagnostics.evidence.sustained",
            Self::Informational => "diagnostics.evidence.informational",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationState {
    #[default]
    Active,
    Resolved,
    Acknowledged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticAvailability {
    Available,
    Stale,
    Unavailable,
    Unsupported,
}

impl DiagnosticAvailability {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Available => "common.available",
            Self::Stale => "common.stale",
            Self::Unavailable => "common.temporarily_unavailable",
            Self::Unsupported => "common.unsupported",
        }
    }
}

/// One explainable observation. Text is stored as localization keys plus the
/// supporting values so the engine stays language-neutral.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticObservation {
    pub rule_id: String,
    pub category: DiagnosticCategory,
    pub severity: DiagnosticSeverity,
    pub title_key: &'static str,
    pub device: Option<String>,
    pub source: String,
    pub evidence: Option<String>,
    pub explanation_key: &'static str,
    pub limitations_key: &'static str,
    /// Non-remediating, evidence-linked recommendation.
    #[serde(default = "default_recommendation")]
    pub recommendation_key: &'static str,
    pub evidence_kind: EvidenceKind,
    pub availability: DiagnosticAvailability,
    pub timestamp_ms: u64,
    pub state: ObservationState,
}

/// All read-only data one evaluation may use.
pub struct DiagnosticInput<'a> {
    pub snapshot: &'a Snapshot,
    pub smart: &'a [SmartData],
    /// True when the underlying telemetry is older than the acceptable window.
    pub stale: bool,
    pub now_ms: u64,
}

#[derive(Debug, Default)]
struct RuleState {
    breached_since: Option<Instant>,
    last_emitted: Option<Instant>,
    active: Option<DiagnosticObservation>,
    previous_counter: Option<f64>,
}

#[derive(Debug)]
struct Evidence {
    id: &'static str,
    category: DiagnosticCategory,
    severity: DiagnosticSeverity,
    title_key: &'static str,
    device: Option<String>,
    source: String,
    value: Option<String>,
    explanation_key: &'static str,
    limitations_key: &'static str,
    recommendation_key: &'static str,
    evidence_kind: EvidenceKind,
    availability: DiagnosticAvailability,
    breached: bool,
    resolved: bool,
    min_duration_s: u64,
    cooldown_s: u64,
}

impl Evidence {
    fn new(
        id: &'static str,
        category: DiagnosticCategory,
        severity: DiagnosticSeverity,
        title_key: &'static str,
        source: &str,
        evidence_kind: EvidenceKind,
    ) -> Self {
        Self {
            id,
            category,
            severity,
            title_key,
            device: None,
            source: source.to_string(),
            value: None,
            explanation_key: "diagnostics.explain.generic",
            limitations_key: "diagnostics.limit.read_only",
            recommendation_key: "recommendation.generic",
            evidence_kind,
            availability: DiagnosticAvailability::Available,
            breached: false,
            resolved: false,
            min_duration_s: 0,
            cooldown_s: 0,
        }
    }

    fn sustained(mut self, seconds: u64) -> Self {
        self.min_duration_s = seconds;
        self
    }

    fn cooldown(mut self, seconds: u64) -> Self {
        self.cooldown_s = seconds;
        self
    }
}

/// Stateful rule engine. One instance lives in the application; it is updated
/// only when a fresh snapshot is ingested.
#[derive(Debug, Default)]
pub struct DiagnosticEngine {
    states: HashMap<&'static str, RuleState>,
    pub history: Vec<DiagnosticObservation>,
}

impl DiagnosticEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluate all rules and return state updates (new, updated or resolved).
    pub fn evaluate(
        &mut self,
        input: &DiagnosticInput,
        now: Instant,
    ) -> Vec<DiagnosticObservation> {
        let evidences = self.collect_evidence(input);
        let mut updates = Vec::new();

        for evidence in evidences {
            if input.stale
                || matches!(
                    evidence.availability,
                    DiagnosticAvailability::Unavailable | DiagnosticAvailability::Unsupported
                )
            {
                let availability = if input.stale {
                    DiagnosticAvailability::Stale
                } else {
                    evidence.availability
                };
                let state = self.states.entry(evidence.id).or_default();
                if let Some(active) = &mut state.active {
                    active.availability = availability;
                    active.recommendation_key = if availability == DiagnosticAvailability::Stale {
                        "recommendation.stale"
                    } else {
                        "recommendation.unavailable"
                    };
                    active.timestamp_ms = input.now_ms;
                    updates.push(active.clone());
                }
                continue;
            }
            let state = self.states.entry(evidence.id).or_default();
            if evidence.breached {
                let since = *state.breached_since.get_or_insert(now);
                let sustained = now.duration_since(since).as_secs() >= evidence.min_duration_s;
                let cooled = state
                    .last_emitted
                    .is_none_or(|last| now.duration_since(last).as_secs() >= evidence.cooldown_s);
                if state.active.is_none() && sustained && cooled {
                    let observation =
                        make_observation(&evidence, input.now_ms, ObservationState::Active);
                    state.active = Some(observation.clone());
                    state.last_emitted = Some(now);
                    updates.push(observation);
                } else if let Some(active) = &mut state.active {
                    active.evidence = evidence.value.clone();
                    active.availability = DiagnosticAvailability::Available;
                    active.recommendation_key = evidence.recommendation_key;
                    active.timestamp_ms = input.now_ms;
                    updates.push(active.clone());
                }
            } else if evidence.resolved {
                state.breached_since = None;
                if let Some(mut active) = state.active.take() {
                    active.state = ObservationState::Resolved;
                    active.timestamp_ms = input.now_ms;
                    updates.push(active);
                }
            } else if let Some(active) = &mut state.active {
                // Inside the hysteresis band: keep the observation, without
                // claiming a new confirmation.
                active.availability = DiagnosticAvailability::Available;
                updates.push(active.clone());
            }
        }

        for observation in &updates {
            if let Some(existing) = self.history.iter_mut().find(|saved| {
                saved.rule_id == observation.rule_id && saved.state != ObservationState::Resolved
            }) {
                *existing = observation.clone();
            } else {
                self.history.push(observation.clone());
            }
        }
        if self.history.len() > MAX_OBSERVATIONS {
            let excess = self.history.len() - MAX_OBSERVATIONS;
            self.history.drain(0..excess);
        }
        updates
    }

    /// Mark an active observation as acknowledged.
    pub fn acknowledge(&mut self, rule_id: &str) -> bool {
        let mut found = false;
        if let Some(state) = self.states.get_mut(rule_id)
            && let Some(active) = &mut state.active
        {
            active.state = ObservationState::Acknowledged;
            found = true;
        }
        for observation in self.history.iter_mut().rev() {
            if observation.rule_id == rule_id && observation.state == ObservationState::Active {
                observation.state = ObservationState::Acknowledged;
            }
        }
        found
    }

    fn collect_evidence(&mut self, input: &DiagnosticInput) -> Vec<Evidence> {
        let mut evidences = Vec::new();
        let smart_available = !input.smart.is_empty();

        // --- Storage: hardware-reported health ---
        let failed_health: Vec<&SmartData> = input
            .smart
            .iter()
            .filter(|smart| smart.health_passed == Some(false))
            .collect();
        let mut evidence = Evidence::new(
            "storage.smart_health_failed",
            DiagnosticCategory::Storage,
            DiagnosticSeverity::Critical,
            "diagnostics.rule.smart_health_failed",
            "smartctl",
            EvidenceKind::HardwareReported,
        );
        evidence.breached = !failed_health.is_empty();
        evidence.resolved = failed_health.is_empty();
        if let Some(smart) = failed_health.first() {
            evidence.device = Some(smart.device.clone());
            evidence.value = Some("health assessment FAILED".to_string());
            evidence.explanation_key = "diagnostics.explain.smart_health";
            evidence.recommendation_key = "recommendation.smart_health";
            evidence.limitations_key = "diagnostics.limit.smart";
        }
        if !smart_available {
            evidence.availability = DiagnosticAvailability::Unavailable;
        }
        evidences.push(evidence);

        // --- Storage: NVMe critical warning ---
        let critical: Vec<&SmartData> = input
            .smart
            .iter()
            .filter(|smart| smart.critical_warning.unwrap_or(0) != 0)
            .collect();
        let mut evidence = Evidence::new(
            "storage.nvme_critical_warning",
            DiagnosticCategory::Storage,
            DiagnosticSeverity::Critical,
            "diagnostics.rule.nvme_critical_warning",
            "smartctl NVMe health log",
            EvidenceKind::HardwareReported,
        );
        evidence.breached = !critical.is_empty();
        evidence.resolved = critical.is_empty();
        if let Some(smart) = critical.first() {
            evidence.device = Some(smart.device.clone());
            evidence.value = smart
                .critical_warning
                .map(|warning| format!("critical warning 0x{warning:02x}"));
            evidence.explanation_key = "diagnostics.explain.critical_warning";
            evidence.recommendation_key = "recommendation.nvme_critical";
            evidence.limitations_key = "diagnostics.limit.smart";
        }
        if !smart_available {
            evidence.availability = DiagnosticAvailability::Unavailable;
        }
        evidences.push(evidence);

        // --- Storage: spare below the device-reported threshold ---
        let spare_low: Vec<&SmartData> = input
            .smart
            .iter()
            .filter(|smart| {
                match (
                    smart.available_spare_percent,
                    smart.available_spare_threshold_percent,
                ) {
                    (Some(spare), Some(threshold)) => spare < threshold,
                    _ => false,
                }
            })
            .collect();
        let mut evidence = Evidence::new(
            "storage.spare_below_threshold",
            DiagnosticCategory::Storage,
            DiagnosticSeverity::Warning,
            "diagnostics.rule.spare_below_threshold",
            "smartctl NVMe health log",
            EvidenceKind::HardwareReported,
        );
        evidence.breached = !spare_low.is_empty();
        evidence.resolved = spare_low.is_empty();
        if let Some(smart) = spare_low.first() {
            evidence.device = Some(smart.device.clone());
            evidence.value = Some(format!(
                "spare {:.0}% < threshold {:.0}%",
                smart.available_spare_percent.unwrap_or(0.0),
                smart.available_spare_threshold_percent.unwrap_or(0.0)
            ));
            evidence.explanation_key = "diagnostics.explain.spare";
            evidence.recommendation_key = "recommendation.spare";
            evidence.limitations_key = "diagnostics.limit.smart";
        }
        if !smart_available {
            evidence.availability = DiagnosticAvailability::Unavailable;
        }
        evidences.push(evidence);

        // --- Storage: media-error counter increases ---
        let media_errors = input
            .smart
            .iter()
            .filter_map(|smart| smart.media_errors)
            .sum::<u64>() as f64;
        let state = self
            .states
            .entry("storage.media_errors_increased")
            .or_default();
        let previous = state.previous_counter;
        state.previous_counter = Some(media_errors);
        let mut evidence = Evidence::new(
            "storage.media_errors_increased",
            DiagnosticCategory::Storage,
            DiagnosticSeverity::Warning,
            "diagnostics.rule.media_errors_increased",
            "smartctl media error counter",
            EvidenceKind::CounterIncrease,
        );
        evidence.cooldown_s = 60;
        match previous {
            Some(previous) if media_errors > previous => {
                evidence.breached = true;
                evidence.value = Some(format!("+{:.0} media errors", media_errors - previous));
                evidence.explanation_key = "diagnostics.explain.media_errors";
                evidence.recommendation_key = "recommendation.media_errors";
                evidence.limitations_key = "diagnostics.limit.counter";
            }
            Some(_) => evidence.resolved = true,
            None => evidence.resolved = false,
        }
        if !smart_available {
            evidence.availability = DiagnosticAvailability::Unavailable;
        }
        evidences.push(evidence);

        // --- Thermal: explicit throttle counter increases ---
        let throttle = &input.snapshot.throttling;
        let core_delta: u64 = throttle.per_core.iter().filter_map(|core| core.delta).sum();
        let delta = throttle.package_delta.unwrap_or(0) + core_delta;
        let mut evidence = Evidence::new(
            "thermal.throttle_increased",
            DiagnosticCategory::Thermal,
            DiagnosticSeverity::Warning,
            "diagnostics.rule.throttle_increased",
            "/sys/devices/system/cpu/*/thermal_throttle",
            EvidenceKind::CounterIncrease,
        );
        evidence.cooldown_s = 60;
        evidence.breached = delta > 0;
        evidence.resolved = delta == 0;
        if delta > 0 {
            let max_temperature = input
                .snapshot
                .sensors
                .iter()
                .filter(|sensor| {
                    sensor.category == crate::model::snapshot::SensorCategory::Temperature
                        && matches!(
                            sensor.chip.as_str(),
                            "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" | "thermal"
                        )
                })
                .filter_map(|sensor| sensor.value)
                .reduce(f64::max);
            let package_power = input
                .snapshot
                .power_domains
                .iter()
                .filter_map(|domain| domain.average_power_w)
                .reduce(f64::max);
            evidence.value = Some(format!(
                "+{delta} throttle events; max CPU temperature {}; package power {}",
                max_temperature
                    .map(|value| format!("{value:.1} °C"))
                    .unwrap_or_else(|| "unavailable".into()),
                package_power
                    .map(|value| format!("{value:.1} W"))
                    .unwrap_or_else(|| "unavailable".into())
            ));
            evidence.explanation_key = "diagnostics.explain.throttle";
            evidence.recommendation_key = "recommendation.throttle";
            evidence.limitations_key = "diagnostics.limit.throttle";
        }
        if throttle.availability != crate::model::Availability::Available {
            evidence.availability = DiagnosticAvailability::Unsupported;
        }
        evidences.push(evidence);

        // --- System pressure: sustained memory pressure with active swap ---
        let memory = &input.snapshot.memory;
        let pressure = memory.pressure_some_avg10.unwrap_or(0.0);
        let swap_active = memory.swap_in_bytes_per_sec.unwrap_or(0.0) > 0.0
            || memory.swap_out_bytes_per_sec.unwrap_or(0.0) > 0.0;
        let mut evidence = Evidence::new(
            "pressure.memory_with_swap",
            DiagnosticCategory::SystemPressure,
            DiagnosticSeverity::Warning,
            "diagnostics.rule.memory_pressure",
            "/proc/pressure/memory + /proc/vmstat",
            EvidenceKind::SustainedThreshold,
        )
        .sustained(30);
        evidence.breached = pressure >= 10.0 && swap_active;
        // Hysteresis: pressure must fall well below the trigger.
        evidence.resolved = pressure < 5.0 || !swap_active;
        if evidence.breached {
            evidence.value = Some(format!("pressure {pressure:.2}% with active swap"));
            evidence.explanation_key = "diagnostics.explain.memory_pressure";
            evidence.recommendation_key = "recommendation.memory_pressure";
            evidence.limitations_key = "diagnostics.limit.pressure";
        }
        if memory.pressure_some_avg10.is_none() {
            evidence.availability = DiagnosticAvailability::Unavailable;
        }
        evidences.push(evidence);

        // --- Network: error/drop counter increases ---
        let network_total: f64 = input
            .snapshot
            .networks
            .iter()
            .map(|interface| {
                (interface.rx_errors.unwrap_or(0)
                    + interface.tx_errors.unwrap_or(0)
                    + interface.rx_dropped.unwrap_or(0)
                    + interface.tx_dropped.unwrap_or(0)) as f64
            })
            .sum();
        let state = self.states.entry("network.errors_increased").or_default();
        let previous = state.previous_counter;
        state.previous_counter = Some(network_total);
        let mut evidence = Evidence::new(
            "network.errors_increased",
            DiagnosticCategory::Network,
            DiagnosticSeverity::Warning,
            "diagnostics.rule.network_errors",
            "/proc/net/dev",
            EvidenceKind::CounterIncrease,
        )
        .cooldown(60);
        match previous {
            Some(previous) if network_total > previous => {
                evidence.breached = true;
                evidence.value = Some(format!("+{:.0} errors/drops", network_total - previous));
                evidence.explanation_key = "diagnostics.explain.network_errors";
                evidence.recommendation_key = "recommendation.network";
                evidence.limitations_key = "diagnostics.limit.counter";
            }
            Some(_) => evidence.resolved = true,
            None => evidence.resolved = false,
        }
        if input.snapshot.networks.is_empty() {
            evidence.availability = DiagnosticAvailability::Unavailable;
        }
        evidences.push(evidence);

        // --- Power: battery capacity degradation estimate ---
        let worst_health = input
            .snapshot
            .batteries
            .iter()
            .filter_map(|battery| battery.health_percent_estimate)
            .reduce(f64::min);
        let mut evidence = Evidence::new(
            "power.battery_degradation",
            DiagnosticCategory::Power,
            DiagnosticSeverity::Info,
            "diagnostics.rule.battery_degradation",
            "/sys/class/power_supply",
            EvidenceKind::Informational,
        )
        .sustained(60);
        evidence.breached = worst_health.is_some_and(|health| health < 80.0);
        evidence.resolved = worst_health.is_none_or(|health| health >= 82.0);
        if let Some(health) = worst_health {
            evidence.value = Some(format!("capacity estimate {health:.0}% of design"));
            evidence.explanation_key = "diagnostics.explain.battery";
            evidence.recommendation_key = "recommendation.battery";
            evidence.limitations_key = "diagnostics.limit.battery";
        }
        if worst_health.is_none() {
            evidence.availability = DiagnosticAvailability::Unsupported;
        }
        evidences.push(evidence);

        evidences
    }
}

fn default_recommendation() -> &'static str {
    "recommendation.generic"
}

fn make_observation(
    evidence: &Evidence,
    now_ms: u64,
    state: ObservationState,
) -> DiagnosticObservation {
    DiagnosticObservation {
        rule_id: evidence.id.to_string(),
        category: evidence.category,
        severity: evidence.severity,
        title_key: evidence.title_key,
        device: evidence.device.clone(),
        source: evidence.source.clone(),
        evidence: evidence.value.clone(),
        explanation_key: evidence.explanation_key,
        limitations_key: evidence.limitations_key,
        recommendation_key: evidence.recommendation_key,
        evidence_kind: evidence.evidence_kind,
        availability: evidence.availability,
        timestamp_ms: now_ms,
        state,
    }
}

/// Time-weighted summary for tests and UI.
pub fn count_by_severity(history: &[DiagnosticObservation]) -> (usize, usize, usize) {
    let mut info = 0;
    let mut warning = 0;
    let mut critical = 0;
    for observation in history {
        match observation.severity {
            DiagnosticSeverity::Info => info += 1,
            DiagnosticSeverity::Warning => warning += 1,
            DiagnosticSeverity::Critical => critical += 1,
        }
    }
    (info, warning, critical)
}

/// Retain the engine's time-based state across a short test window.
pub fn stale_after(interval: Duration, ticks: u32) -> Duration {
    interval.saturating_mul(ticks.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Availability;
    use crate::model::snapshot::{CoreThrottle, MemorySample, NetworkSample, ThrottleSample};

    fn smart_data(health: Option<bool>, media_errors: Option<u64>) -> SmartData {
        SmartData {
            device: "/dev/nvme0n1".to_string(),
            availability: Availability::Available,
            health_passed: health,
            media_errors,
            ..SmartData::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot::default()
    }

    fn input<'a>(snapshot: &'a Snapshot, smart: &'a [SmartData]) -> DiagnosticInput<'a> {
        DiagnosticInput {
            snapshot,
            smart,
            stale: false,
            now_ms: 1_000,
        }
    }

    fn active(updates: &[DiagnosticObservation], rule: &str) -> bool {
        updates.iter().any(|observation| {
            observation.rule_id == rule && observation.state == ObservationState::Active
        })
    }

    #[test]
    fn smart_health_failure_is_a_hardware_reported_critical() {
        let mut engine = DiagnosticEngine::new();
        let smart = [smart_data(Some(false), Some(0))];
        let snap = snapshot();
        let updates = engine.evaluate(&input(&snap, &smart), Instant::now());
        let observation = updates
            .iter()
            .find(|observation| observation.rule_id == "storage.smart_health_failed")
            .expect("health failure observation");
        assert_eq!(observation.severity, DiagnosticSeverity::Critical);
        assert_eq!(observation.evidence_kind, EvidenceKind::HardwareReported);
        assert_eq!(observation.device.as_deref(), Some("/dev/nvme0n1"));

        let healthy = [smart_data(Some(true), Some(0))];
        let updates = engine.evaluate(&input(&snap, &healthy), Instant::now());
        assert!(updates.iter().any(|observation| observation.rule_id
            == "storage.smart_health_failed"
            && observation.state == ObservationState::Resolved));
        assert!(!active(&updates, "storage.smart_health_failed"));
    }

    #[test]
    fn media_error_increase_needs_a_real_counter_change() {
        let mut engine = DiagnosticEngine::new();
        let snap = snapshot();
        let now = Instant::now();
        let first = [smart_data(Some(true), Some(5))];
        engine.evaluate(&input(&snap, &first), now);
        let unchanged = [smart_data(Some(true), Some(5))];
        let updates = engine.evaluate(&input(&snap, &unchanged), now + Duration::from_secs(1));
        assert!(!active(&updates, "storage.media_errors_increased"));

        let increased = [smart_data(Some(true), Some(8))];
        let updates = engine.evaluate(&input(&snap, &increased), now + Duration::from_secs(2));
        assert!(active(&updates, "storage.media_errors_increased"));
        let again = [smart_data(Some(true), Some(8))];
        let updates = engine.evaluate(&input(&snap, &again), now + Duration::from_secs(3));
        assert!(updates.iter().any(|observation| observation.rule_id
            == "storage.media_errors_increased"
            && observation.state == ObservationState::Resolved));
    }

    #[test]
    fn sustained_memory_pressure_requires_duration_and_hysteresis() {
        let mut engine = DiagnosticEngine::new();
        let now = Instant::now();
        let pressured = Snapshot {
            memory: MemorySample {
                pressure_some_avg10: Some(25.0),
                swap_in_bytes_per_sec: Some(10.0),
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        // A transient spike does not create an observation.
        let updates = engine.evaluate(&input(&pressured, &[]), now);
        assert!(!active(&updates, "pressure.memory_with_swap"));
        let calm = Snapshot {
            memory: MemorySample {
                pressure_some_avg10: Some(1.0),
                swap_in_bytes_per_sec: Some(0.0),
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        engine.evaluate(&input(&calm, &[]), now + Duration::from_secs(5));

        // A sustained condition does.
        engine.evaluate(&input(&pressured, &[]), now + Duration::from_secs(10));
        let updates = engine.evaluate(&input(&pressured, &[]), now + Duration::from_secs(41));
        assert!(active(&updates, "pressure.memory_with_swap"));
        // Inside the hysteresis band the observation is kept.
        let band = Snapshot {
            memory: MemorySample {
                pressure_some_avg10: Some(7.0),
                swap_in_bytes_per_sec: Some(10.0),
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        let updates = engine.evaluate(&input(&band, &[]), now + Duration::from_secs(42));
        assert!(updates.iter().any(
            |o| o.rule_id == "pressure.memory_with_swap" && o.state == ObservationState::Active
        ));
        let updates = engine.evaluate(&input(&calm, &[]), now + Duration::from_secs(43));
        assert!(
            updates
                .iter()
                .any(|o| o.rule_id == "pressure.memory_with_swap"
                    && o.state == ObservationState::Resolved)
        );
    }

    #[test]
    fn recommendation_follows_evidence_availability() {
        let mut engine = DiagnosticEngine::new();
        let now = Instant::now();
        let failing = [smart_data(Some(false), Some(0))];
        let snap = snapshot();
        let updates = engine.evaluate(&input(&snap, &failing), now);
        let observation = updates
            .iter()
            .find(|o| o.rule_id == "storage.smart_health_failed")
            .unwrap();
        assert_eq!(
            observation.recommendation_key,
            "recommendation.smart_health"
        );
        assert_eq!(observation.availability, DiagnosticAvailability::Available);

        // Stale data: the recommendation becomes explicitly uncertain.
        let stale = DiagnosticInput {
            snapshot: &snap,
            smart: &failing,
            stale: true,
            now_ms: 2,
        };
        let updates = engine.evaluate(&stale, now + Duration::from_secs(1));
        let observation = updates
            .iter()
            .find(|o| o.rule_id == "storage.smart_health_failed")
            .unwrap();
        assert_eq!(observation.availability, DiagnosticAvailability::Stale);
        assert_eq!(observation.recommendation_key, "recommendation.stale");

        // Missing data: unavailable, never a silent healthy claim.
        let unavailable = input(&snap, &[]);
        let updates = engine.evaluate(&unavailable, now + Duration::from_secs(2));
        let observation = updates
            .iter()
            .find(|o| o.rule_id == "storage.smart_health_failed")
            .unwrap();
        assert_eq!(
            observation.availability,
            DiagnosticAvailability::Unavailable
        );
        assert_eq!(observation.recommendation_key, "recommendation.unavailable");
    }

    #[test]
    fn stale_data_does_not_trigger_or_confirm() {
        let mut engine = DiagnosticEngine::new();
        let now = Instant::now();
        let snap = Snapshot::default();
        let stale = DiagnosticInput {
            snapshot: &snap,
            smart: &[],
            stale: true,
            now_ms: 5,
        };
        let updates = engine.evaluate(&stale, now);
        assert!(updates.iter().all(|o| o.state == ObservationState::Active));
        assert!(
            updates
                .iter()
                .all(|o| o.availability == DiagnosticAvailability::Stale
                    || o.availability == DiagnosticAvailability::Unsupported)
        );
    }

    #[test]
    fn throttle_rule_uses_counters_not_frequency() {
        let mut engine = DiagnosticEngine::new();
        let now = Instant::now();
        let base = Snapshot {
            throttling: ThrottleSample {
                availability: Availability::Available,
                per_core: vec![CoreThrottle {
                    id: 0,
                    count: 10,
                    delta: Some(0),
                }],
                package_count: Some(5),
                package_delta: Some(0),
            },
            ..Snapshot::default()
        };
        let updates = engine.evaluate(&input(&base, &[]), now);
        assert!(!active(&updates, "thermal.throttle_increased"));

        let throttled = Snapshot {
            throttling: ThrottleSample {
                availability: Availability::Available,
                per_core: vec![CoreThrottle {
                    id: 0,
                    count: 12,
                    delta: Some(2),
                }],
                package_count: Some(6),
                package_delta: Some(1),
            },
            ..Snapshot::default()
        };
        let updates = engine.evaluate(&input(&throttled, &[]), now + Duration::from_secs(1));
        assert!(active(&updates, "thermal.throttle_increased"));

        let unsupported = Snapshot {
            throttling: ThrottleSample {
                availability: Availability::Unsupported,
                ..ThrottleSample::default()
            },
            ..Snapshot::default()
        };
        let updates = engine.evaluate(&input(&unsupported, &[]), now + Duration::from_secs(2));
        assert!(
            updates
                .iter()
                .any(|o| o.rule_id == "thermal.throttle_increased"
                    && o.availability == DiagnosticAvailability::Unsupported)
        );
    }

    #[test]
    fn network_counter_increase_and_reset_are_handled() {
        let mut engine = DiagnosticEngine::new();
        let now = Instant::now();
        let snap = Snapshot {
            networks: vec![NetworkSample {
                name: "eth0".to_string(),
                rx_errors: Some(1),
                tx_errors: Some(0),
                rx_dropped: Some(0),
                tx_dropped: Some(0),
                ..NetworkSample::default()
            }],
            ..Snapshot::default()
        };
        engine.evaluate(&input(&snap, &[]), now);
        let increased = Snapshot {
            networks: vec![NetworkSample {
                rx_errors: Some(5),
                ..snap.networks[0].clone()
            }],
            ..Snapshot::default()
        };
        let updates = engine.evaluate(&input(&increased, &[]), now + Duration::from_secs(1));
        assert!(active(&updates, "network.errors_increased"));
        // A reset (lower counter) is not a new failure.
        let reset = Snapshot {
            networks: vec![NetworkSample {
                rx_errors: Some(0),
                ..snap.networks[0].clone()
            }],
            ..Snapshot::default()
        };
        let updates = engine.evaluate(&input(&reset, &[]), now + Duration::from_secs(2));
        assert!(!active(&updates, "network.errors_increased"));
    }

    #[test]
    fn history_is_bounded_and_acknowledgment_is_visible() {
        let mut engine = DiagnosticEngine::new();
        let snap = snapshot();
        let now = Instant::now();
        for tick in 0..(MAX_OBSERVATIONS as u64 + 100) {
            let smart = [smart_data(Some(false), Some(tick))];
            engine.evaluate(&input(&snap, &smart), now + Duration::from_millis(tick));
        }
        assert!(engine.history.len() <= MAX_OBSERVATIONS);
        assert!(engine.acknowledge("storage.smart_health_failed"));
        assert!(
            engine
                .history
                .iter()
                .any(|observation| observation.state == ObservationState::Acknowledged)
        );
    }

    #[test]
    fn missing_smart_data_produces_no_false_health_claim() {
        let mut engine = DiagnosticEngine::new();
        let snap = snapshot();
        let updates = engine.evaluate(&input(&snap, &[]), Instant::now());
        assert!(!updates.iter().any(|observation| {
            observation.rule_id == "storage.smart_health_failed"
                && observation.state == ObservationState::Active
        }));
        // No active storage-health observation exists to acknowledge, and
        // nothing was reported as healthy or critical.
        assert!(!engine.acknowledge("storage.smart_health_failed"));
    }

    #[test]
    fn severity_counting() {
        let observation = |severity| DiagnosticObservation {
            rule_id: "x".to_string(),
            category: DiagnosticCategory::Storage,
            severity,
            title_key: "t",
            device: None,
            source: "s".to_string(),
            evidence: None,
            explanation_key: "e",
            limitations_key: "l",
            evidence_kind: EvidenceKind::Informational,
            availability: DiagnosticAvailability::Available,
            recommendation_key: "recommendation.generic",
            timestamp_ms: 0,
            state: ObservationState::Active,
        };
        assert_eq!(
            count_by_severity(&[
                observation(DiagnosticSeverity::Info),
                observation(DiagnosticSeverity::Warning),
                observation(DiagnosticSeverity::Warning),
                observation(DiagnosticSeverity::Critical),
            ]),
            (1, 2, 1)
        );
    }

    #[test]
    fn stale_window_helper_is_bounded() {
        assert_eq!(
            stale_after(Duration::from_secs(1), 3),
            Duration::from_secs(3)
        );
        assert_eq!(
            stale_after(Duration::from_secs(1), 0),
            Duration::from_secs(1)
        );
    }
}
