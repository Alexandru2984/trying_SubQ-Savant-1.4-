//! Bounded, read-only system events and a temporally aligned diagnostic
//! timeline.
//!
//! Events are facts reported by a local read-only source (kernel interface,
//! sysfs state-change detector, application observation) or explicitly marked
//! synthetic. The alignment step never rewrites an event: it assigns an
//! effective timestamp, records the offset it applied, and marks ambiguous
//! events instead of silently reordering them. Monotonic timestamps, when a
//! source provides them, are used only to corroborate ordering.
//!
//! The timeline merges events with derived evidence (diagnostic findings,
//! profile revisions, configuration changes and benchmark markers) and labels
//! each entry's certainty. Association is never presented as causation.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::configuration::ConfigurationDiff;
use crate::diagnosis::EvidenceDiagnosis;
use crate::diagnostics::DiagnosticSeverity;
use crate::model::availability::Availability;
use crate::profile::BehavioralProfile;

/// Maximum events considered by one alignment.
pub const MAX_EVENTS: usize = 4_096;
/// Maximum entries in one timeline.
pub const MAX_TIMELINE_ENTRIES: usize = 8_192;
/// Default tolerance for wall-clock jumps, in milliseconds.
pub const CLOCK_TOLERANCE_MS: u64 = 2_000;

/// What an event describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemEventKind {
    Boot,
    Shutdown,
    Suspend,
    Resume,
    DeviceAdded,
    DeviceRemoved,
    DriverChange,
    ThermalEvent,
    StorageEvent,
    PowerSourceChange,
    FilesystemChange,
    NetworkChange,
    ClockDiscontinuity,
    CollectionGap,
    SensorAvailability,
    /// A device appeared or changed state without a confirmed add/remove.
    DeviceChange,
    /// An application event without a more specific system-event meaning.
    Other,
}

impl SystemEventKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Shutdown => "shutdown",
            Self::Suspend => "suspend",
            Self::Resume => "resume",
            Self::DeviceAdded => "device_added",
            Self::DeviceRemoved => "device_removed",
            Self::DriverChange => "driver_change",
            Self::ThermalEvent => "thermal_event",
            Self::StorageEvent => "storage_event",
            Self::PowerSourceChange => "power_source_change",
            Self::FilesystemChange => "filesystem_change",
            Self::NetworkChange => "network_change",
            Self::ClockDiscontinuity => "clock_discontinuity",
            Self::CollectionGap => "collection_gap",
            Self::SensorAvailability => "sensor_availability",
            Self::DeviceChange => "device_change",
            Self::Other => "other",
        }
    }
}

/// Where an event came from. None of these sources requires privileges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    Proc,
    Sysfs,
    PowerSupply,
    Thermal,
    Application,
    Benchmark,
    Synthetic,
}

impl EventSource {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Proc => "proc",
            Self::Sysfs => "sysfs",
            Self::PowerSupply => "power_supply",
            Self::Thermal => "thermal",
            Self::Application => "application",
            Self::Benchmark => "benchmark",
            Self::Synthetic => "synthetic",
        }
    }
}

fn bounded(text: &str, max: usize) -> String {
    let single: String = text
        .chars()
        .filter(|character| !character.is_control() || *character == '\t')
        .map(|character| if character == '\t' { ' ' } else { character })
        .take(max)
        .collect();
    single
}

/// One observed or explicitly synthetic event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEvent {
    /// Deterministic identifier derived from kind, source, time, subject and
    /// summary.
    pub id: String,
    pub kind: SystemEventKind,
    pub source: EventSource,
    /// Wall-clock observation time in Unix milliseconds.
    pub at_ms: u64,
    /// Monotonic source time, when the source exposes one.
    pub monotonic_ms: Option<u64>,
    pub subject: Option<String>,
    pub summary: String,
    pub severity: DiagnosticSeverity,
    pub availability: Availability,
    pub evidence: Vec<String>,
    /// True only for scenario/test data, never for a local observation.
    pub synthetic: bool,
}

impl SystemEvent {
    fn with_identity(mut self) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(
            format!(
                "{}|{}|{}|{}|{}",
                self.kind.slug(),
                self.source.slug(),
                self.at_ms,
                self.subject.as_deref().unwrap_or("-"),
                self.summary
            )
            .as_bytes(),
        );
        self.id = hasher
            .finalize()
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.summary = bounded(&self.summary, 512);
        self.evidence = self
            .evidence
            .iter()
            .take(8)
            .map(|item| bounded(item, 256))
            .collect();
        self
    }

    /// A locally observed event.
    pub fn observed(
        kind: SystemEventKind,
        source: EventSource,
        at_ms: u64,
        subject: Option<&str>,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            id: String::new(),
            kind,
            source,
            at_ms,
            monotonic_ms: None,
            subject: subject.map(str::to_string),
            summary: summary.into(),
            severity: DiagnosticSeverity::Info,
            availability: Availability::Available,
            evidence: Vec::new(),
            synthetic: false,
        }
        .with_identity()
    }

    /// A labelled synthetic event for scenarios and tests.
    pub fn synthetic(
        kind: SystemEventKind,
        at_ms: u64,
        subject: Option<&str>,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            synthetic: true,
            ..Self::observed(kind, EventSource::Synthetic, at_ms, subject, summary)
        }
    }

    pub fn with_monotonic(mut self, monotonic_ms: u64) -> Self {
        self.monotonic_ms = Some(monotonic_ms);
        self
    }

    pub fn with_severity(mut self, severity: DiagnosticSeverity) -> Self {
        self.severity = severity;
        self.with_identity()
    }

    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence.push(evidence.into());
        self.with_identity()
    }

    /// Adapt an event produced by an existing read-only state-change detector
    /// (battery/power, filesystem, network, USB, PCIe link, hotplug, ...).
    ///
    /// The detector's summary, evidence and provenance are preserved. This is
    /// a representation adapter, not a new measurement source.
    pub fn from_incident_event(event: &crate::incident::IncidentEvent) -> Self {
        use crate::incident::{EventCategory, IncidentSeverity};

        let kind = match event.category {
            EventCategory::Thermal => SystemEventKind::ThermalEvent,
            EventCategory::SensorAvailability => SystemEventKind::SensorAvailability,
            EventCategory::Hotplug => SystemEventKind::DeviceChange,
            EventCategory::Power | EventCategory::Battery | EventCategory::PowerMode => {
                SystemEventKind::PowerSourceChange
            }
            EventCategory::Storage => SystemEventKind::StorageEvent,
            EventCategory::Network => SystemEventKind::NetworkChange,
            EventCategory::SuspendResume => SystemEventKind::Resume,
            EventCategory::Collector => SystemEventKind::CollectionGap,
            _ => SystemEventKind::Other,
        };
        let hint = format!(
            "{} {:?} {}",
            event.provenance.source, event.provenance.collector, event.title_key
        )
        .to_ascii_lowercase();
        let source = if hint.contains("benchmark") {
            EventSource::Benchmark
        } else if hint.contains("battery") || hint.contains("power") {
            EventSource::PowerSupply
        } else if hint.contains("thermal") {
            EventSource::Thermal
        } else if hint.contains("usb")
            || hint.contains("pci")
            || hint.contains("hotplug")
            || hint.contains("network")
            || hint.contains("filesystem")
            || hint.contains("hwmon")
        {
            EventSource::Sysfs
        } else if hint.contains("proc") {
            EventSource::Proc
        } else {
            EventSource::Application
        };
        let severity = match event.severity {
            IncidentSeverity::Info => DiagnosticSeverity::Info,
            IncidentSeverity::Warning => DiagnosticSeverity::Warning,
            IncidentSeverity::Critical => DiagnosticSeverity::Critical,
        };
        let subject = event
            .component
            .as_deref()
            .or(event.sensor_id.as_deref())
            .unwrap_or("system");
        let summary = if event.summary.is_empty() {
            event.title_key.clone()
        } else {
            event.summary.clone()
        };
        let mut adapted = Self::observed(kind, source, event.at_ms, Some(subject), summary)
            .with_severity(severity);
        if let Some(monotonic) = event.monotonic_ms {
            adapted = adapted.with_monotonic(monotonic);
        }
        for evidence in &event.evidence {
            adapted = adapted.with_evidence(format!("{}: {}", evidence.source, evidence.text));
        }
        adapted.synthetic = event.provenance.synthetic || event.provenance.replay;
        adapted
    }
}

/// How much the alignment trusts an event's effective time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentConfidence {
    /// No adjustment was required.
    Aligned,
    /// A wall-clock rollback was compensated to preserve order.
    Clamped,
    /// The timestamp was unusable (zero), contradictory with monotonic time,
    /// or in the future beyond tolerance.
    Uncertain,
}

impl AlignmentConfidence {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Aligned => "aligned",
            Self::Clamped => "clamped",
            Self::Uncertain => "uncertain",
        }
    }
}

/// One event with its effective timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignedEvent {
    pub event: SystemEvent,
    pub effective_ms: u64,
    /// Cumulative wall-clock offset applied, in milliseconds.
    pub offset_ms: i64,
    pub confidence: AlignmentConfidence,
}

/// Result of aligning a bounded event set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignmentReport {
    pub considered: usize,
    pub aligned: Vec<AlignedEvent>,
    pub clock_discontinuities: usize,
    pub duplicates: usize,
    pub unaligned: usize,
    pub uncertain: usize,
    pub notes: Vec<String>,
}

/// Align events in collection order.
///
/// A backward wall-clock jump larger than `tolerance_ms` is compensated so the
/// event order is preserved; the event is marked `Clamped` and the offset is
/// recorded. Events dated in the future (beyond tolerance) and events with no
/// timestamp are marked `Uncertain`, never discarded.
pub fn align(events: &[SystemEvent], now_ms: u64, tolerance_ms: u64) -> AlignmentReport {
    let mut notes = Vec::new();
    let mut seen = BTreeSet::new();
    let mut aligned = Vec::new();
    let mut offset_ms: i64 = 0;
    let mut last_effective: Option<u64> = None;
    let mut clock_discontinuities = 0;
    let mut duplicates = 0;
    let mut unaligned = 0;

    for event in events.iter().take(MAX_EVENTS) {
        if !seen.insert(event.id.clone()) {
            duplicates += 1;
            continue;
        }
        if event.at_ms == 0 {
            unaligned += 1;
            aligned.push(AlignedEvent {
                event: event.clone(),
                effective_ms: 0,
                offset_ms,
                confidence: AlignmentConfidence::Uncertain,
            });
            continue;
        }
        let mut effective = if offset_ms >= 0 {
            event.at_ms.saturating_add(offset_ms as u64)
        } else {
            event.at_ms.saturating_sub(offset_ms.unsigned_abs())
        };
        let mut confidence = AlignmentConfidence::Aligned;
        if let Some(last) = last_effective
            && effective.saturating_add(tolerance_ms) < last
        {
            // Wall clock moved backwards: keep the timeline ordered and record
            // the correction instead of rewriting the event.
            offset_ms += last as i64 - event.at_ms as i64;
            effective = last;
            clock_discontinuities += 1;
            confidence = AlignmentConfidence::Clamped;
        }
        if effective > now_ms.saturating_add(tolerance_ms) {
            effective = now_ms;
            confidence = AlignmentConfidence::Uncertain;
        }
        last_effective = Some(last_effective.map_or(effective, |last| last.max(effective)));
        aligned.push(AlignedEvent {
            event: event.clone(),
            effective_ms: effective,
            offset_ms,
            confidence,
        });
    }
    if events.len() > MAX_EVENTS {
        notes.push(format!(
            "Event limit reached; {} oldest events were not considered",
            events.len() - MAX_EVENTS
        ));
    }
    if duplicates > 0 {
        notes.push(format!("{duplicates} duplicate event id(s) were ignored"));
    }
    if clock_discontinuities > 0 {
        notes.push(format!(
            "{clock_discontinuities} wall-clock discontinuity(ies) were compensated for ordering"
        ));
    }
    if unaligned > 0 {
        notes.push(format!("{unaligned} event(s) had no usable timestamp"));
    }

    // Monotonic corroboration: among events that expose a monotonic time, the
    // order must agree with the effective wall order. Contradictions are
    // marked uncertain rather than trusted.
    aligned.sort_by(|left, right| {
        (left.effective_ms, &left.event.id).cmp(&(right.effective_ms, &right.event.id))
    });
    let mut last_monotonic: Option<u64> = None;
    for entry in &mut aligned {
        if let Some(monotonic) = entry.event.monotonic_ms {
            if last_monotonic.is_some_and(|last| monotonic < last)
                && entry.confidence == AlignmentConfidence::Aligned
            {
                entry.confidence = AlignmentConfidence::Uncertain;
            }
            last_monotonic = Some(last_monotonic.map_or(monotonic, |last| last.max(monotonic)));
        }
    }
    let uncertain = aligned
        .iter()
        .filter(|entry| entry.confidence == AlignmentConfidence::Uncertain)
        .count();
    if uncertain > 0 {
        notes.push(format!(
            "{uncertain} event(s) have uncertain temporal alignment"
        ));
    }
    AlignmentReport {
        considered: events.len().min(MAX_EVENTS),
        aligned,
        clock_discontinuities,
        duplicates,
        unaligned,
        uncertain,
        notes,
    }
}

/// Kind of a timeline entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineKind {
    SystemEvent,
    DiagnosticFinding,
    ProfileRevision,
    ConfigurationChange,
    BenchmarkMarker,
}

impl TimelineKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::SystemEvent => "system_event",
            Self::DiagnosticFinding => "diagnostic_finding",
            Self::ProfileRevision => "profile_revision",
            Self::ConfigurationChange => "configuration_change",
            Self::BenchmarkMarker => "benchmark_marker",
        }
    }
}

/// Epistemic status of a timeline entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineCertainty {
    /// Directly reported by a local source.
    Observed,
    /// Computed from observed data (statistics, health, trend).
    Derived,
    /// Temporally near another entry; no causal claim.
    Associated,
    /// Alignment or source could not establish a reliable time or value.
    Uncertain,
}

impl TimelineCertainty {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Derived => "derived",
            Self::Associated => "associated",
            Self::Uncertain => "uncertain",
        }
    }
}

/// One entry of the unified diagnostic timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub id: String,
    pub kind: TimelineKind,
    pub at_ms: u64,
    pub title: String,
    pub detail: String,
    pub source: String,
    pub severity: DiagnosticSeverity,
    pub certainty: TimelineCertainty,
    pub evidence: Vec<String>,
}

/// Benchmark marker supplied by an existing benchmark result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchmarkMarker {
    pub at_ms: u64,
    pub workload: String,
    pub summary: String,
    pub result_id: Option<i64>,
}

/// Inputs for one timeline. All slices are caller-bounded.
pub struct TimelineInput<'a> {
    pub events: &'a [SystemEvent],
    pub findings: &'a [EvidenceDiagnosis],
    pub profiles: &'a [BehavioralProfile],
    pub configuration: Option<&'a ConfigurationDiff>,
    pub benchmarks: &'a [BenchmarkMarker],
    pub now_ms: u64,
    pub clock_tolerance_ms: u64,
    /// Inclusive display range.
    pub range: Option<(u64, u64)>,
}

impl<'a> TimelineInput<'a> {
    pub fn new(now_ms: u64) -> Self {
        Self {
            events: &[],
            findings: &[],
            profiles: &[],
            configuration: None,
            benchmarks: &[],
            now_ms,
            clock_tolerance_ms: CLOCK_TOLERANCE_MS,
            range: None,
        }
    }
}

/// Merged, aligned, bounded timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticTimeline {
    pub generated_at_ms: u64,
    pub range_start_ms: u64,
    pub range_end_ms: u64,
    pub entries: Vec<TimelineEntry>,
    pub alignment: AlignmentReport,
    pub notes: Vec<String>,
}

impl DiagnosticTimeline {
    pub fn count(&self, kind: TimelineKind) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.kind == kind)
            .count()
    }

    pub fn count_certainty(&self, certainty: TimelineCertainty) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.certainty == certainty)
            .count()
    }
}

fn entry_id(kind: TimelineKind, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.slug().as_bytes());
    for part in parts {
        hasher.update(b"|");
        hasher.update(part.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Merge aligned system events with derived evidence.
pub fn build_timeline(input: &TimelineInput<'_>) -> DiagnosticTimeline {
    let alignment = align(input.events, input.now_ms, input.clock_tolerance_ms);
    let mut entries: Vec<TimelineEntry> = Vec::new();
    let mut notes = alignment.notes.clone();

    for aligned in &alignment.aligned {
        entries.push(TimelineEntry {
            id: format!("event:{}", aligned.event.id),
            kind: TimelineKind::SystemEvent,
            at_ms: aligned.effective_ms,
            title: aligned.event.kind.slug().to_string(),
            detail: aligned.event.summary.clone(),
            source: aligned.event.source.slug().to_string(),
            severity: aligned.event.severity,
            certainty: match aligned.confidence {
                AlignmentConfidence::Aligned => TimelineCertainty::Observed,
                AlignmentConfidence::Clamped | AlignmentConfidence::Uncertain => {
                    TimelineCertainty::Uncertain
                }
            },
            evidence: aligned.event.evidence.clone(),
        });
    }

    for finding in input.findings {
        let mut evidence: Vec<String> = finding
            .supporting
            .iter()
            .map(|item| {
                format!(
                    "support: {} = {}",
                    item.reference,
                    item.observed.as_deref().unwrap_or("unavailable")
                )
            })
            .collect();
        for item in &finding.contradicting {
            evidence.push(format!(
                "contradict: {} = {}",
                item.reference,
                item.observed.as_deref().unwrap_or("unavailable")
            ));
        }
        for item in &finding.missing {
            evidence.push(format!("missing: {} ({})", item.reference, item.note));
        }
        entries.push(TimelineEntry {
            id: entry_id(
                TimelineKind::DiagnosticFinding,
                &[
                    &finding.rule_id,
                    &finding.component,
                    &finding.interval_start_ms.to_string(),
                ],
            ),
            kind: TimelineKind::DiagnosticFinding,
            at_ms: finding.interval_end_ms,
            title: finding.rule_id.clone(),
            detail: finding.candidate.summary.clone(),
            source: "diagnosis".to_string(),
            severity: finding.severity,
            certainty: TimelineCertainty::Derived,
            evidence,
        });
    }

    for profile in input.profiles {
        entries.push(TimelineEntry {
            id: entry_id(
                TimelineKind::ProfileRevision,
                &[&profile.key.label(), &profile.revision.to_string()],
            ),
            kind: TimelineKind::ProfileRevision,
            at_ms: profile.created_at_ms,
            title: format!("{} r{}", profile.key.metric_id, profile.revision),
            detail: format!(
                "{} · confidence {} · median {}",
                profile.lifecycle.slug(),
                profile.confidence.level.slug(),
                profile
                    .summary
                    .median
                    .map(|value| format!("{value:.3}"))
                    .unwrap_or_else(|| "-".to_string())
            ),
            source: "profile".to_string(),
            severity: DiagnosticSeverity::Info,
            certainty: TimelineCertainty::Derived,
            evidence: profile.limitations.clone(),
        });
    }

    if let Some(diff) = input.configuration {
        for (index, change) in diff.changes.iter().enumerate() {
            entries.push(TimelineEntry {
                id: entry_id(
                    TimelineKind::ConfigurationChange,
                    &[
                        &change.component_id,
                        change.category.slug(),
                        &index.to_string(),
                    ],
                ),
                kind: TimelineKind::ConfigurationChange,
                at_ms: diff.to_observed_at_ms,
                title: change.category.slug().to_string(),
                detail: change.explanation.clone(),
                source: "configuration".to_string(),
                severity: DiagnosticSeverity::Info,
                certainty: match change.certainty {
                    crate::configuration::ChangeCertainty::Observed => TimelineCertainty::Observed,
                    crate::configuration::ChangeCertainty::Uncertain => {
                        TimelineCertainty::Uncertain
                    }
                },
                evidence: vec![format!("component {}", change.component_id)],
            });
        }
    }

    for marker in input.benchmarks {
        entries.push(TimelineEntry {
            id: entry_id(
                TimelineKind::BenchmarkMarker,
                &[
                    &marker.workload,
                    &marker.at_ms.to_string(),
                    marker
                        .result_id
                        .map(|id| id.to_string())
                        .as_deref()
                        .unwrap_or("-"),
                ],
            ),
            kind: TimelineKind::BenchmarkMarker,
            at_ms: marker.at_ms,
            title: marker.workload.clone(),
            detail: marker.summary.clone(),
            source: "benchmark".to_string(),
            severity: DiagnosticSeverity::Info,
            certainty: TimelineCertainty::Observed,
            evidence: marker
                .result_id
                .map(|id| vec![format!("benchmark result {id}")])
                .unwrap_or_default(),
        });
    }

    entries.sort_by(|left, right| {
        (left.at_ms, left.kind, &left.id).cmp(&(right.at_ms, right.kind, &right.id))
    });
    entries.dedup_by(|left, right| left.id == right.id);
    if entries.len() > MAX_TIMELINE_ENTRIES {
        let excess = entries.len() - MAX_TIMELINE_ENTRIES;
        entries.drain(..excess);
        notes.push(format!(
            "Timeline entry limit reached; {excess} oldest entries were omitted"
        ));
    }
    let (range_start_ms, range_end_ms) = input.range.unwrap_or_else(|| {
        (
            entries.first().map(|entry| entry.at_ms).unwrap_or(0),
            entries
                .last()
                .map(|entry| entry.at_ms)
                .unwrap_or(input.now_ms),
        )
    });
    if let Some((start, end)) = input.range {
        entries.retain(|entry| entry.at_ms >= start && entry.at_ms <= end);
    }
    DiagnosticTimeline {
        generated_at_ms: input.now_ms,
        range_start_ms,
        range_end_ms,
        entries,
        alignment,
        notes,
    }
}

/// Convert a debounced sysfs hotplug batch into a bounded device-change event.
///
/// The batch carries changed entry names and a monotonic batch time, not a
/// wall clock, so the caller supplies the observation time.
pub fn from_hotplug_batch(
    batch: &crate::platform::linux::hotplug::HotplugBatch,
    observed_at_ms: u64,
) -> SystemEvent {
    let mut event = SystemEvent::observed(
        SystemEventKind::DeviceChange,
        EventSource::Sysfs,
        observed_at_ms,
        Some("hotplug"),
        format!("{} sysfs entr(y/ies) changed", batch.len()),
    )
    .with_monotonic(batch.at_ms);
    if !batch.names.is_empty() {
        event = event.with_evidence(
            batch
                .names
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    event
}

/// Read the boot time from `/proc/stat` as a bounded, read-only event.
///
/// Returns `None` when the kernel does not expose `btime` or it is malformed.
pub fn collect_boot_event(now_ms: u64) -> Option<SystemEvent> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().find(|line| line.starts_with("btime "))?;
    let seconds: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    let at_ms = seconds.checked_mul(1_000)?;
    Some(
        SystemEvent::observed(
            SystemEventKind::Boot,
            EventSource::Proc,
            at_ms,
            Some("system"),
            "System boot time reported by /proc/stat btime",
        )
        .with_evidence(format!("btime={seconds}s"))
        .with_evidence(format!("collected_at_ms={now_ms}")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::{
        Attribute, ChangeCategory, ChangeCertainty, ChangeKind, ComponentKind, ConfigurationChange,
    };
    use crate::diagnosis::EvidenceInput;
    use crate::model::snapshot::Snapshot;
    use crate::profile::{PowerContext, ProfileKey, ProfileObservation, WorkloadContext};

    const MINUTE: u64 = 60_000;

    fn event(kind: SystemEventKind, at: u64, subject: &str) -> SystemEvent {
        SystemEvent::observed(kind, EventSource::Sysfs, at, Some(subject), "test event")
    }

    #[test]
    fn alignment_preserves_order_across_a_clock_rollback() {
        let events = vec![
            event(SystemEventKind::DeviceAdded, 100_000, "usb:1"),
            event(SystemEventKind::DeviceRemoved, 101_000, "usb:1"),
            // Wall clock moved back 10 seconds.
            event(SystemEventKind::DeviceAdded, 91_500, "usb:2"),
            event(SystemEventKind::DeviceRemoved, 92_000, "usb:2"),
        ];
        let report = align(&events, 100_000, CLOCK_TOLERANCE_MS);
        assert_eq!(report.clock_discontinuities, 1);
        assert_eq!(report.aligned.len(), 4);
        let clamped = report
            .aligned
            .iter()
            .find(|entry| {
                entry.event.subject.as_deref() == Some("usb:2")
                    && entry.event.kind == SystemEventKind::DeviceAdded
            })
            .unwrap();
        assert_eq!(clamped.confidence, AlignmentConfidence::Clamped);
        assert!(clamped.offset_ms > 0);
        // The effective timeline is monotonically non-decreasing.
        assert!(
            report
                .aligned
                .windows(2)
                .all(|pair| pair[0].effective_ms <= pair[1].effective_ms)
        );
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("discontinuity"))
        );
    }

    #[test]
    fn small_backward_jitter_within_tolerance_is_not_a_discontinuity() {
        let events = vec![
            event(SystemEventKind::ThermalEvent, 100_000, "thermal:0"),
            event(SystemEventKind::ThermalEvent, 99_500, "thermal:0"),
        ];
        let report = align(&events, 100_000, CLOCK_TOLERANCE_MS);
        assert_eq!(report.clock_discontinuities, 0);
        assert!(
            report
                .aligned
                .iter()
                .all(|entry| entry.confidence == AlignmentConfidence::Aligned)
        );
    }

    #[test]
    fn future_and_missing_timestamps_are_uncertain_not_dropped() {
        let events = vec![
            event(SystemEventKind::PowerSourceChange, 10_000, "ac"),
            event(SystemEventKind::StorageEvent, 500_000, "nvme0n1"),
            event(SystemEventKind::NetworkChange, 0, "eth0"),
        ];
        let report = align(&events, 10_000, CLOCK_TOLERANCE_MS);
        assert_eq!(report.aligned.len(), 3);
        assert_eq!(report.unaligned, 1);
        assert_eq!(report.uncertain, 2);
        let future = report
            .aligned
            .iter()
            .find(|entry| entry.event.kind == SystemEventKind::StorageEvent)
            .unwrap();
        assert_eq!(future.effective_ms, 10_000);
    }

    #[test]
    fn duplicate_events_are_removed_and_ids_are_deterministic() {
        let first = event(SystemEventKind::DriverChange, 1_000, "gpu");
        let second = event(SystemEventKind::DriverChange, 1_000, "gpu");
        assert_eq!(first.id, second.id);
        let report = align(&[first, second], 2_000, CLOCK_TOLERANCE_MS);
        assert_eq!(report.aligned.len(), 1);
        assert_eq!(report.duplicates, 1);
    }

    #[test]
    fn monotonic_contradiction_marks_the_event_uncertain() {
        let events = vec![
            event(SystemEventKind::Resume, 50_000, "system").with_monotonic(900_000),
            event(SystemEventKind::Suspend, 51_000, "system").with_monotonic(100_000),
        ];
        let report = align(&events, 60_000, CLOCK_TOLERANCE_MS);
        assert!(
            report
                .aligned
                .iter()
                .any(|entry| entry.confidence == AlignmentConfidence::Uncertain)
        );
    }

    fn profile_chain() -> Vec<BehavioralProfile> {
        let key = ProfileKey::new(
            "cpu:package:0",
            "cpu.temperature",
            "celsius",
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        );
        let mut profiles: Vec<BehavioralProfile> = Vec::new();
        for index in 0..4 {
            let base = if index == 0 { 50.0 } else { 60.0 };
            let observations: Vec<ProfileObservation> = (0..60)
                .map(|sample| {
                    ProfileObservation::new(
                        index as u64 * MINUTE + sample * 1_000,
                        Some(base + (sample % 5) as f64),
                    )
                })
                .collect();
            profiles.push(BehavioralProfile::build(
                key.clone(),
                &observations,
                profiles.last(),
            ));
        }
        profiles
    }

    #[test]
    fn timeline_merges_events_findings_profiles_and_configuration() {
        let profiles = profile_chain();
        let snapshot = Snapshot {
            sampled_at_ms: 4 * MINUTE,
            ..Default::default()
        };
        let findings =
            crate::diagnosis::evaluate(&EvidenceInput::new(&snapshot, &profiles)).findings;
        assert!(!findings.is_empty());
        let diff = ConfigurationDiff {
            from_observed_at_ms: 1_000,
            to_observed_at_ms: 2 * MINUTE,
            changes: vec![ConfigurationChange {
                component_id: "cpu:package:0".to_string(),
                component_kind: ComponentKind::CpuPackage,
                change: ChangeKind::AttributeChanged,
                category: ChangeCategory::DriverChange,
                attribute: Some("driver".to_string()),
                before: Some(Attribute::observed("old", "sysfs")),
                after: Some(Attribute::observed("new", "sysfs")),
                certainty: ChangeCertainty::Observed,
                explanation: "driver changed".to_string(),
            }],
            notes: Vec::new(),
        };
        let events = vec![
            event(SystemEventKind::Boot, 1_000, "system"),
            event(SystemEventKind::ThermalEvent, 3 * MINUTE, "cpu:package:0"),
        ];
        let benchmarks = vec![BenchmarkMarker {
            at_ms: 3 * MINUTE + 30_000,
            workload: "cpu_integer".to_string(),
            summary: "throughput 1000 ops/s".to_string(),
            result_id: Some(7),
        }];
        let mut input = TimelineInput::new(4 * MINUTE);
        input.events = &events;
        input.findings = &findings;
        input.profiles = &profiles;
        input.configuration = Some(&diff);
        input.benchmarks = &benchmarks;
        let timeline = build_timeline(&input);
        assert_eq!(timeline.count(TimelineKind::SystemEvent), 2);
        assert_eq!(
            timeline.count(TimelineKind::DiagnosticFinding),
            findings.len()
        );
        assert_eq!(
            timeline.count(TimelineKind::ProfileRevision),
            profiles.len()
        );
        assert_eq!(timeline.count(TimelineKind::ConfigurationChange), 1);
        assert_eq!(timeline.count(TimelineKind::BenchmarkMarker), 1);
        assert!(
            timeline
                .entries
                .windows(2)
                .all(|pair| pair[0].at_ms <= pair[1].at_ms)
        );
        assert!(timeline.count_certainty(TimelineCertainty::Derived) >= findings.len());
    }

    #[test]
    fn timeline_range_filter_and_bounds_are_explicit() {
        let events: Vec<SystemEvent> = (0..20)
            .map(|index| event(SystemEventKind::StorageEvent, index * 1_000, "nvme0n1"))
            .collect();
        let mut input = TimelineInput::new(30_000);
        input.events = &events;
        input.range = Some((5_000, 9_000));
        let timeline = build_timeline(&input);
        assert_eq!(timeline.entries.len(), 5);
        assert_eq!(timeline.range_start_ms, 5_000);
        assert_eq!(timeline.range_end_ms, 9_000);
    }

    #[test]
    fn existing_state_change_detectors_are_adapted() {
        use crate::model::devices::UsbDevice;
        use crate::model::snapshot::{BatterySample, NetInfo};

        // Battery / AC transition.
        let previous = vec![BatterySample {
            name: "BAT0".into(),
            status: "Discharging".into(),
            ac_online: Some(false),
            capacity_percent: Some(80.0),
            ..Default::default()
        }];
        let current = vec![BatterySample {
            name: "BAT0".into(),
            status: "Charging".into(),
            ac_online: Some(true),
            capacity_percent: Some(81.0),
            ..Default::default()
        }];
        let changes = crate::battery_state::diff_batteries(&previous, &current);
        assert!(!changes.is_empty());
        let adapted = SystemEvent::from_incident_event(&changes[0].to_incident_event(5_000));
        assert_eq!(adapted.kind, SystemEventKind::PowerSourceChange);
        assert_eq!(adapted.source, EventSource::PowerSupply);
        assert_eq!(adapted.at_ms, 5_000);
        assert!(!adapted.synthetic);

        // Network link-state change.
        let previous = vec![NetInfo {
            name: "eth0".into(),
            kind: "ethernet".into(),
            virtual_interface: false,
            operational_state: Some("up".into()),
            speed_mbps: Some(1000),
            mtu: Some(1500),
        }];
        let current = vec![NetInfo {
            operational_state: Some("down".into()),
            ..previous[0].clone()
        }];
        let changes = crate::network_state::diff_network_interfaces(&previous, &current);
        assert!(!changes.is_empty());
        let adapted = SystemEvent::from_incident_event(&changes[0].to_incident_event(6_000));
        assert_eq!(adapted.kind, SystemEventKind::NetworkChange);
        assert_eq!(adapted.source, EventSource::Sysfs);
        assert_eq!(adapted.at_ms, 6_000);

        // USB appearance.
        let usb = UsbDevice {
            topology: "1-1".into(),
            product: Some("Keyboard".into()),
            ..Default::default()
        };
        let changes = crate::usb_state::diff_usb_devices(&[], &[usb]);
        assert!(!changes.is_empty());
        let adapted = SystemEvent::from_incident_event(&changes[0].to_incident_event(7_000));
        assert_eq!(adapted.kind, SystemEventKind::DeviceChange);
        assert_eq!(adapted.source, EventSource::Sysfs);

        // Debounced hotplug batch (monotonic batch time, supplied wall time).
        let batch = crate::platform::linux::hotplug::HotplugBatch {
            names: vec!["0000:01:00.0".into()],
            at_ms: 1_234,
        };
        let adapted = from_hotplug_batch(&batch, 8_000);
        assert_eq!(adapted.kind, SystemEventKind::DeviceChange);
        assert_eq!(adapted.at_ms, 8_000);
        assert_eq!(adapted.monotonic_ms, Some(1_234));
        assert!(!adapted.evidence.is_empty());
        assert!(!adapted.synthetic);
    }

    #[test]
    fn boot_event_is_read_only_and_deterministic() {
        let Some(first) = collect_boot_event(1_000_000) else {
            // /proc/stat btime is always present on Linux, but do not fail a
            // restricted environment.
            return;
        };
        let second = collect_boot_event(1_000_000).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.kind, SystemEventKind::Boot);
        assert_eq!(first.source, EventSource::Proc);
        assert!(!first.synthetic);
        assert!(!first.id.is_empty());
    }
}
