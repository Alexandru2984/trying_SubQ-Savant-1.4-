//! Unified hardware incident timeline and bounded incident store.
//!
//! Events keep their provenance and evidence class. Repeated observations of
//! the same condition are merged instead of flooding the timeline, and an
//! incident is only a grouping of related events, not a causal claim.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::alerts::AlertEvent;
use crate::anomaly::{AnomalyEvent, AnomalySeverity};
use crate::correlation::CorrelationObservation;
use crate::diagnostics::{
    DiagnosticCategory, DiagnosticObservation, DiagnosticSeverity, EvidenceKind, ObservationState,
};

/// Maximum events retained per incident.
pub const MAX_EVENTS_PER_INCIDENT: usize = 500;
/// Maximum evidence entries retained per event.
pub const MAX_EVIDENCE_PER_EVENT: usize = 64;
/// Maximum diagnoses retained per incident.
pub const MAX_DIAGNOSES_PER_INCIDENT: usize = 32;
/// Maximum characters kept from an untrusted free-form field.
pub const MAX_TEXT_CHARS: usize = 1024;

/// Event category in the unified timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    Alert,
    Thermal,
    SensorAvailability,
    Hotplug,
    Power,
    Battery,
    PowerMode,
    CpuFrequency,
    Utilization,
    Collector,
    Storage,
    Network,
    Gpu,
    SuspendResume,
    Process,
    Anomaly,
    Correlation,
    Diagnostic,
    Benchmark,
    Recording,
    UserNote,
}

impl EventCategory {
    pub fn from_slug(slug: &str) -> Option<Self> {
        [
            Self::Alert,
            Self::Thermal,
            Self::SensorAvailability,
            Self::Hotplug,
            Self::Power,
            Self::Battery,
            Self::PowerMode,
            Self::CpuFrequency,
            Self::Utilization,
            Self::Collector,
            Self::Storage,
            Self::Network,
            Self::Gpu,
            Self::SuspendResume,
            Self::Process,
            Self::Anomaly,
            Self::Correlation,
            Self::Diagnostic,
            Self::Benchmark,
            Self::Recording,
            Self::UserNote,
        ]
        .into_iter()
        .find(|category| category.slug() == slug)
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Thermal => "thermal",
            Self::SensorAvailability => "sensor_availability",
            Self::Hotplug => "hotplug",
            Self::Power => "power",
            Self::Battery => "battery",
            Self::PowerMode => "power_mode",
            Self::CpuFrequency => "cpu_frequency",
            Self::Utilization => "utilization",
            Self::Collector => "collector",
            Self::Storage => "storage",
            Self::Network => "network",
            Self::Gpu => "gpu",
            Self::SuspendResume => "suspend_resume",
            Self::Process => "process",
            Self::Anomaly => "anomaly",
            Self::Correlation => "correlation",
            Self::Diagnostic => "diagnostic",
            Self::Benchmark => "benchmark",
            Self::Recording => "recording",
            Self::UserNote => "user_note",
        }
    }
}

/// Severity used across incidents and timeline events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentSeverity {
    Info,
    Warning,
    Critical,
}

impl IncidentSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    pub fn from_storage_str(text: &str) -> Self {
        match text {
            "critical" => Self::Critical,
            "warning" => Self::Warning,
            _ => Self::Info,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Info => "severity.info",
            Self::Warning => "severity.warning",
            Self::Critical => "severity.critical",
        }
    }

    fn from_anomaly(severity: AnomalySeverity) -> Self {
        match severity {
            AnomalySeverity::Info => Self::Info,
            AnomalySeverity::Warning => Self::Warning,
            AnomalySeverity::Critical => Self::Critical,
        }
    }
}

/// Evidence classification. The ordering is the strength-of-support ladder
/// requested by the investigation design; it is not a probability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceClass {
    MeasuredObservation,
    HardwareReportedState,
    StatisticalAnomaly,
    TemporalCorrelation,
    PlausibleHypothesis,
    ConfirmedCondition,
    InsufficientEvidence,
}

impl EvidenceClass {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::MeasuredObservation => "evidence.measured",
            Self::HardwareReportedState => "evidence.hardware_reported",
            Self::StatisticalAnomaly => "evidence.statistical",
            Self::TemporalCorrelation => "evidence.temporal",
            Self::PlausibleHypothesis => "evidence.hypothesis",
            Self::ConfirmedCondition => "evidence.confirmed",
            Self::InsufficientEvidence => "evidence.insufficient",
        }
    }
}

/// Resolution state of one event or incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionStatus {
    Open,
    Acknowledged,
    Resolved,
    Unknown,
}

impl ResolutionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Acknowledged => "acknowledged",
            Self::Resolved => "resolved",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_storage_str(text: &str) -> Self {
        match text {
            "acknowledged" => Self::Acknowledged,
            "resolved" => Self::Resolved,
            "unknown" => Self::Unknown,
            _ => Self::Open,
        }
    }
}

/// Where an event came from. Replayed and synthetic events are never presented
/// as live physical measurements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub collector: Option<String>,
    pub replay: bool,
    pub synthetic: bool,
}

impl Provenance {
    pub fn live(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            collector: None,
            replay: false,
            synthetic: false,
        }
    }

    pub fn replayed(source: impl Into<String>) -> Self {
        Self {
            replay: true,
            ..Self::live(source)
        }
    }

    pub fn synthetic(source: impl Into<String>) -> Self {
        Self {
            synthetic: true,
            ..Self::live(source)
        }
    }

    pub fn with_collector(mut self, collector: impl Into<String>) -> Self {
        self.collector = Some(collector.into());
        self
    }
}

/// One piece of supporting or contradicting evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub id: String,
    pub class: EvidenceClass,
    pub at_ms: u64,
    pub metric: Option<String>,
    pub component: Option<String>,
    pub sensor_id: Option<String>,
    pub value: Option<f64>,
    pub unit: Option<String>,
    pub text: String,
    pub source: String,
}

impl Evidence {
    pub fn new(
        class: EvidenceClass,
        at_ms: u64,
        source: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        let source = source.into();
        let text = bounded_text(text.into());
        let id = stable_id(
            "evidence",
            &[class.label_key(), &at_ms.to_string(), &source, &text],
        );
        Self {
            id,
            class,
            at_ms,
            metric: None,
            component: None,
            sensor_id: None,
            value: None,
            unit: None,
            text,
            source,
        }
    }

    pub fn with_metric(mut self, metric: impl Into<String>) -> Self {
        self.metric = Some(bounded_text(metric.into()));
        self
    }

    pub fn with_component(mut self, component: impl Into<String>) -> Self {
        self.component = Some(bounded_text(component.into()));
        self
    }

    pub fn with_sensor(mut self, sensor: impl Into<String>) -> Self {
        self.sensor_id = Some(bounded_text(sensor.into()));
        self
    }

    pub fn with_value(mut self, value: Option<f64>, unit: Option<&str>) -> Self {
        self.value = value.filter(|value| value.is_finite());
        self.unit = unit.map(|unit| bounded_text(unit.to_string()));
        self
    }
}

/// One observation in the unified timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncidentEvent {
    pub id: String,
    pub at_ms: u64,
    /// Monotonic timestamp when the collector can provide one. Ordering uses
    /// this before wall-clock time when both events have it.
    pub monotonic_ms: Option<u64>,
    pub last_seen_ms: u64,
    pub category: EventCategory,
    pub severity: IncidentSeverity,
    pub component: Option<String>,
    pub sensor_id: Option<String>,
    pub title_key: String,
    pub summary: String,
    pub evidence: Vec<Evidence>,
    pub duration_ms: Option<u64>,
    pub resolution: ResolutionStatus,
    pub provenance: Provenance,
    pub occurrence_count: u32,
}

impl IncidentEvent {
    pub fn new(
        at_ms: u64,
        category: EventCategory,
        severity: IncidentSeverity,
        title_key: impl Into<String>,
        provenance: Provenance,
    ) -> Self {
        let title_key = bounded_text(title_key.into());
        let id = stable_id(
            "event",
            &[
                category.slug(),
                &at_ms.to_string(),
                &title_key,
                &provenance.source,
            ],
        );
        Self {
            id,
            at_ms,
            monotonic_ms: None,
            last_seen_ms: at_ms,
            category,
            severity,
            component: None,
            sensor_id: None,
            title_key,
            summary: String::new(),
            evidence: Vec::new(),
            duration_ms: None,
            resolution: ResolutionStatus::Open,
            provenance,
            occurrence_count: 1,
        }
    }

    pub fn with_component(mut self, component: impl Into<String>) -> Self {
        self.component = Some(bounded_text(component.into()));
        self
    }

    pub fn with_sensor(mut self, sensor: impl Into<String>) -> Self {
        self.sensor_id = Some(bounded_text(sensor.into()));
        self
    }

    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = bounded_text(summary.into());
        self
    }

    pub fn with_monotonic(mut self, monotonic_ms: u64) -> Self {
        self.monotonic_ms = Some(monotonic_ms);
        self
    }

    pub fn with_duration(mut self, duration_ms: u64) -> Self {
        self.duration_ms = Some(duration_ms);
        self.last_seen_ms = self.at_ms.saturating_add(duration_ms);
        self
    }

    pub fn with_evidence(mut self, evidence: Evidence) -> Self {
        if self.evidence.len() < MAX_EVIDENCE_PER_EVENT
            && !self.evidence.iter().any(|item| item.id == evidence.id)
        {
            self.evidence.push(evidence);
        }
        self
    }

    pub fn with_resolution(mut self, resolution: ResolutionStatus) -> Self {
        self.resolution = resolution;
        self
    }

    /// Convert an evidence-driven diagnostic finding into an incident event.
    ///
    /// Additive only: nothing is stored unless the caller inserts it. The
    /// event carries the rule id, candidate summary and the finding's
    /// supporting, contradicting and missing evidence. It is a derived
    /// observation, never a confirmed hardware defect.
    pub fn from_evidence_diagnosis(finding: &crate::diagnosis::EvidenceDiagnosis) -> Self {
        let at_ms = finding.interval_end_ms;
        let severity = match finding.severity {
            crate::diagnostics::DiagnosticSeverity::Info => IncidentSeverity::Info,
            crate::diagnostics::DiagnosticSeverity::Warning => IncidentSeverity::Warning,
            crate::diagnostics::DiagnosticSeverity::Critical => IncidentSeverity::Critical,
        };
        let mut event = Self::new(
            at_ms,
            EventCategory::Diagnostic,
            severity,
            finding.rule_id.clone(),
            Provenance::live("diagnosis"),
        )
        .with_component(finding.component.clone())
        .with_summary(finding.candidate.summary.clone())
        .with_duration(
            finding
                .interval_end_ms
                .saturating_sub(finding.interval_start_ms),
        );
        for item in &finding.supporting {
            event = event.with_evidence(Evidence::new(
                EvidenceClass::StatisticalAnomaly,
                at_ms,
                item.source.clone(),
                format!(
                    "{}: {}",
                    item.reference,
                    item.observed.as_deref().unwrap_or("unavailable")
                ),
            ));
        }
        for item in &finding.contradicting {
            event = event.with_evidence(Evidence::new(
                EvidenceClass::InsufficientEvidence,
                at_ms,
                item.source.clone(),
                format!("contradicting {}: {}", item.reference, item.note),
            ));
        }
        for item in &finding.missing {
            event = event.with_evidence(Evidence::new(
                EvidenceClass::InsufficientEvidence,
                at_ms,
                item.source.clone(),
                format!("missing {}: {}", item.reference, item.note),
            ));
        }
        event
    }

    /// Convert a bounded energy-domain summary into a derived incident event.
    ///
    /// The event is informational and carries per-domain coverage/energy evidence.
    /// It is not a hardware diagnosis and is stored only when the caller stores it.
    pub fn from_energy_summary(summary: &crate::energy_profile::EnergyProfileSet) -> Self {
        let at_ms = summary.generated_at_ms;
        let total = summary
            .partial_energy_joules
            .map(|value| format!("{value:.3} J"))
            .unwrap_or_else(|| "unavailable".to_string());
        let mut event = Self::new(
            at_ms,
            EventCategory::Diagnostic,
            IncidentSeverity::Info,
            "energy.domain_summary",
            Provenance::live("energy"),
        )
        .with_component("energy")
        .with_summary(format!(
            "{} energy domain(s); partial total {total}; aggregation {:?}",
            summary.domains.len(),
            summary.aggregation
        ));
        for domain in summary.domains.iter().take(4) {
            event = event.with_evidence(Evidence::new(
                EvidenceClass::MeasuredObservation,
                at_ms,
                "energy",
                format!(
                    "{} · coverage {:.1}% · energy {:?}",
                    domain.domain.slug(),
                    domain.coverage_percent,
                    domain.integrated_energy_joules
                ),
            ));
        }
        event
    }

    /// Identity of the condition, independent of its latest timestamp.
    pub fn fingerprint(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.category.slug(),
            self.component.as_deref().unwrap_or(""),
            self.sensor_id.as_deref().unwrap_or(""),
            self.title_key
        )
    }

    fn merge(&mut self, newer: &Self) {
        self.last_seen_ms = self.last_seen_ms.max(newer.last_seen_ms);
        self.occurrence_count = self.occurrence_count.saturating_add(newer.occurrence_count);
        self.severity = self.severity.max(newer.severity);
        if newer.at_ms >= self.at_ms {
            self.summary = newer.summary.clone();
        }
        for evidence in &newer.evidence {
            if self.evidence.len() >= MAX_EVIDENCE_PER_EVENT {
                break;
            }
            if !self.evidence.iter().any(|item| item.id == evidence.id) {
                self.evidence.push(evidence.clone());
            }
        }
        let duration = self.last_seen_ms.saturating_sub(self.at_ms);
        if duration > 0 {
            self.duration_ms = Some(duration);
        }
    }

    /// Convert a statistical anomaly into an evidence-bearing timeline event.
    pub fn from_anomaly(event: &AnomalyEvent) -> Self {
        let mut incident = Self::new(
            event.detected_at_ms,
            EventCategory::Anomaly,
            IncidentSeverity::from_anomaly(event.severity),
            "investigation.event.anomaly",
            Provenance::live("anomaly"),
        )
        .with_summary(format!(
            "{} {} score {:.2}",
            event.metric,
            event.method.label(),
            event.score
        ))
        .with_duration(event.duration_ms);
        if let Some(component) = &event.component {
            incident.component = Some(bounded_text(component.clone()));
        }
        if let Some(sensor) = &event.sensor_id {
            incident.sensor_id = Some(bounded_text(sensor.clone()));
        }
        let mut observed = Evidence::new(
            EvidenceClass::MeasuredObservation,
            event.detected_at_ms,
            "anomaly",
            format!("observed {} = {}", event.metric, event.observed_value),
        )
        .with_metric(event.metric.clone())
        .with_value(Some(event.observed_value), None);
        if let Some(component) = &event.component {
            observed = observed.with_component(component.clone());
        }
        if let Some(sensor) = &event.sensor_id {
            observed = observed.with_sensor(sensor.clone());
        }
        incident = incident.with_evidence(observed);
        incident = incident.with_evidence(
            Evidence::new(
                EvidenceClass::StatisticalAnomaly,
                event.detected_at_ms,
                "anomaly",
                format!(
                    "{} over {} samples; baseline {:.3}; deviation {:.3}; score {:.2}",
                    event.method.label(),
                    event.baseline.samples,
                    event.baseline_value,
                    event.deviation,
                    event.score
                ),
            )
            .with_metric(event.metric.clone())
            .with_value(Some(event.baseline_value), None),
        );
        for limitation in &event.limitations {
            incident = incident.with_evidence(Evidence::new(
                EvidenceClass::InsufficientEvidence,
                event.detected_at_ms,
                "anomaly",
                format!("limitation: {limitation:?}"),
            ));
        }
        incident
    }

    /// Convert a diagnostic observation without upgrading its evidence class.
    pub fn from_diagnostic(observation: &DiagnosticObservation) -> Self {
        let category = match observation.category {
            DiagnosticCategory::Processor => EventCategory::Utilization,
            DiagnosticCategory::Thermal => EventCategory::Thermal,
            DiagnosticCategory::Graphics => EventCategory::Gpu,
            DiagnosticCategory::Memory | DiagnosticCategory::SystemPressure => {
                EventCategory::Utilization
            }
            DiagnosticCategory::Storage => EventCategory::Storage,
            DiagnosticCategory::Power => EventCategory::Power,
            DiagnosticCategory::Network => EventCategory::Network,
            DiagnosticCategory::DeviceAvailability => EventCategory::SensorAvailability,
        };
        let severity = match observation.severity {
            DiagnosticSeverity::Info => IncidentSeverity::Info,
            DiagnosticSeverity::Warning => IncidentSeverity::Warning,
            DiagnosticSeverity::Critical => IncidentSeverity::Critical,
        };
        let resolution = match observation.state {
            ObservationState::Active => ResolutionStatus::Open,
            ObservationState::Acknowledged => ResolutionStatus::Acknowledged,
            ObservationState::Resolved => ResolutionStatus::Resolved,
        };
        let class = match observation.evidence_kind {
            EvidenceKind::HardwareReported => EvidenceClass::HardwareReportedState,
            EvidenceKind::CounterIncrease | EvidenceKind::SustainedThreshold => {
                EvidenceClass::MeasuredObservation
            }
            EvidenceKind::Informational => EvidenceClass::InsufficientEvidence,
        };
        let mut evidence = Evidence::new(
            class,
            observation.timestamp_ms,
            observation.source.clone(),
            observation
                .evidence
                .clone()
                .unwrap_or_else(|| observation.rule_id.clone()),
        );
        if let Some(device) = &observation.device {
            evidence = evidence.with_component(device.clone());
        }
        let mut event = Self::new(
            observation.timestamp_ms,
            category,
            severity,
            observation.title_key,
            Provenance::live("diagnostics").with_collector(observation.source.clone()),
        )
        .with_summary(format!(
            "{} · {} · {:?}",
            observation.rule_id, observation.source, observation.availability
        ))
        .with_resolution(resolution)
        .with_evidence(evidence);
        if let Some(device) = &observation.device {
            event = event.with_component(device.clone());
        }
        event
    }

    /// Convert a cross-domain correlation while preserving its non-causal
    /// classification.
    pub fn from_correlation(observation: &CorrelationObservation, at_ms: u64) -> Self {
        let severity = match observation.severity {
            DiagnosticSeverity::Info => IncidentSeverity::Info,
            DiagnosticSeverity::Warning => IncidentSeverity::Warning,
            DiagnosticSeverity::Critical => IncidentSeverity::Critical,
        };
        let component = observation
            .domains
            .iter()
            .map(|domain| domain.label())
            .collect::<Vec<_>>()
            .join("+");
        let mut event = Self::new(
            at_ms,
            EventCategory::Correlation,
            severity,
            observation.headline_key,
            Provenance::live("correlation"),
        )
        .with_component(component)
        .with_summary(format!(
            "{} · {}",
            observation.explanation_key, observation.limitations_key
        ));
        for (key, value) in &observation.evidence {
            event = event.with_evidence(
                Evidence::new(
                    EvidenceClass::TemporalCorrelation,
                    at_ms,
                    "correlation",
                    format!("{key}={value}"),
                )
                .with_metric(key.clone()),
            );
        }
        event
    }

    /// Convert a user threshold alert.
    pub fn from_alert(alert: &AlertEvent) -> Self {
        Self::new(
            alert.at_ms,
            EventCategory::Alert,
            IncidentSeverity::Warning,
            "investigation.event.alert",
            Provenance::live("alerts"),
        )
        .with_component(alert.rule_id.clone())
        .with_summary(format!(
            "{} {:.2} (threshold {:.2})",
            alert.metric.label_key(),
            alert.value,
            alert.threshold
        ))
        .with_evidence(
            Evidence::new(
                EvidenceClass::MeasuredObservation,
                alert.at_ms,
                "alerts",
                format!("{} = {:.2}", alert.metric.label_key(), alert.value),
            )
            .with_metric(alert.metric.label_key())
            .with_value(Some(alert.value), None),
        )
    }
}

/// One evidence-linked diagnosis. It deliberately has no numeric confidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnosis {
    pub id: String,
    pub title_key: String,
    pub classification: EvidenceClass,
    pub severity: IncidentSeverity,
    pub supporting_evidence: Vec<String>,
    pub contradicting_evidence: Vec<String>,
    pub missing_measurements: Vec<String>,
    pub alternative_explanations: Vec<String>,
    pub verification_steps: Vec<String>,
}

impl Diagnosis {
    pub fn new(
        title_key: impl Into<String>,
        classification: EvidenceClass,
        severity: IncidentSeverity,
    ) -> Self {
        let title_key = bounded_text(title_key.into());
        let id = stable_id("diagnosis", &[&title_key, classification.label_key()]);
        Self {
            id,
            title_key,
            classification,
            severity,
            supporting_evidence: Vec::new(),
            contradicting_evidence: Vec::new(),
            missing_measurements: Vec::new(),
            alternative_explanations: Vec::new(),
            verification_steps: Vec::new(),
        }
    }
}

/// A grouped investigation subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    pub id: String,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub severity: IncidentSeverity,
    pub status: ResolutionStatus,
    pub title_key: String,
    pub summary: String,
    pub components: Vec<String>,
    pub session_id: Option<i64>,
    pub events: Vec<IncidentEvent>,
    pub diagnoses: Vec<Diagnosis>,
}

impl Incident {
    fn from_event(event: IncidentEvent) -> Self {
        let id = stable_id(
            "incident",
            &[
                &event.at_ms.to_string(),
                event.component.as_deref().unwrap_or(""),
                event.category.slug(),
            ],
        );
        let mut incident = Self {
            id,
            started_at_ms: event.at_ms,
            updated_at_ms: event.last_seen_ms,
            ended_at_ms: None,
            severity: event.severity,
            status: ResolutionStatus::Open,
            title_key: event.title_key.clone(),
            summary: event.summary.clone(),
            components: Vec::new(),
            session_id: None,
            events: Vec::new(),
            diagnoses: Vec::new(),
        };
        incident.push_event(event);
        incident
    }

    fn push_event(&mut self, event: IncidentEvent) {
        let index = self
            .events
            .binary_search_by(|existing| event_order(existing).cmp(&event_order(&event)))
            .unwrap_or_else(|index| index);
        if self.events.len() < MAX_EVENTS_PER_INCIDENT {
            self.events.insert(index, event);
        }
        self.recompute();
    }

    fn recompute(&mut self) {
        let Some(first) = self.events.first() else {
            return;
        };
        self.started_at_ms = self
            .events
            .iter()
            .map(|event| event.at_ms)
            .min()
            .unwrap_or(first.at_ms);
        self.updated_at_ms = self
            .events
            .iter()
            .map(|event| event.last_seen_ms)
            .max()
            .unwrap_or(first.last_seen_ms);
        self.severity = self
            .events
            .iter()
            .map(|event| event.severity)
            .max()
            .unwrap_or(first.severity);
        self.title_key = first.title_key.clone();
        self.summary = self
            .events
            .last()
            .map(|event| event.summary.clone())
            .unwrap_or_default();
        self.components = self
            .events
            .iter()
            .filter_map(|event| event.component.clone())
            .collect();
        self.components.sort();
        self.components.dedup();
        let all_resolved = self
            .events
            .iter()
            .all(|event| event.resolution == ResolutionStatus::Resolved);
        self.status = if all_resolved {
            ResolutionStatus::Resolved
        } else if self
            .events
            .iter()
            .any(|event| event.resolution == ResolutionStatus::Acknowledged)
        {
            ResolutionStatus::Acknowledged
        } else {
            ResolutionStatus::Open
        };
        self.ended_at_ms = all_resolved.then_some(self.updated_at_ms);
    }

    pub fn add_diagnosis(&mut self, diagnosis: Diagnosis) {
        if self.diagnoses.len() >= MAX_DIAGNOSES_PER_INCIDENT {
            return;
        }
        if let Some(existing) = self
            .diagnoses
            .iter_mut()
            .find(|existing| existing.id == diagnosis.id)
        {
            *existing = diagnosis;
        } else {
            self.diagnoses.push(diagnosis);
        }
    }

    pub fn acknowledge(&mut self, at_ms: u64) {
        for event in &mut self.events {
            if event.resolution == ResolutionStatus::Open {
                event.resolution = ResolutionStatus::Acknowledged;
            }
        }
        self.updated_at_ms = self.updated_at_ms.max(at_ms);
        self.recompute();
    }

    pub fn resolve(&mut self, at_ms: u64) {
        for event in &mut self.events {
            if event.resolution != ResolutionStatus::Resolved {
                event.resolution = ResolutionStatus::Resolved;
                event.last_seen_ms = event.last_seen_ms.max(at_ms);
            }
        }
        self.updated_at_ms = self.updated_at_ms.max(at_ms);
        self.recompute();
    }
}

fn event_order(event: &IncidentEvent) -> (u64, u64, &str) {
    (
        event.at_ms,
        event.monotonic_ms.unwrap_or(event.at_ms),
        event.id.as_str(),
    )
}

/// What an ingest operation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncidentChangeKind {
    Created,
    Appended,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncidentChange {
    pub incident_id: String,
    pub kind: IncidentChangeKind,
}

/// Filters applied to the unified timeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineFilter {
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub component: Option<String>,
    pub sensor_id: Option<String>,
    pub minimum_severity: Option<IncidentSeverity>,
    pub category: Option<EventCategory>,
    pub source: Option<String>,
    pub resolution: Option<ResolutionStatus>,
}

impl TimelineFilter {
    pub fn matches(&self, event: &IncidentEvent) -> bool {
        if let Some(start) = self.start_ms
            && event.at_ms < start
        {
            return false;
        }
        if let Some(end) = self.end_ms
            && event.at_ms > end
        {
            return false;
        }
        if let Some(component) = &self.component
            && !event
                .component
                .as_deref()
                .is_some_and(|value| contains_ignore_case(value, component))
        {
            return false;
        }
        if let Some(sensor) = &self.sensor_id
            && !event
                .sensor_id
                .as_deref()
                .is_some_and(|value| contains_ignore_case(value, sensor))
        {
            return false;
        }
        if let Some(severity) = self.minimum_severity
            && event.severity < severity
        {
            return false;
        }
        if let Some(category) = self.category
            && event.category != category
        {
            return false;
        }
        if let Some(source) = &self.source
            && !contains_ignore_case(&event.provenance.source, source)
        {
            return false;
        }
        if let Some(resolution) = self.resolution
            && event.resolution != resolution
        {
            return false;
        }
        true
    }
}

/// Bounded in-memory incident store. Persistence is a separate concern.
#[derive(Debug)]
pub struct IncidentStore {
    incidents: VecDeque<Incident>,
    capacity: usize,
    merge_window_ms: u64,
}

impl IncidentStore {
    pub fn new(capacity: usize) -> Self {
        Self {
            incidents: VecDeque::new(),
            capacity: capacity.max(1),
            merge_window_ms: 60_000,
        }
    }

    pub fn with_merge_window(mut self, merge_window_ms: u64) -> Self {
        self.merge_window_ms = merge_window_ms;
        self
    }

    pub fn incidents(&self) -> &VecDeque<Incident> {
        &self.incidents
    }

    /// Restore a persisted incident without re-running merge heuristics.
    pub fn restore(&mut self, incident: Incident) {
        if let Some(existing) = self
            .incidents
            .iter_mut()
            .find(|existing| existing.id == incident.id)
        {
            *existing = incident;
            return;
        }
        if self.incidents.len() == self.capacity {
            self.incidents.pop_front();
        }
        self.incidents.push_back(incident);
        self.incidents
            .make_contiguous()
            .sort_by_key(|incident| (incident.started_at_ms, incident.id.clone()));
    }

    pub fn get(&self, id: &str) -> Option<&Incident> {
        self.incidents.iter().find(|incident| incident.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Incident> {
        self.incidents.iter_mut().find(|incident| incident.id == id)
    }

    /// Merge or append one event. Related events with the same fingerprint are
    /// folded into one timeline entry instead of producing duplicates.
    pub fn ingest(&mut self, event: IncidentEvent) -> IncidentChange {
        let fingerprint = event.fingerprint();
        for incident in self.incidents.iter_mut().rev() {
            if event.at_ms.abs_diff(incident.updated_at_ms) > self.merge_window_ms {
                continue;
            }
            if let Some(existing) = incident
                .events
                .iter_mut()
                .find(|existing| existing.fingerprint() == fingerprint)
            {
                existing.merge(&event);
                incident.recompute();
                let incident_id = incident.id.clone();
                return IncidentChange {
                    incident_id,
                    kind: IncidentChangeKind::Merged,
                };
            }
            let same_component = event.component.as_deref().is_some_and(|component| {
                incident
                    .components
                    .iter()
                    .any(|existing| existing == component)
            });
            let same_category = incident
                .events
                .last()
                .is_some_and(|last| last.category == event.category);
            if same_component || same_category {
                incident.push_event(event);
                let incident_id = incident.id.clone();
                return IncidentChange {
                    incident_id,
                    kind: IncidentChangeKind::Appended,
                };
            }
        }

        let incident = Incident::from_event(event);
        let incident_id = incident.id.clone();
        if self.incidents.len() == self.capacity {
            self.incidents.pop_front();
        }
        self.incidents.push_back(incident);
        IncidentChange {
            incident_id,
            kind: IncidentChangeKind::Created,
        }
    }

    /// Flattened, globally ordered timeline with bounded output.
    pub fn timeline(&self, filter: &TimelineFilter, limit: usize) -> Vec<&IncidentEvent> {
        let mut events: Vec<&IncidentEvent> = self
            .incidents
            .iter()
            .flat_map(|incident| incident.events.iter())
            .filter(|event| filter.matches(event))
            .collect();
        events.sort_by(|left, right| event_order(left).cmp(&event_order(right)));
        events.truncate(limit);
        events
    }

    pub fn acknowledge(&mut self, incident_id: &str, at_ms: u64) -> bool {
        let Some(incident) = self.get_mut(incident_id) else {
            return false;
        };
        incident.acknowledge(at_ms);
        true
    }

    pub fn resolve(&mut self, incident_id: &str, at_ms: u64) -> bool {
        let Some(incident) = self.get_mut(incident_id) else {
            return false;
        };
        incident.resolve(at_ms);
        true
    }
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// Keep untrusted text single-line and bounded before it enters a timeline or
/// an exported bundle.
pub fn bounded_text(mut text: String) -> String {
    text.retain(|character| !character.is_control() || character == ' ');
    let text = text.trim();
    if text.chars().count() <= MAX_TEXT_CHARS {
        return text.to_string();
    }
    let mut bounded = text.chars().take(MAX_TEXT_CHARS).collect::<String>();
    bounded.push('…');
    bounded
}

fn stable_id(prefix: &str, parts: &[&str]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{prefix}:{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anomaly::{BaselineWindow, ConfidenceLimitation, DetectionMethod, RecoveryStatus};

    fn event(at_ms: u64, category: EventCategory, component: &str) -> IncidentEvent {
        IncidentEvent::new(
            at_ms,
            category,
            IncidentSeverity::Warning,
            "investigation.event.test",
            Provenance::live("test"),
        )
        .with_component(component)
    }

    #[test]
    fn diagnostic_finding_becomes_an_incident_event() {
        use crate::model::snapshot::{MemorySample, Snapshot};

        let snapshot = Snapshot {
            sampled_at_ms: 5_000,
            memory: MemorySample {
                total_bytes: 100,
                used_bytes: Some(95),
                pressure_some_avg10: Some(25.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let report =
            crate::diagnosis::evaluate(&crate::diagnosis::EvidenceInput::new(&snapshot, &[]));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == crate::diagnosis::MEMORY_RULE)
            .expect("memory finding");
        let event = IncidentEvent::from_evidence_diagnosis(finding);
        assert_eq!(event.category, EventCategory::Diagnostic);
        assert_eq!(event.severity, IncidentSeverity::Warning);
        assert_eq!(event.title_key, crate::diagnosis::MEMORY_RULE);
        assert_eq!(event.component.as_deref(), Some("memory"));
        assert!(event.summary.contains("pressure"));
        assert!(!event.evidence.is_empty());
        assert_eq!(event.provenance.source, "diagnosis");
        assert!(!event.provenance.replay);
        // Deterministic for identical input.
        assert_eq!(event.id, IncidentEvent::from_evidence_diagnosis(finding).id);
    }

    #[test]
    fn energy_summary_becomes_a_derived_incident_event() {
        use crate::energy::{Measurement, MeasurementDomain, MeasurementProvenance};
        use crate::energy_profile::build_energy_profiles;

        let measurements = [
            Measurement::power(
                MeasurementDomain::cpu_package(),
                Some(10.0),
                0,
                MeasurementProvenance::new("powercap", "/sys/class/powercap", None),
            ),
            Measurement::power(
                MeasurementDomain::cpu_package(),
                Some(10.0),
                1_000,
                MeasurementProvenance::new("powercap", "/sys/class/powercap", None),
            ),
        ];
        let summary = build_energy_profiles(&measurements, 5_000);
        let event = IncidentEvent::from_energy_summary(&summary);
        assert_eq!(event.category, EventCategory::Diagnostic);
        assert_eq!(event.severity, IncidentSeverity::Info);
        assert_eq!(event.component.as_deref(), Some("energy"));
        assert!(event.summary.contains("1 energy domain"));
        assert!(!event.evidence.is_empty());
        assert_eq!(event.at_ms, summary.generated_at_ms);
        assert_eq!(event.id, IncidentEvent::from_energy_summary(&summary).id);
    }
    #[test]
    fn repeated_events_merge_instead_of_duplicating() {
        let mut store = IncidentStore::new(8);
        let first = store.ingest(event(1_000, EventCategory::Thermal, "cpu0"));
        let second = store.ingest(event(2_000, EventCategory::Thermal, "cpu0"));
        assert_eq!(first.incident_id, second.incident_id);
        assert_eq!(second.kind, IncidentChangeKind::Merged);
        let incident = store.get(&first.incident_id).expect("incident");
        assert_eq!(incident.events.len(), 1);
        assert_eq!(incident.events[0].occurrence_count, 2);
        assert_eq!(incident.events[0].last_seen_ms, 2_000);
    }

    #[test]
    fn related_events_group_but_unrelated_events_do_not() {
        let mut store = IncidentStore::new(8);
        let first = store.ingest(event(1_000, EventCategory::Thermal, "cpu0"));
        let related = store.ingest(event(2_000, EventCategory::Utilization, "cpu0"));
        assert_eq!(first.incident_id, related.incident_id);
        assert_eq!(related.kind, IncidentChangeKind::Appended);
        let unrelated = store.ingest(event(2_500, EventCategory::Storage, "nvme0"));
        assert_ne!(first.incident_id, unrelated.incident_id);
        assert_eq!(store.incidents().len(), 2);
    }

    #[test]
    fn old_events_start_a_new_incident() {
        let mut store = IncidentStore::new(8).with_merge_window(1_000);
        let first = store.ingest(event(1_000, EventCategory::Thermal, "cpu0"));
        let later = store.ingest(event(10_000, EventCategory::Thermal, "cpu0"));
        assert_ne!(first.incident_id, later.incident_id);
    }

    #[test]
    fn timeline_is_ordered_and_filterable() {
        let mut store = IncidentStore::new(8);
        store.ingest(event(3_000, EventCategory::Thermal, "cpu0"));
        store.ingest(event(1_000, EventCategory::Storage, "nvme0"));
        store.ingest(
            event(2_000, EventCategory::Thermal, "gpu0")
                .with_component("gpu0")
                .with_resolution(ResolutionStatus::Resolved),
        );
        let all = store.timeline(&TimelineFilter::default(), 10);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].at_ms, 1_000);
        assert_eq!(all[1].at_ms, 2_000);
        assert_eq!(all[2].at_ms, 3_000);

        let filter = TimelineFilter {
            component: Some("GPU".to_string()),
            resolution: Some(ResolutionStatus::Resolved),
            ..TimelineFilter::default()
        };
        let filtered = store.timeline(&filter, 10);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].component.as_deref(), Some("gpu0"));
    }

    #[test]
    fn timeline_severity_and_time_filters_are_inclusive() {
        let mut store = IncidentStore::new(8);
        store.ingest(event(1_000, EventCategory::Thermal, "cpu0"));
        let critical = IncidentEvent::new(
            2_000,
            EventCategory::Storage,
            IncidentSeverity::Critical,
            "investigation.event.storage",
            Provenance::live("test"),
        );
        store.ingest(critical);
        let filter = TimelineFilter {
            start_ms: Some(1_000),
            end_ms: Some(2_000),
            minimum_severity: Some(IncidentSeverity::Warning),
            ..TimelineFilter::default()
        };
        assert_eq!(store.timeline(&filter, 10).len(), 2);
        let critical_filter = TimelineFilter {
            minimum_severity: Some(IncidentSeverity::Critical),
            ..TimelineFilter::default()
        };
        assert_eq!(store.timeline(&critical_filter, 10).len(), 1);
    }

    #[test]
    fn timeline_respects_output_bound() {
        let mut store = IncidentStore::new(8);
        for index in 0..20 {
            store.ingest(event(index * 100_000, EventCategory::Thermal, "cpu0"));
        }
        assert_eq!(store.timeline(&TimelineFilter::default(), 5).len(), 5);
    }

    #[test]
    fn acknowledge_and_resolve_update_incident_status() {
        let mut store = IncidentStore::new(8);
        let change = store.ingest(event(1_000, EventCategory::Thermal, "cpu0"));
        assert!(store.acknowledge(&change.incident_id, 2_000));
        assert_eq!(
            store.get(&change.incident_id).expect("incident").status,
            ResolutionStatus::Acknowledged
        );
        assert!(store.resolve(&change.incident_id, 3_000));
        let incident = store.get(&change.incident_id).expect("incident");
        assert_eq!(incident.status, ResolutionStatus::Resolved);
        assert_eq!(incident.ended_at_ms, Some(3_000));
    }

    #[test]
    fn anomaly_conversion_carries_evidence_and_limitations() {
        let anomaly = AnomalyEvent {
            id: "anomaly:cpu.temp:1000:robust_z_score".to_string(),
            metric: "cpu.temp".to_string(),
            component: Some("cpu0".to_string()),
            sensor_id: Some("coretemp:Package".to_string()),
            detected_at_ms: 1_000,
            baseline: BaselineWindow {
                samples: 20,
                start_ms: Some(0),
                end_ms: Some(900),
                mean_interval_ms: Some(1000),
            },
            baseline_value: 55.0,
            observed_value: 82.0,
            deviation: 27.0,
            score: 3.2,
            method: DetectionMethod::RobustZScore,
            severity: AnomalySeverity::Critical,
            supporting_samples: 3,
            duration_ms: 2_000,
            limitations: vec![ConfidenceLimitation::ShortBaseline],
            recovery: RecoveryStatus::Active,
        };
        let event = IncidentEvent::from_anomaly(&anomaly);
        assert_eq!(event.category, EventCategory::Anomaly);
        assert_eq!(event.severity, IncidentSeverity::Critical);
        assert_eq!(event.component.as_deref(), Some("cpu0"));
        assert_eq!(event.sensor_id.as_deref(), Some("coretemp:Package"));
        assert!(event.evidence.iter().any(|evidence| {
            evidence.class == EvidenceClass::StatisticalAnomaly
                && evidence.metric.as_deref() == Some("cpu.temp")
        }));
        assert!(
            event
                .evidence
                .iter()
                .any(|evidence| evidence.class == EvidenceClass::InsufficientEvidence)
        );
    }

    #[test]
    fn ids_are_deterministic() {
        let first = event(1_000, EventCategory::Thermal, "cpu0");
        let second = event(1_000, EventCategory::Thermal, "cpu0");
        assert_eq!(first.id, second.id);
        let different = event(2_000, EventCategory::Thermal, "cpu0");
        assert_ne!(first.id, different.id);
    }

    #[test]
    fn untrusted_text_is_single_line_and_bounded() {
        let text = format!(
            "line one\nline two\u{0}{}",
            "x".repeat(MAX_TEXT_CHARS + 100)
        );
        let bounded = bounded_text(text);
        assert!(!bounded.contains('\n'));
        assert!(!bounded.contains('\u{0}'));
        assert_eq!(bounded.chars().count(), MAX_TEXT_CHARS + 1);
        assert!(bounded.ends_with('…'));
    }
}
