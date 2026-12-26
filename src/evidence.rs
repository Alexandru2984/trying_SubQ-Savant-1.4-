//! Portable, versioned, offline evidence bundles.
//!
//! A bundle is a deterministic JSON document compressed with Zstandard. It is
//! pure data: importing one never executes commands or changes configuration.
//! Integrity is a SHA-256 digest over the canonical payload JSON; this detects
//! accidental corruption and tampering with the payload, but is not a
//! cryptographic signature or proof of origin.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::anomaly::AnomalyEvent;
use crate::incident::{Diagnosis, Incident, IncidentEvent, IncidentSeverity};
use crate::model::snapshot::{Inventory, Snapshot};

pub const EVIDENCE_FORMAT: &str = "hardwarescope.evidence-bundle";
pub const EVIDENCE_VERSION: u32 = 2;
pub const LEGACY_EVIDENCE_VERSION: u32 = 1;
pub const CANONICALIZATION: &str = "serde-json-struct-order-v1";
const SECTION_DOMAIN: &[u8] = b"hardwarescope.evidence.section.v2\0";
pub const MAX_COMPRESSED_BUNDLE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_DECOMPRESSED_BUNDLE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_SERIES: usize = 4096;
pub const MAX_POINTS_PER_SERIES: usize = 20_000;
pub const MAX_TIMELINE_EVENTS: usize = 10_000;
pub const MAX_INCIDENTS: usize = 1_000;
pub const MAX_ANOMALIES: usize = 10_000;
pub const MAX_DIAGNOSES: usize = 10_000;
pub const MAX_CAPABILITIES: usize = 512;
pub const MAX_LIMITATIONS: usize = 256;
pub const MAX_PROVENANCE_ENTRIES: usize = 1_024;
pub const MAX_FIRMWARE_OBSERVATIONS: usize = 4_096;
pub const MAX_FIRMWARE_IMPORTS: usize = 4_096;
pub const MAX_FIRMWARE_REVISIONS: usize = 4_096;
pub const MAX_FIRMWARE_DISCREPANCIES: usize = 1_024;
pub const MAX_BUNDLE_TEXT_CHARS: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum EvidenceError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("compression error: {0}")]
    Compression(String),
    #[error("unsupported evidence format {0}")]
    Format(String),
    #[error("unsupported evidence version {0}")]
    Version(u32),
    #[error("evidence bundle exceeds the {0}-byte limit")]
    TooLarge(usize),
    #[error("evidence integrity check failed")]
    Integrity,
    #[error("invalid evidence bundle: {0}")]
    Invalid(String),
}

/// Privacy controls applied before a bundle is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundlePrivacy {
    pub redact_paths: bool,
    pub redact_network_identifiers: bool,
    pub include_inventory: bool,
}

impl Default for BundlePrivacy {
    fn default() -> Self {
        Self {
            redact_paths: true,
            redact_network_identifiers: true,
            include_inventory: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacySummary {
    pub redacted: bool,
    pub dropped_sections: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleTimeRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub format: String,
    pub version: u32,
    pub created_at_ms: u64,
    pub app_version: String,
    pub schema_version: u32,
    pub time_range: Option<BundleTimeRange>,
    pub series_count: u64,
    pub point_count: u64,
    pub timeline_events: u64,
    pub incidents: u64,
    pub anomalies: u64,
    pub diagnoses: u64,
    pub payload_bytes: u64,
    pub payload_sha256: String,
    pub privacy: PrivacySummary,
    /// Canonicalization and per-section hashes were added in bundle version 2.
    #[serde(default)]
    pub canonicalization: String,
    #[serde(default)]
    pub section_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub manifest_sha256: String,
}

/// One timestamped value. `None` is an explicit gap, never zero.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EvidencePoint {
    pub at_ms: u64,
    pub value: Option<f64>,
}

/// Bounded metric series with provenance-friendly metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceSeries {
    pub metric_id: String,
    pub label: String,
    pub unit: String,
    pub aggregate_resolution_ms: Option<u32>,
    pub points: Vec<EvidencePoint>,
}

impl EvidenceSeries {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        let points = snapshot
            .sensors
            .iter()
            .map(|sensor| EvidencePoint {
                at_ms: sensor.timestamp_ms,
                value: sensor.value,
            })
            .collect();
        Self {
            metric_id: format!("snapshot.sensors.{}", snapshot.sampled_at_ms),
            label: "snapshot sensors".to_string(),
            unit: "mixed".to_string(),
            aggregate_resolution_ms: None,
            points,
        }
    }
}

/// Static sensor definition without a machine hostname or user path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensorDefinition {
    pub id: String,
    pub chip: String,
    pub label: String,
    pub category: String,
    pub unit: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryEvidence {
    pub cpu_model: Option<String>,
    pub architecture: String,
    pub physical_cores: u32,
    pub logical_processors: u32,
    pub total_memory_bytes: u64,
    pub gpu_names: Vec<String>,
    pub disk_models: Vec<String>,
    pub system_model: Option<String>,
    pub board_name: Option<String>,
    pub os_name: Option<String>,
    pub kernel: Option<String>,
}

impl InventoryEvidence {
    pub fn from_inventory(inventory: &Inventory) -> Self {
        Self {
            cpu_model: inventory.cpu.model_name.clone(),
            architecture: inventory.cpu.architecture.clone(),
            physical_cores: inventory.cpu.physical_cores,
            logical_processors: inventory.cpu.logical_processors,
            total_memory_bytes: inventory.total_memory_bytes,
            gpu_names: inventory.gpus.iter().map(|gpu| gpu.name.clone()).collect(),
            disk_models: inventory
                .disks
                .iter()
                .filter_map(|disk| disk.model.clone())
                .collect(),
            system_model: inventory.dmi.system_model.clone(),
            board_name: inventory.dmi.board_name.clone(),
            os_name: inventory.os.name.clone(),
            kernel: inventory.os.kernel.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Supported,
    TemporarilyUnavailable,
    Unsupported,
    PermissionRestricted,
    NotDetected,
    Stale,
    Estimated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorCapability {
    pub collector: String,
    pub state: CapabilityState,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleProvenance {
    pub source: String,
    pub at_ms: u64,
    pub replay: bool,
    pub synthetic: bool,
}

/// Correlation evidence in a portable form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorrelationEvidence {
    pub id: String,
    pub domains: Vec<String>,
    pub severity: IncidentSeverity,
    pub headline: String,
    pub evidence: Vec<(String, String)>,
    pub explanation: String,
    pub limitations: String,
}

/// The actual portable investigation payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EvidencePayload {
    pub inventory: Option<InventoryEvidence>,
    pub sensors: Vec<SensorDefinition>,
    pub series: Vec<EvidenceSeries>,
    pub timeline: Vec<IncidentEvent>,
    pub incidents: Vec<Incident>,
    pub anomalies: Vec<AnomalyEvent>,
    pub correlations: Vec<CorrelationEvidence>,
    pub diagnoses: Vec<Diagnosis>,
    pub capabilities: Vec<CollectorCapability>,
    pub limitations: Vec<String>,
    pub provenance: Vec<BundleProvenance>,
    /// Optional firmware/hardware identity metadata. Older bundles omit it.
    pub firmware: Option<FirmwareEvidence>,
    /// Optional explainable diagnostic evidence. Older bundles omit it.
    pub diagnostics: Option<DiagnosticEvidence>,
    /// Analyst hypotheses and their cross-domain evidence links.
    pub hypotheses: Vec<crate::hypothesis::Hypothesis>,
}

/// One firmware observation in a portable bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareEvidenceObservation {
    pub platform_identity: String,
    pub source: String,
    pub source_id: String,
    pub collected_at_ms: u64,
    pub firmware_vendor: Option<String>,
    pub firmware_version: Option<String>,
    pub firmware_revision: Option<String>,
    pub firmware_date: Option<String>,
    pub system_manufacturer: Option<String>,
    pub system_product: Option<String>,
    pub board_manufacturer: Option<String>,
    pub board_product: Option<String>,
    pub board_version: Option<String>,
    pub architecture: Option<String>,
    pub document_sha256: Option<String>,
}

impl From<&crate::firmware::FirmwareObservation> for FirmwareEvidenceObservation {
    fn from(observation: &crate::firmware::FirmwareObservation) -> Self {
        Self {
            platform_identity: observation.platform_identity.clone(),
            source: observation.source.as_str().to_string(),
            source_id: observation.source_id.clone(),
            collected_at_ms: observation.collected_at_ms,
            firmware_vendor: observation.firmware_vendor.clone(),
            firmware_version: observation.firmware_version.clone(),
            firmware_revision: observation.firmware_revision.clone(),
            firmware_date: observation.firmware_date.clone(),
            system_manufacturer: observation.system_manufacturer.clone(),
            system_product: observation.system_product.clone(),
            board_manufacturer: observation.board_manufacturer.clone(),
            board_product: observation.board_product.clone(),
            board_version: observation.board_version.clone(),
            architecture: observation.architecture.clone(),
            document_sha256: observation.document_sha256.clone(),
        }
    }
}

/// One imported FirmwareScope document reference. Raw payload is not
/// included: the bundle is metadata-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareEvidenceImport {
    pub imported_at_ms: u64,
    pub source_name: String,
    pub source_version: String,
    pub document_id: String,
    pub document_type: String,
    pub observation_domain: String,
    pub contract_version: u32,
    pub contract_minor: u32,
    pub document_sha256: String,
    pub platform_identity: String,
    pub firmware_vendor: Option<String>,
    pub firmware_version: Option<String>,
    pub firmware_revision: Option<String>,
}

impl From<&crate::firmware::ImportedFirmwareDocument> for FirmwareEvidenceImport {
    fn from(document: &crate::firmware::ImportedFirmwareDocument) -> Self {
        Self {
            imported_at_ms: document.imported_at_ms,
            source_name: document.source_name.clone(),
            source_version: document.source_version.clone(),
            document_id: document.document_id.clone(),
            document_type: document.document_type.clone(),
            observation_domain: document.observation_domain.clone(),
            contract_version: document.contract_version,
            contract_minor: document.contract_minor,
            document_sha256: document.document_sha256.clone(),
            platform_identity: document.platform_identity.clone(),
            firmware_vendor: document.firmware_vendor.clone(),
            firmware_version: document.firmware_version.clone(),
            firmware_revision: document.firmware_revision.clone(),
        }
    }
}

/// Maximum diagnostic findings kept in one evidence bundle.
pub const MAX_DIAGNOSTIC_FINDINGS: usize = 64;
/// Maximum diagnostic abstentions kept in one evidence bundle.
pub const MAX_DIAGNOSTIC_ABSTENTIONS: usize = 64;

/// One explainable diagnostic finding in portable form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticFindingEvidence {
    pub rule_id: String,
    pub rule_version: u32,
    pub component: String,
    pub interval_start_ms: u64,
    pub interval_end_ms: u64,
    pub category: String,
    pub severity: String,
    pub candidate_summary: String,
    pub confidence: String,
    pub supporting: Vec<String>,
    pub contradicting: Vec<String>,
    pub missing: Vec<String>,
    pub limitations: Vec<String>,
}

/// One explicit abstention in portable form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticAbstentionEvidence {
    pub rule_id: String,
    pub rationale: String,
    pub missing: Vec<String>,
}

/// Synthetic evaluation summary. It is never real-hardware validation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticEvaluationEvidence {
    pub dataset_version: u32,
    pub engine_version: u32,
    pub scenarios: usize,
    pub true_positives: usize,
    pub false_positives: usize,
    pub true_negatives: usize,
    pub false_negatives: usize,
    pub abstentions: usize,
    pub precision: f64,
    pub recall: f64,
    pub mean_detection_latency_ms: Option<u64>,
    pub max_detection_latency_ms: Option<u64>,
}

impl DiagnosticEvaluationEvidence {
    pub fn from_report(report: &crate::evaluation::EvaluationReport) -> Self {
        Self {
            dataset_version: report.dataset_version,
            engine_version: report.engine_version,
            scenarios: report.scenarios,
            true_positives: report.true_positives,
            false_positives: report.false_positives,
            true_negatives: report.true_negatives,
            false_negatives: report.false_negatives,
            abstentions: report.abstentions,
            precision: report.precision,
            recall: report.recall,
            mean_detection_latency_ms: report.mean_detection_latency_ms,
            max_detection_latency_ms: report.max_detection_latency_ms,
        }
    }
}

/// Optional diagnostic section of an evidence bundle.
///
/// Metadata and summaries only: no raw telemetry, command lines or secrets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiagnosticEvidence {
    pub engine_version: u32,
    pub findings: Vec<DiagnosticFindingEvidence>,
    pub abstentions: Vec<DiagnosticAbstentionEvidence>,
    pub evaluation: Option<DiagnosticEvaluationEvidence>,
    /// Optional energy-domain summary. Older bundles omit it.
    pub energy: Option<crate::energy_profile::EnergyProfileSet>,
    pub limitations: Vec<String>,
}

impl DiagnosticEvidence {
    pub fn from_report(report: &crate::diagnosis::DiagnosticReport) -> Self {
        let findings = report
            .findings
            .iter()
            .take(MAX_DIAGNOSTIC_FINDINGS)
            .map(|finding| DiagnosticFindingEvidence {
                rule_id: finding.rule_id.clone(),
                rule_version: finding.rule_version,
                component: finding.component.clone(),
                interval_start_ms: finding.interval_start_ms,
                interval_end_ms: finding.interval_end_ms,
                category: finding.category.slug().to_string(),
                severity: format!("{:?}", finding.severity).to_ascii_lowercase(),
                candidate_summary: finding.candidate.summary.clone(),
                confidence: finding.confidence.level.slug().to_string(),
                supporting: finding
                    .supporting
                    .iter()
                    .take(16)
                    .map(|item| format!("{} ({})", item.reference, item.note))
                    .collect(),
                contradicting: finding
                    .contradicting
                    .iter()
                    .take(16)
                    .map(|item| format!("{} ({})", item.reference, item.note))
                    .collect(),
                missing: finding
                    .missing
                    .iter()
                    .take(16)
                    .map(|item| format!("{} ({})", item.reference, item.note))
                    .collect(),
                limitations: finding.limitations.iter().take(8).cloned().collect(),
            })
            .collect();
        let abstentions = report
            .abstentions
            .iter()
            .take(MAX_DIAGNOSTIC_ABSTENTIONS)
            .map(|abstention| DiagnosticAbstentionEvidence {
                rule_id: abstention.rule_id.clone(),
                rationale: abstention.rationale.clone(),
                missing: abstention
                    .missing
                    .iter()
                    .take(16)
                    .map(|item| format!("{} ({})", item.reference, item.note))
                    .collect(),
            })
            .collect();
        Self {
            engine_version: report.engine_version,
            findings,
            abstentions,
            evaluation: None,
            energy: None,
            limitations: vec![
                "A statistical finding is not a confirmed hardware failure".to_string(),
            ],
        }
    }

    pub fn with_evaluation(mut self, report: &crate::evaluation::EvaluationReport) -> Self {
        self.evaluation = Some(DiagnosticEvaluationEvidence::from_report(report));
        self
    }

    /// Attach a bounded energy-domain summary.
    pub fn with_energy(mut self, profiles: &crate::energy_profile::EnergyProfileSet) -> Self {
        self.energy = Some(profiles.clone());
        self
    }

    /// Bounded structural validation of an untrusted bundle section.
    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self.findings.len() > MAX_DIAGNOSTIC_FINDINGS {
            return Err(EvidenceError::Invalid(
                "too many diagnostic findings".into(),
            ));
        }
        if self.abstentions.len() > MAX_DIAGNOSTIC_ABSTENTIONS {
            return Err(EvidenceError::Invalid(
                "too many diagnostic abstentions".into(),
            ));
        }
        for finding in &self.findings {
            for text in [
                &finding.rule_id,
                &finding.component,
                &finding.candidate_summary,
            ] {
                validate_text("diagnostic finding", text)?;
            }
            for text in finding
                .supporting
                .iter()
                .chain(&finding.contradicting)
                .chain(&finding.missing)
                .chain(&finding.limitations)
            {
                validate_text("diagnostic evidence", text)?;
            }
        }
        for abstention in &self.abstentions {
            validate_text("diagnostic rule", &abstention.rule_id)?;
            validate_text("diagnostic rationale", &abstention.rationale)?;
            for text in &abstention.missing {
                validate_text("diagnostic missing evidence", text)?;
            }
        }
        if let Some(evaluation) = &self.evaluation {
            if !(0.0..=1.0).contains(&evaluation.precision)
                || !(0.0..=1.0).contains(&evaluation.recall)
            {
                return Err(EvidenceError::Invalid(
                    "diagnostic evaluation metrics must be in 0..=1".into(),
                ));
            }
            if evaluation.true_positives + evaluation.false_positives > evaluation.scenarios
                || evaluation.true_positives + evaluation.false_negatives > evaluation.scenarios
            {
                return Err(EvidenceError::Invalid(
                    "diagnostic evaluation counts exceed the scenario count".into(),
                ));
            }
        }
        for limitation in &self.limitations {
            validate_text("diagnostic limitation", limitation)?;
        }
        if let Some(energy) = &self.energy {
            validate_energy(energy)?;
        }
        Ok(())
    }
}

/// Firmware-aware metadata section of an evidence bundle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FirmwareEvidence {
    pub observations: Vec<FirmwareEvidenceObservation>,
    pub imports: Vec<FirmwareEvidenceImport>,
    pub revisions: Vec<crate::firmware::FirmwareRevision>,
    pub discrepancies: Vec<crate::firmware::DiscrepancyRow>,
    pub limitations: Vec<String>,
}

impl FirmwareEvidence {
    pub fn new(
        observations: &[crate::firmware::FirmwareObservation],
        imports: &[crate::firmware::ImportedFirmwareDocument],
        revisions: Vec<crate::firmware::FirmwareRevision>,
        discrepancies: Vec<crate::firmware::DiscrepancyRow>,
    ) -> Self {
        Self {
            observations: observations.iter().map(Into::into).collect(),
            imports: imports.iter().map(Into::into).collect(),
            revisions,
            discrepancies,
            limitations: vec![
                "Imported metadata is attributed to its source domain; it is not a local physical measurement."
                    .into(),
                "Integrity hashes are not authentication and do not establish factual accuracy."
                    .into(),
            ],
        }
    }

    fn validate(&self) -> Result<(), EvidenceError> {
        if self.observations.len() > MAX_FIRMWARE_OBSERVATIONS {
            return Err(EvidenceError::Invalid(
                "too many firmware observations".into(),
            ));
        }
        if self.imports.len() > MAX_FIRMWARE_IMPORTS {
            return Err(EvidenceError::Invalid("too many firmware imports".into()));
        }
        if self.revisions.len() > MAX_FIRMWARE_REVISIONS {
            return Err(EvidenceError::Invalid("too many firmware revisions".into()));
        }
        if self.discrepancies.len() > MAX_FIRMWARE_DISCREPANCIES {
            return Err(EvidenceError::Invalid(
                "too many firmware discrepancies".into(),
            ));
        }
        for observation in &self.observations {
            for text in [
                Some(&observation.platform_identity),
                Some(&observation.source),
                Some(&observation.source_id),
                observation.firmware_vendor.as_ref(),
                observation.firmware_version.as_ref(),
                observation.firmware_revision.as_ref(),
                observation.system_manufacturer.as_ref(),
                observation.system_product.as_ref(),
                observation.board_manufacturer.as_ref(),
                observation.board_product.as_ref(),
                observation.board_version.as_ref(),
                observation.architecture.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                validate_text("firmware observation", text)?;
            }
        }
        for document in &self.imports {
            for text in [
                Some(&document.source_name),
                Some(&document.source_version),
                Some(&document.document_id),
                Some(&document.document_type),
                Some(&document.observation_domain),
                Some(&document.platform_identity),
                document.firmware_vendor.as_ref(),
                document.firmware_version.as_ref(),
                document.firmware_revision.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                validate_text("firmware import", text)?;
            }
            if document.document_sha256.len() != 64
                || !document
                    .document_sha256
                    .chars()
                    .all(|c| c.is_ascii_hexdigit())
            {
                return Err(EvidenceError::Invalid(
                    "firmware import digest is invalid".into(),
                ));
            }
        }
        for revision in &self.revisions {
            validate_text("firmware revision", &revision.platform_identity)?;
            validate_text("firmware revision", &revision.revision_label)?;
            if let Some(previous) = &revision.previous_revision {
                validate_text("firmware revision", previous)?;
            }
        }
        for row in &self.discrepancies {
            validate_text("firmware discrepancy", &row.field)?;
            validate_text("firmware discrepancy", &row.explanation)?;
            for value in [&row.local, &row.imported].into_iter().flatten() {
                validate_text("firmware discrepancy", value)?;
            }
        }
        for limitation in &self.limitations {
            validate_text("firmware limitation", limitation)?;
        }
        Ok(())
    }
}

impl EvidencePayload {
    pub fn from_snapshot(snapshot: &Snapshot, inventory: Option<&Inventory>) -> Self {
        Self {
            inventory: inventory.map(InventoryEvidence::from_inventory),
            sensors: snapshot
                .sensors
                .iter()
                .map(|sensor| SensorDefinition {
                    id: sensor.id.clone(),
                    chip: sensor.chip.clone(),
                    label: sensor.label.clone(),
                    category: format!("{:?}", sensor.category),
                    unit: sensor.unit.symbol().to_string(),
                    source: sensor.source.clone(),
                })
                .collect(),
            series: vec![EvidenceSeries::from_snapshot(snapshot)],
            ..Self::default()
        }
    }

    /// Earliest and latest timestamp present in any section.
    pub fn time_range(&self) -> Option<BundleTimeRange> {
        let mut start: Option<u64> = None;
        let mut end: Option<u64> = None;
        let mut include = |at: u64| {
            start = Some(start.map_or(at, |value| value.min(at)));
            end = Some(end.map_or(at, |value| value.max(at)));
        };
        for series in &self.series {
            for point in &series.points {
                include(point.at_ms);
            }
        }
        for event in &self.timeline {
            include(event.at_ms);
            include(event.last_seen_ms);
        }
        for incident in &self.incidents {
            include(incident.started_at_ms);
            include(incident.updated_at_ms);
        }
        for anomaly in &self.anomalies {
            include(anomaly.detected_at_ms);
        }
        for provenance in &self.provenance {
            include(provenance.at_ms);
        }
        if let Some(firmware) = &self.firmware {
            for observation in &firmware.observations {
                include(observation.collected_at_ms);
            }
            for document in &firmware.imports {
                include(document.imported_at_ms);
            }
            for revision in &firmware.revisions {
                include(revision.first_observed_ms);
                include(revision.last_observed_ms);
            }
        }
        if let Some(diagnostics) = &self.diagnostics {
            for finding in &diagnostics.findings {
                include(finding.interval_start_ms);
                include(finding.interval_end_ms);
            }
        }
        for hypothesis in &self.hypotheses {
            include(hypothesis.created_at_ms);
            include(hypothesis.updated_at_ms);
            for link in &hypothesis.links {
                if let Some(at) = link.at_ms {
                    include(at);
                }
            }
        }
        start
            .zip(end)
            .map(|(start_ms, end_ms)| BundleTimeRange { start_ms, end_ms })
    }

    fn sanitize(&mut self, privacy: BundlePrivacy) {
        if !privacy.include_inventory {
            self.inventory = None;
        }
        let redact = |text: &mut String| {
            *text = sanitize_text(text, privacy);
        };
        if let Some(inventory) = &mut self.inventory {
            for text in [
                &mut inventory.cpu_model,
                &mut inventory.system_model,
                &mut inventory.board_name,
                &mut inventory.os_name,
                &mut inventory.kernel,
            ]
            .into_iter()
            .flatten()
            {
                redact(text);
            }
            for text in inventory
                .gpu_names
                .iter_mut()
                .chain(inventory.disk_models.iter_mut())
            {
                redact(text);
            }
        }
        for sensor in &mut self.sensors {
            redact(&mut sensor.label);
            redact(&mut sensor.source);
        }
        for series in &mut self.series {
            redact(&mut series.label);
        }
        for event in &mut self.timeline {
            sanitize_event(event, privacy);
        }
        for incident in &mut self.incidents {
            redact(&mut incident.summary);
            for event in &mut incident.events {
                sanitize_event(event, privacy);
            }
            for diagnosis in &mut incident.diagnoses {
                sanitize_diagnosis(diagnosis, privacy);
            }
        }
        for correlation in &mut self.correlations {
            redact(&mut correlation.headline);
            redact(&mut correlation.explanation);
            redact(&mut correlation.limitations);
            for (_, value) in &mut correlation.evidence {
                redact(value);
            }
        }
        for diagnosis in &mut self.diagnoses {
            sanitize_diagnosis(diagnosis, privacy);
        }
        for capability in &mut self.capabilities {
            redact(&mut capability.detail);
        }
        for limitation in &mut self.limitations {
            redact(limitation);
        }
        for provenance in &mut self.provenance {
            redact(&mut provenance.source);
        }
        if let Some(firmware) = &mut self.firmware {
            for observation in &mut firmware.observations {
                for text in [
                    Some(&mut observation.platform_identity),
                    Some(&mut observation.source_id),
                    observation.firmware_vendor.as_mut(),
                    observation.firmware_version.as_mut(),
                    observation.firmware_revision.as_mut(),
                    observation.system_manufacturer.as_mut(),
                    observation.system_product.as_mut(),
                    observation.board_manufacturer.as_mut(),
                    observation.board_product.as_mut(),
                ]
                .into_iter()
                .flatten()
                {
                    redact(text);
                }
            }
            for document in &mut firmware.imports {
                for text in [
                    Some(&mut document.document_id),
                    Some(&mut document.platform_identity),
                    document.firmware_vendor.as_mut(),
                    document.firmware_version.as_mut(),
                    document.firmware_revision.as_mut(),
                ]
                .into_iter()
                .flatten()
                {
                    redact(text);
                }
            }
            for limitation in &mut firmware.limitations {
                redact(limitation);
            }
        }
        for hypothesis in &mut self.hypotheses {
            redact(&mut hypothesis.title);
            redact(&mut hypothesis.statement);
            redact(&mut hypothesis.notes);
            for link in &mut hypothesis.links {
                redact(&mut link.label);
                redact(&mut link.note);
            }
        }
        if let Some(diagnostics) = &mut self.diagnostics {
            for finding in &mut diagnostics.findings {
                redact(&mut finding.component);
                redact(&mut finding.candidate_summary);
                for text in finding
                    .supporting
                    .iter_mut()
                    .chain(&mut finding.contradicting)
                    .chain(&mut finding.missing)
                    .chain(&mut finding.limitations)
                {
                    redact(text);
                }
            }
            for abstention in &mut diagnostics.abstentions {
                redact(&mut abstention.rationale);
                for text in &mut abstention.missing {
                    redact(text);
                }
            }
            for limitation in &mut diagnostics.limitations {
                redact(limitation);
            }
        }
    }

    fn validate(&self) -> Result<(), EvidenceError> {
        if let Some(diagnostics) = &self.diagnostics {
            diagnostics.validate()?;
        }
        if self.series.len() > MAX_SERIES {
            return Err(EvidenceError::Invalid("too many series".to_string()));
        }
        let mut series_keys = HashSet::new();
        let mut point_count = 0_u64;
        for series in &self.series {
            validate_text("series metric", &series.metric_id)?;
            validate_text("series label", &series.label)?;
            validate_text("series unit", &series.unit)?;
            if series.points.len() > MAX_POINTS_PER_SERIES {
                return Err(EvidenceError::Invalid(format!(
                    "series {} has too many points",
                    series.metric_id
                )));
            }
            if !series_keys.insert((series.metric_id.clone(), series.aggregate_resolution_ms)) {
                return Err(EvidenceError::Invalid(format!(
                    "duplicate series {}",
                    series.metric_id
                )));
            }
            let mut previous = None;
            for point in &series.points {
                if previous.is_some_and(|value| point.at_ms <= value) {
                    return Err(EvidenceError::Invalid(format!(
                        "series {} timestamps are not strictly increasing",
                        series.metric_id
                    )));
                }
                if point.value.is_some_and(|value| !value.is_finite()) {
                    return Err(EvidenceError::Invalid(format!(
                        "series {} contains a non-finite value",
                        series.metric_id
                    )));
                }
                previous = Some(point.at_ms);
                point_count = point_count.saturating_add(1);
            }
        }
        if self.timeline.len() > MAX_TIMELINE_EVENTS {
            return Err(EvidenceError::Invalid(
                "too many timeline events".to_string(),
            ));
        }
        let mut event_ids = HashSet::new();
        for event in &self.timeline {
            validate_event(event, &mut event_ids)?;
        }
        if self.incidents.len() > MAX_INCIDENTS {
            return Err(EvidenceError::Invalid("too many incidents".to_string()));
        }
        let mut incident_ids = HashSet::new();
        let mut evidence_ids: HashSet<String> = self
            .timeline
            .iter()
            .flat_map(|event| event.evidence.iter().map(|evidence| evidence.id.clone()))
            .collect();
        for incident in &self.incidents {
            validate_text("incident id", &incident.id)?;
            if !incident_ids.insert(incident.id.clone()) {
                return Err(EvidenceError::Invalid(format!(
                    "duplicate incident {}",
                    incident.id
                )));
            }
            if incident.events.len() > crate::incident::MAX_EVENTS_PER_INCIDENT {
                return Err(EvidenceError::Invalid(format!(
                    "incident {} has too many events",
                    incident.id
                )));
            }
            for event in &incident.events {
                validate_event(event, &mut event_ids)?;
                evidence_ids.extend(event.evidence.iter().map(|evidence| evidence.id.clone()));
            }
            for diagnosis in &incident.diagnoses {
                validate_diagnosis(diagnosis, &evidence_ids)?;
            }
        }
        if self.anomalies.len() > MAX_ANOMALIES {
            return Err(EvidenceError::Invalid("too many anomalies".to_string()));
        }
        let mut anomaly_ids = HashSet::new();
        for anomaly in &self.anomalies {
            validate_text("anomaly id", &anomaly.id)?;
            validate_text("anomaly metric", &anomaly.metric)?;
            if !anomaly_ids.insert(anomaly.id.clone()) {
                return Err(EvidenceError::Invalid(format!(
                    "duplicate anomaly {}",
                    anomaly.id
                )));
            }
        }
        if self.diagnoses.len() > MAX_DIAGNOSES {
            return Err(EvidenceError::Invalid("too many diagnoses".to_string()));
        }
        let mut diagnosis_ids = HashSet::new();
        for diagnosis in &self.diagnoses {
            if !diagnosis_ids.insert(diagnosis.id.clone()) {
                return Err(EvidenceError::Invalid(format!(
                    "duplicate diagnosis {}",
                    diagnosis.id
                )));
            }
            validate_diagnosis(diagnosis, &evidence_ids)?;
        }
        if self.capabilities.len() > MAX_CAPABILITIES {
            return Err(EvidenceError::Invalid("too many capabilities".to_string()));
        }
        for capability in &self.capabilities {
            validate_text("capability collector", &capability.collector)?;
            validate_text("capability detail", &capability.detail)?;
        }
        if self.limitations.len() > MAX_LIMITATIONS {
            return Err(EvidenceError::Invalid("too many limitations".to_string()));
        }
        for limitation in &self.limitations {
            validate_text("limitation", limitation)?;
        }
        if let Some(firmware) = &self.firmware {
            firmware.validate()?;
        }
        if self.hypotheses.len() > 1_000 {
            return Err(EvidenceError::Invalid("too many hypotheses".into()));
        }
        for hypothesis in &self.hypotheses {
            hypothesis
                .validate()
                .map_err(|error| EvidenceError::Invalid(error.to_string()))?;
        }
        if self.provenance.len() > MAX_PROVENANCE_ENTRIES {
            return Err(EvidenceError::Invalid(
                "too many provenance entries".to_string(),
            ));
        }
        if let Some(range) = self.time_range()
            && range.start_ms > range.end_ms
        {
            return Err(EvidenceError::Invalid("invalid time range".to_string()));
        }
        Ok(())
    }
}

fn sanitize_event(event: &mut IncidentEvent, privacy: BundlePrivacy) {
    event.summary = sanitize_text(&event.summary, privacy);
    for evidence in &mut event.evidence {
        evidence.text = sanitize_text(&evidence.text, privacy);
        evidence.source = sanitize_text(&evidence.source, privacy);
    }
}

fn sanitize_diagnosis(diagnosis: &mut Diagnosis, privacy: BundlePrivacy) {
    for text in diagnosis
        .missing_measurements
        .iter_mut()
        .chain(diagnosis.alternative_explanations.iter_mut())
        .chain(diagnosis.verification_steps.iter_mut())
    {
        *text = sanitize_text(text, privacy);
    }
}

fn sanitize_text(text: &str, privacy: BundlePrivacy) -> String {
    let mut value = text.to_string();
    if privacy.redact_paths {
        value = crate::report::redact_path(&value);
    }
    if privacy.redact_network_identifiers {
        value = crate::report::redact_identifiers(&value);
    }
    value
}

fn energy_domain_text(profile: &crate::energy_profile::EnergyDomainProfile) -> String {
    use crate::model::Unit;
    let value = |unit: Unit, value: Option<f64>| {
        value.map_or_else(|| "unavailable".to_string(), |value| unit.format(value))
    };
    format!(
        "{} · mean {} · peak {} · energy {} · coverage {}",
        profile.domain.slug(),
        value(Unit::Watts, profile.average_power_watts),
        value(Unit::Watts, profile.peak_power_watts),
        value(Unit::Joules, profile.integrated_energy_joules),
        Unit::Percent.format(profile.coverage_percent)
    )
}

fn validate_energy(energy: &crate::energy_profile::EnergyProfileSet) -> Result<(), EvidenceError> {
    if energy.domains.len() > 64 {
        return Err(EvidenceError::Invalid(
            "too many energy domains in the diagnostic section".into(),
        ));
    }
    for domain in &energy.domains {
        for text in domain
            .domain
            .identity
            .iter()
            .chain(&domain.sources)
            .chain(&domain.limitations)
        {
            validate_text("energy domain", text)?;
        }
    }
    for note in &energy.notes {
        validate_text("energy note", note)?;
    }
    Ok(())
}

fn validate_text(field: &str, text: &str) -> Result<(), EvidenceError> {
    if text.chars().count() > MAX_BUNDLE_TEXT_CHARS {
        return Err(EvidenceError::Invalid(format!(
            "{field} exceeds {MAX_BUNDLE_TEXT_CHARS} characters"
        )));
    }
    if text
        .chars()
        .any(|character| character.is_control() && character != '\n' && character != '\t')
    {
        return Err(EvidenceError::Invalid(format!(
            "{field} contains control characters"
        )));
    }
    Ok(())
}

fn validate_event(
    event: &IncidentEvent,
    event_ids: &mut HashSet<String>,
) -> Result<(), EvidenceError> {
    validate_text("event id", &event.id)?;
    validate_text("event title", &event.title_key)?;
    validate_text("event summary", &event.summary)?;
    if event.evidence.len() > crate::incident::MAX_EVIDENCE_PER_EVENT {
        return Err(EvidenceError::Invalid(format!(
            "event {} has too much evidence",
            event.id
        )));
    }
    if !event_ids.insert(event.id.clone()) {
        return Err(EvidenceError::Invalid(format!(
            "duplicate event {}",
            event.id
        )));
    }
    for evidence in &event.evidence {
        validate_text("evidence id", &evidence.id)?;
        validate_text("evidence text", &evidence.text)?;
        validate_text("evidence source", &evidence.source)?;
    }
    Ok(())
}

fn validate_diagnosis(
    diagnosis: &Diagnosis,
    evidence_ids: &HashSet<String>,
) -> Result<(), EvidenceError> {
    validate_text("diagnosis id", &diagnosis.id)?;
    validate_text("diagnosis title", &diagnosis.title_key)?;
    for reference in &diagnosis.supporting_evidence {
        if reference.starts_with("evidence:") && !evidence_ids.contains(reference) {
            return Err(EvidenceError::Invalid(format!(
                "diagnosis {} references missing evidence {reference}",
                diagnosis.id
            )));
        }
    }
    Ok(())
}

/// Domain separation for evidence signatures. This is deliberately different
/// from the remote-benchmark authorization domain; the two key uses are never
/// mixed automatically.
const SIGNATURE_DOMAIN: &[u8] = b"hardwarescope.evidence.signature.v1\0";

/// Optional detached-style Ed25519 signature over the manifest digest.
///
/// A signature proves possession of a private key and that the signed manifest
/// digest was not altered. It does **not** prove observation accuracy,
/// completeness or factual correctness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleSignature {
    pub algorithm: String,
    /// Hex-encoded Ed25519 public key.
    pub public_key: String,
    /// Hex-encoded Ed25519 signature.
    pub signature: String,
    /// The manifest digest that was signed.
    pub signed_manifest_sha256: String,
    pub signed_at_ms: u64,
}

/// Result of checking a bundle signature against an explicitly trusted key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureState {
    /// No signature is present.
    Absent,
    /// A signature is present but does not verify.
    Invalid,
    /// The signature verifies, but not against the supplied trusted key.
    ValidUntrusted,
    /// The signature verifies against the supplied trusted key.
    ValidTrusted,
}

impl SignatureState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Invalid => "invalid",
            Self::ValidUntrusted => "valid_untrusted",
            Self::ValidTrusted => "valid_trusted",
        }
    }
}

/// Detailed verification result, keeping identity and trust separate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureVerification {
    pub state: SignatureState,
    /// SHA-256 fingerprint of the embedded signer key, if parseable.
    pub signer_fingerprint: Option<String>,
    /// SHA-256 fingerprint of the explicitly trusted key.
    pub trusted_fingerprint: Option<String>,
    pub signed_manifest_sha256: Option<String>,
    pub detail: String,
}

/// A complete bundle: manifest plus payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceBundle {
    pub manifest: BundleManifest,
    pub payload: EvidencePayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<BundleSignature>,
}

#[derive(Serialize)]
struct Envelope<'a> {
    manifest: &'a BundleManifest,
    payload: &'a EvidencePayload,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature: Option<&'a BundleSignature>,
}

impl EvidenceBundle {
    pub fn new(
        payload: EvidencePayload,
        created_at_ms: u64,
        app_version: impl Into<String>,
        privacy: BundlePrivacy,
    ) -> Result<Self, EvidenceError> {
        let mut payload = payload;
        payload.sanitize(privacy);
        payload.validate()?;
        let payload_json = serde_json::to_vec(&payload)?;
        if payload_json.len() > MAX_DECOMPRESSED_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(MAX_DECOMPRESSED_BUNDLE_BYTES));
        }
        let time_range = payload.time_range();
        let app_version = crate::incident::bounded_text(app_version.into());
        let mut manifest = BundleManifest {
            format: EVIDENCE_FORMAT.to_string(),
            version: EVIDENCE_VERSION,
            created_at_ms,
            app_version,
            schema_version: crate::storage::SCHEMA_VERSION,
            time_range,
            series_count: payload.series.len() as u64,
            point_count: payload
                .series
                .iter()
                .map(|series| series.points.len() as u64)
                .sum(),
            timeline_events: payload.timeline.len() as u64,
            incidents: payload.incidents.len() as u64,
            anomalies: payload.anomalies.len() as u64,
            diagnoses: payload.diagnoses.len() as u64,
            payload_bytes: payload_json.len() as u64,
            payload_sha256: sha256_hex(&payload_json),
            privacy: PrivacySummary {
                redacted: privacy.redact_paths || privacy.redact_network_identifiers,
                dropped_sections: if privacy.include_inventory {
                    Vec::new()
                } else {
                    vec!["inventory".to_string()]
                },
            },
            canonicalization: CANONICALIZATION.to_string(),
            section_hashes: section_hashes(&payload)?,
            manifest_sha256: String::new(),
        };
        manifest.manifest_sha256 = manifest_hash(&manifest)?;
        let bundle = Self {
            manifest,
            payload,
            signature: None,
        };
        bundle.validate()?;
        Ok(bundle)
    }

    /// Canonical integrity check over the payload.
    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self.manifest.format != EVIDENCE_FORMAT {
            return Err(EvidenceError::Format(self.manifest.format.clone()));
        }
        if !(LEGACY_EVIDENCE_VERSION..=EVIDENCE_VERSION).contains(&self.manifest.version) {
            return Err(EvidenceError::Version(self.manifest.version));
        }
        if self.manifest.app_version.chars().count() > 128 {
            return Err(EvidenceError::Invalid(
                "app version is too long".to_string(),
            ));
        }
        if self.manifest.payload_sha256.len() != 64
            || !self
                .manifest
                .payload_sha256
                .chars()
                .all(|character| character.is_ascii_hexdigit())
        {
            return Err(EvidenceError::Integrity);
        }
        self.payload.validate()?;
        let payload_json = serde_json::to_vec(&self.payload)?;
        if payload_json.len() > MAX_DECOMPRESSED_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(MAX_DECOMPRESSED_BUNDLE_BYTES));
        }
        if payload_json.len() as u64 != self.manifest.payload_bytes {
            return Err(EvidenceError::Integrity);
        }
        if sha256_hex(&payload_json) != self.manifest.payload_sha256 {
            return Err(EvidenceError::Integrity);
        }
        if self.manifest.series_count != self.payload.series.len() as u64
            || self.manifest.timeline_events != self.payload.timeline.len() as u64
            || self.manifest.incidents != self.payload.incidents.len() as u64
            || self.manifest.anomalies != self.payload.anomalies.len() as u64
            || self.manifest.diagnoses != self.payload.diagnoses.len() as u64
        {
            return Err(EvidenceError::Integrity);
        }
        let actual_range = self.payload.time_range();
        if actual_range != self.manifest.time_range {
            return Err(EvidenceError::Integrity);
        }
        if self.manifest.version >= 2 {
            if self.manifest.canonicalization != CANONICALIZATION {
                return Err(EvidenceError::Invalid(
                    "unknown evidence canonicalization".to_string(),
                ));
            }
            if self.manifest.section_hashes != section_hashes(&self.payload)? {
                return Err(EvidenceError::Integrity);
            }
            if self.manifest.manifest_sha256.len() != 64
                || !self
                    .manifest
                    .manifest_sha256
                    .chars()
                    .all(|character| character.is_ascii_hexdigit())
                || manifest_hash(&self.manifest)? != self.manifest.manifest_sha256
            {
                return Err(EvidenceError::Integrity);
            }
        }
        if let Some(signature) = &self.signature
            && (signature.algorithm != "ed25519"
                || !is_hex(&signature.public_key, 64)
                || !is_hex(&signature.signature, 128)
                || !is_hex(&signature.signed_manifest_sha256, 64))
        {
            return Err(EvidenceError::Invalid(
                "malformed signature descriptor".to_string(),
            ));
        }
        Ok(())
    }

    /// Sign the current manifest digest with an Ed25519 key.
    ///
    /// The key is supplied explicitly: the application never reuses a
    /// benchmark owner key or reads one from benchmark configuration.
    pub fn sign(
        &mut self,
        key: &ed25519_dalek::SigningKey,
        signed_at_ms: u64,
    ) -> Result<(), EvidenceError> {
        self.validate()?;
        let manifest_sha256 = self.manifest.manifest_sha256.clone();
        let mut message = Vec::with_capacity(SIGNATURE_DOMAIN.len() + manifest_sha256.len());
        message.extend_from_slice(SIGNATURE_DOMAIN);
        message.extend_from_slice(manifest_sha256.as_bytes());
        use ed25519_dalek::Signer as _;
        let signature = key.sign(&message);
        self.signature = Some(BundleSignature {
            algorithm: "ed25519".into(),
            public_key: crate::fleet::crypto::hex_encode(key.verifying_key().as_bytes()),
            signature: crate::fleet::crypto::hex_encode(&signature.to_bytes()),
            signed_manifest_sha256: manifest_sha256,
            signed_at_ms,
        });
        Ok(())
    }

    /// Verify the bundle signature against an explicitly trusted key.
    ///
    /// The result separates signature presence, cryptographic validity, signer
    /// identity and explicit trust. It says nothing about observation
    /// accuracy or evidence completeness.
    pub fn verify_signature(&self, trusted: &ed25519_dalek::VerifyingKey) -> SignatureVerification {
        use ed25519_dalek::{Signature, Verifier};
        let trusted_fingerprint = crate::fleet::crypto::sha256_hex(trusted.as_bytes());
        let Some(signature) = &self.signature else {
            return SignatureVerification {
                state: SignatureState::Absent,
                signer_fingerprint: None,
                trusted_fingerprint: Some(trusted_fingerprint),
                signed_manifest_sha256: None,
                detail: "the bundle carries no signature".into(),
            };
        };
        let public_key = crate::fleet::crypto::hex_decode(&signature.public_key)
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok())
            .and_then(|bytes| ed25519_dalek::VerifyingKey::from_bytes(&bytes).ok());
        let Some(public_key) = public_key else {
            return SignatureVerification {
                state: SignatureState::Invalid,
                signer_fingerprint: None,
                trusted_fingerprint: Some(trusted_fingerprint),
                signed_manifest_sha256: Some(signature.signed_manifest_sha256.clone()),
                detail: "the embedded signer key is malformed".into(),
            };
        };
        let signer_fingerprint = crate::fleet::crypto::sha256_hex(public_key.as_bytes());
        let parsed_signature = crate::fleet::crypto::hex_decode(&signature.signature)
            .ok()
            .and_then(|bytes| Signature::from_slice(&bytes).ok());
        let Some(parsed_signature) = parsed_signature else {
            return SignatureVerification {
                state: SignatureState::Invalid,
                signer_fingerprint: Some(signer_fingerprint),
                trusted_fingerprint: Some(trusted_fingerprint),
                signed_manifest_sha256: Some(signature.signed_manifest_sha256.clone()),
                detail: "the signature value is malformed".into(),
            };
        };
        if signature.signed_manifest_sha256 != self.manifest.manifest_sha256 {
            return SignatureVerification {
                state: SignatureState::Invalid,
                signer_fingerprint: Some(signer_fingerprint),
                trusted_fingerprint: Some(trusted_fingerprint),
                signed_manifest_sha256: Some(signature.signed_manifest_sha256.clone()),
                detail: "the signature covers a different manifest digest".into(),
            };
        }
        let mut message = Vec::new();
        message.extend_from_slice(SIGNATURE_DOMAIN);
        message.extend_from_slice(signature.signed_manifest_sha256.as_bytes());
        if public_key.verify(&message, &parsed_signature).is_err() {
            return SignatureVerification {
                state: SignatureState::Invalid,
                signer_fingerprint: Some(signer_fingerprint),
                trusted_fingerprint: Some(trusted_fingerprint),
                signed_manifest_sha256: Some(signature.signed_manifest_sha256.clone()),
                detail: "the signature does not verify".into(),
            };
        }
        let trusted = public_key == *trusted;
        SignatureVerification {
            state: if trusted {
                SignatureState::ValidTrusted
            } else {
                SignatureState::ValidUntrusted
            },
            signer_fingerprint: Some(signer_fingerprint),
            trusted_fingerprint: Some(trusted_fingerprint),
            signed_manifest_sha256: Some(signature.signed_manifest_sha256.clone()),
            detail: if trusted {
                "signature is valid and the signer matches the explicitly trusted key".into()
            } else {
                "signature is valid but the signer is not the explicitly trusted key".into()
            },
        }
    }

    pub fn to_json(&self) -> Result<Vec<u8>, EvidenceError> {
        self.validate()?;
        let envelope = Envelope {
            manifest: &self.manifest,
            payload: &self.payload,
            signature: self.signature.as_ref(),
        };
        let json = serde_json::to_vec(&envelope)?;
        if json.len() > MAX_DECOMPRESSED_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(MAX_DECOMPRESSED_BUNDLE_BYTES));
        }
        Ok(json)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, EvidenceError> {
        let json = self.to_json()?;
        zstd::stream::encode_all(json.as_slice(), 3).map_err(EvidenceError::Io)
    }

    /// Human-readable summary without machine identifiers or unbounded text.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        let mut output = String::new();
        let _ = writeln!(output, "HardwareScope evidence bundle");
        let _ = writeln!(
            output,
            "Format: {} v{}",
            self.manifest.format, self.manifest.version
        );
        let _ = writeln!(output, "Created: {}", self.manifest.created_at_ms);
        let _ = writeln!(output, "Application: {}", self.manifest.app_version);
        if let Some(range) = self.manifest.time_range {
            let _ = writeln!(output, "Range: {} .. {}", range.start_ms, range.end_ms);
        }
        let _ = writeln!(
            output,
            "Series: {} · points: {} · timeline: {} · incidents: {} · anomalies: {} · diagnoses: {}",
            self.manifest.series_count,
            self.manifest.point_count,
            self.manifest.timeline_events,
            self.manifest.incidents,
            self.manifest.anomalies,
            self.manifest.diagnoses
        );
        if let Some(inventory) = &self.payload.inventory {
            let _ = writeln!(output, "\n== Hardware ==");
            if let Some(model) = &inventory.cpu_model {
                let _ = writeln!(output, "CPU: {model}");
            }
            let _ = writeln!(
                output,
                "Cores: {} physical / {} logical · memory: {} bytes",
                inventory.physical_cores,
                inventory.logical_processors,
                inventory.total_memory_bytes
            );
            if !inventory.gpu_names.is_empty() {
                let _ = writeln!(output, "GPU: {}", inventory.gpu_names.join(", "));
            }
            if !inventory.disk_models.is_empty() {
                let _ = writeln!(output, "Disks: {}", inventory.disk_models.join(", "));
            }
        }
        for incident in &self.payload.incidents {
            let _ = writeln!(output, "\n== Incident {} ==", incident.id);
            let _ = writeln!(
                output,
                "Severity: {:?} · status: {:?}",
                incident.severity, incident.status
            );
            if !incident.summary.is_empty() {
                let _ = writeln!(output, "{}", incident.summary);
            }
            for event in &incident.events {
                let _ = writeln!(
                    output,
                    "{}  {:?}  {}  {}",
                    event.at_ms,
                    event.severity,
                    event.category.slug(),
                    event.summary
                );
                for evidence in &event.evidence {
                    let _ = writeln!(
                        output,
                        "    [{}] {} ({})",
                        evidence.class.label_key(),
                        evidence.text,
                        evidence.id
                    );
                }
            }
            for diagnosis in &incident.diagnoses {
                let _ = writeln!(
                    output,
                    "  diagnosis {}: {:?}",
                    diagnosis.title_key, diagnosis.classification
                );
                if !diagnosis.supporting_evidence.is_empty() {
                    let _ = writeln!(
                        output,
                        "    supporting: {}",
                        diagnosis.supporting_evidence.join(", ")
                    );
                }
                if !diagnosis.missing_measurements.is_empty() {
                    let _ = writeln!(
                        output,
                        "    missing: {}",
                        diagnosis.missing_measurements.join("; ")
                    );
                }
            }
        }
        for anomaly in &self.payload.anomalies {
            let _ = writeln!(
                output,
                "anomaly {} at {}: {} {} score {:.2}",
                anomaly.id,
                anomaly.detected_at_ms,
                anomaly.metric,
                anomaly.method.label(),
                anomaly.score
            );
        }
        for diagnosis in &self.payload.diagnoses {
            let _ = writeln!(
                output,
                "diagnosis {}: {:?}",
                diagnosis.id, diagnosis.classification
            );
        }
        if let Some(diagnostics) = &self.payload.diagnostics {
            let _ = writeln!(output, "\n== Diagnostic evidence ==");
            let _ = writeln!(
                output,
                "engine v{} · {} finding(s) · {} abstention(s)",
                diagnostics.engine_version,
                diagnostics.findings.len(),
                diagnostics.abstentions.len()
            );
            for finding in &diagnostics.findings {
                let _ = writeln!(
                    output,
                    "{} · {} · {} · confidence {} · {}",
                    finding.rule_id,
                    finding.component,
                    finding.category,
                    finding.confidence,
                    finding.candidate_summary
                );
                for limitation in &finding.limitations {
                    let _ = writeln!(output, "  limitation: {limitation}");
                }
            }
            for abstention in &diagnostics.abstentions {
                let _ = writeln!(
                    output,
                    "abstained {} · {}",
                    abstention.rule_id, abstention.rationale
                );
            }
            if let Some(energy) = &diagnostics.energy {
                let _ = writeln!(
                    output,
                    "energy domains: {} · aggregation {:?}",
                    energy.domains.len(),
                    energy.aggregation
                );
                for domain in &energy.domains {
                    let _ = writeln!(output, "  {}", energy_domain_text(domain));
                }
            }
            if let Some(evaluation) = &diagnostics.evaluation {
                let _ = writeln!(
                    output,
                    "synthetic evaluation: dataset v{} · precision {:.3} · recall {:.3} · tp {} fp {} tn {} fn {}",
                    evaluation.dataset_version,
                    evaluation.precision,
                    evaluation.recall,
                    evaluation.true_positives,
                    evaluation.false_positives,
                    evaluation.true_negatives,
                    evaluation.false_negatives
                );
            }
        }
        if let Some(firmware) = &self.payload.firmware {
            let _ = writeln!(output, "\n== Firmware and platform metadata ==");
            for observation in &firmware.observations {
                let _ = writeln!(
                    output,
                    "observation {} [{}] {} fw={} rev={} at {}",
                    observation.platform_identity,
                    observation.source,
                    observation.source_id,
                    observation.firmware_version.as_deref().unwrap_or("-"),
                    observation.firmware_revision.as_deref().unwrap_or("-"),
                    observation.collected_at_ms
                );
            }
            for document in &firmware.imports {
                let _ = writeln!(
                    output,
                    "import {} {} [{}] sha256 {}",
                    document.document_id,
                    document.document_type,
                    document.observation_domain,
                    document.document_sha256
                );
            }
            for revision in &firmware.revisions {
                let _ = writeln!(
                    output,
                    "revision {} {} first={} last={} count={}",
                    revision.platform_identity,
                    revision.revision_label,
                    revision.first_observed_ms,
                    revision.last_observed_ms,
                    revision.observation_count
                );
            }
            for row in &firmware.discrepancies {
                let _ = writeln!(
                    output,
                    "discrepancy {} {} local={:?} imported={:?}",
                    row.field,
                    row.class.as_str(),
                    row.local,
                    row.imported
                );
            }
            for limitation in &firmware.limitations {
                let _ = writeln!(output, "firmware limitation: {limitation}");
            }
        }
        for hypothesis in &self.payload.hypotheses {
            let counts = hypothesis.counts();
            let _ = writeln!(output, "\n== Hypothesis {} ==", hypothesis.id);
            let _ = writeln!(
                output,
                "{} · {} · support {} · contradict {} · context {}",
                hypothesis.title,
                hypothesis.status.as_str(),
                counts.supporting,
                counts.contradicting,
                counts.contextual
            );
            if !hypothesis.statement.is_empty() {
                let _ = writeln!(output, "{}", hypothesis.statement);
            }
            for link in &hypothesis.links {
                let _ = writeln!(
                    output,
                    "  {} {} {} [{}] {}",
                    link.relationship.as_str(),
                    link.kind.as_str(),
                    link.reference,
                    link.kind.domain(),
                    link.label
                );
            }
        }
        for limitation in &self.payload.limitations {
            let _ = writeln!(output, "limitation: {limitation}");
        }
        output
    }

    /// Self-contained HTML report. Every value is escaped.
    pub fn render_html(&self) -> String {
        let mut rows = String::new();
        for incident in &self.payload.incidents {
            rows.push_str(&format!(
                "<section><h2>{}</h2><p>{:?} · {:?}</p>",
                escape_html(&incident.id),
                incident.severity,
                incident.status
            ));
            for event in &incident.events {
                rows.push_str(&format!(
                    "<article><h3>{}</h3><p class=mono>{}</p><p>{}</p>",
                    escape_html(event.category.slug()),
                    event.at_ms,
                    escape_html(&event.summary)
                ));
                for evidence in &event.evidence {
                    rows.push_str(&format!(
                        "<p class=evidence>[{}] {} <span class=mono>{}</span></p>",
                        escape_html(evidence.class.label_key()),
                        escape_html(&evidence.text),
                        escape_html(&evidence.id)
                    ));
                }
                rows.push_str("</article>");
            }
            for diagnosis in &incident.diagnoses {
                rows.push_str(&format!(
                    "<p><strong>{}</strong> · {}</p>",
                    escape_html(&diagnosis.title_key),
                    escape_html(diagnosis.classification.label_key())
                ));
            }
            rows.push_str("</section>");
        }
        if let Some(diagnostics) = &self.payload.diagnostics {
            rows.push_str("<section><h2>Diagnostic evidence</h2>");
            rows.push_str(&format!(
                "<p>engine v{} · {} finding(s) · {} abstention(s)</p>",
                diagnostics.engine_version,
                diagnostics.findings.len(),
                diagnostics.abstentions.len()
            ));
            for finding in &diagnostics.findings {
                rows.push_str(&format!(
                    "<p><span class=mono>{}</span> · {} · {} · confidence {}</p><p>{}</p>",
                    escape_html(&finding.rule_id),
                    escape_html(&finding.component),
                    escape_html(&finding.category),
                    escape_html(&finding.confidence),
                    escape_html(&finding.candidate_summary)
                ));
            }
            if let Some(energy) = &diagnostics.energy {
                rows.push_str(&format!(
                    "<p class=mono>energy domains: {} · aggregation {:?}</p>",
                    energy.domains.len(),
                    energy.aggregation
                ));
                for domain in &energy.domains {
                    rows.push_str(&format!(
                        "<p class=mono>{}</p>",
                        escape_html(&energy_domain_text(domain))
                    ));
                }
            }
            if let Some(evaluation) = &diagnostics.evaluation {
                rows.push_str(&format!(
                    "<p class=mono>synthetic evaluation v{} · precision {:.3} · recall {:.3}</p>",
                    evaluation.dataset_version, evaluation.precision, evaluation.recall
                ));
            }
            rows.push_str("</section>");
        }
        if let Some(firmware) = &self.payload.firmware {
            rows.push_str("<section><h2>Firmware and platform metadata</h2>");
            for observation in &firmware.observations {
                rows.push_str(&format!(
                    "<p><span class=mono>{}</span> · {} · fw {} · rev {}</p>",
                    escape_html(&observation.platform_identity),
                    escape_html(&observation.source),
                    escape_html(observation.firmware_version.as_deref().unwrap_or("-")),
                    escape_html(observation.firmware_revision.as_deref().unwrap_or("-"))
                ));
            }
            for document in &firmware.imports {
                rows.push_str(&format!(
                    "<p class=mono>{} · {} · {}</p>",
                    escape_html(&document.document_id),
                    escape_html(&document.document_type),
                    escape_html(&document.observation_domain)
                ));
            }
            for row in &firmware.discrepancies {
                rows.push_str(&format!(
                    "<p>{} · {} · {} / {}</p>",
                    escape_html(&row.field),
                    escape_html(row.class.as_str()),
                    escape_html(row.local.as_deref().unwrap_or("-")),
                    escape_html(row.imported.as_deref().unwrap_or("-"))
                ));
            }
            rows.push_str("</section>");
        }
        if !self.payload.hypotheses.is_empty() {
            rows.push_str("<section><h2>Investigation hypotheses</h2>");
            for hypothesis in &self.payload.hypotheses {
                let counts = hypothesis.counts();
                rows.push_str(&format!(
                    "<article><h3>{}</h3><p>{} · support {} · contradict {} · context {}</p><p>{}</p>",
                    escape_html(&hypothesis.title),
                    escape_html(hypothesis.status.as_str()),
                    counts.supporting,
                    counts.contradicting,
                    counts.contextual,
                    escape_html(&hypothesis.statement)
                ));
                for link in &hypothesis.links {
                    rows.push_str(&format!(
                        "<p class=evidence>{} {} <span class=mono>{}</span> [{}] {}</p>",
                        escape_html(link.relationship.as_str()),
                        escape_html(link.kind.as_str()),
                        escape_html(&link.reference),
                        escape_html(link.kind.domain()),
                        escape_html(&link.label)
                    ));
                }
                rows.push_str("</article>");
            }
            rows.push_str("</section>");
        }
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>HardwareScope evidence</title>\
             <style>body{{font-family:system-ui,sans-serif;margin:2rem;line-height:1.45;color:#20242b}}\
             h1,h2,h3{{margin-bottom:.35rem}}section{{border-top:1px solid #ccd2dc;margin-top:1.5rem}}\
             article{{margin:1rem 0 1rem 1rem}}.mono{{font-family:monospace}}.evidence{{margin-left:1rem;color:#555}}</style>\
             </head><body><h1>HardwareScope evidence bundle</h1>\
             <p>Format {} v{} · app {} · created {}</p>{rows}</body></html>",
            escape_html(&self.manifest.format),
            self.manifest.version,
            escape_html(&self.manifest.app_version),
            self.manifest.created_at_ms
        )
    }

    /// Spreadsheet-friendly export with formula-injection guards.
    pub fn render_csv(&self) -> String {
        let mut output = String::from("section,id,at_ms,severity,component,text\n");
        for incident in &self.payload.incidents {
            for event in &incident.events {
                output.push_str(&format!(
                    "{},{},{},{},{},{}\n",
                    csv_cell("event"),
                    csv_cell(&event.id),
                    event.at_ms,
                    csv_cell(&format!("{:?}", event.severity)),
                    csv_cell(event.component.as_deref().unwrap_or("")),
                    csv_cell(&event.summary)
                ));
                for evidence in &event.evidence {
                    output.push_str(&format!(
                        "{},{},{},{},{},{}\n",
                        csv_cell("evidence"),
                        csv_cell(&evidence.id),
                        evidence.at_ms,
                        csv_cell(evidence.class.label_key()),
                        csv_cell(evidence.component.as_deref().unwrap_or("")),
                        csv_cell(&evidence.text)
                    ));
                }
            }
        }
        for anomaly in &self.payload.anomalies {
            output.push_str(&format!(
                "{},{},{},{},{},{}\n",
                csv_cell("anomaly"),
                csv_cell(&anomaly.id),
                anomaly.detected_at_ms,
                csv_cell(&format!("{:?}", anomaly.severity)),
                csv_cell(anomaly.component.as_deref().unwrap_or("")),
                csv_cell(&format!("{} {}", anomaly.metric, anomaly.method.label()))
            ));
        }
        output
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, EvidenceError> {
        if bytes.len() > MAX_DECOMPRESSED_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(MAX_DECOMPRESSED_BUNDLE_BYTES));
        }
        let envelope: EnvelopeOwned = serde_json::from_slice(bytes)?;
        let bundle = Self {
            manifest: envelope.manifest,
            payload: envelope.payload,
            signature: envelope.signature,
        };
        bundle.validate()?;
        Ok(bundle)
    }

    /// Import an untrusted bundle. Zstandard input is decompressed with a hard
    /// output limit; plain JSON is also accepted for inspection.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, EvidenceError> {
        if bytes.len() > MAX_COMPRESSED_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(MAX_COMPRESSED_BUNDLE_BYTES));
        }
        let json = if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            let decoder = zstd::stream::read::Decoder::new(bytes)?;
            let mut output = Vec::new();
            decoder
                .take(MAX_DECOMPRESSED_BUNDLE_BYTES as u64 + 1)
                .read_to_end(&mut output)?;
            if output.len() > MAX_DECOMPRESSED_BUNDLE_BYTES {
                return Err(EvidenceError::TooLarge(MAX_DECOMPRESSED_BUNDLE_BYTES));
            }
            output
        } else {
            bytes.to_vec()
        };
        Self::from_json(&json)
    }
}

#[derive(Deserialize)]
struct EnvelopeOwned {
    manifest: BundleManifest,
    payload: EvidencePayload,
    #[serde(default)]
    signature: Option<BundleSignature>,
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn csv_cell(text: &str) -> String {
    let guarded = if text
        .chars()
        .next()
        .is_some_and(|character| matches!(character, '=' | '+' | '-' | '@' | '\t' | '\r'))
    {
        format!("'{text}")
    } else {
        text.to_string()
    };
    if guarded.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

fn section_hashes(payload: &EvidencePayload) -> Result<BTreeMap<String, String>, EvidenceError> {
    let sections = [
        ("inventory", serde_json::to_vec(&payload.inventory)?),
        ("sensors", serde_json::to_vec(&payload.sensors)?),
        ("series", serde_json::to_vec(&payload.series)?),
        ("timeline", serde_json::to_vec(&payload.timeline)?),
        ("incidents", serde_json::to_vec(&payload.incidents)?),
        ("anomalies", serde_json::to_vec(&payload.anomalies)?),
        ("correlations", serde_json::to_vec(&payload.correlations)?),
        ("diagnoses", serde_json::to_vec(&payload.diagnoses)?),
        ("capabilities", serde_json::to_vec(&payload.capabilities)?),
        ("limitations", serde_json::to_vec(&payload.limitations)?),
        ("provenance", serde_json::to_vec(&payload.provenance)?),
    ];
    let mut hashes = BTreeMap::new();
    let mut sections = sections.to_vec();
    // Only include the firmware section when it is present, so bundles
    // created before it existed still validate against their manifest.
    if payload.firmware.is_some() {
        sections.push(("firmware", serde_json::to_vec(&payload.firmware)?));
    }
    if payload.diagnostics.is_some() {
        sections.push(("diagnostics", serde_json::to_vec(&payload.diagnostics)?));
    }
    if !payload.hypotheses.is_empty() {
        sections.push(("hypotheses", serde_json::to_vec(&payload.hypotheses)?));
    }
    for (name, bytes) in sections {
        let mut hasher = Sha256::new();
        hasher.update(SECTION_DOMAIN);
        hasher.update(name.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        let digest = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        hashes.insert(name.to_string(), digest);
    }
    Ok(hashes)
}

fn manifest_hash(manifest: &BundleManifest) -> Result<String, EvidenceError> {
    let mut canonical = manifest.clone();
    canonical.manifest_sha256.clear();
    Ok(sha256_hex(&serde_json::to_vec(&canonical)?))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.chars().all(|character| character.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anomaly::{BaselineWindow, DetectionMethod, RecoveryStatus};
    use crate::incident::{EventCategory, Provenance};

    fn point(at_ms: u64, value: Option<f64>) -> EvidencePoint {
        EvidencePoint { at_ms, value }
    }

    fn series() -> EvidenceSeries {
        EvidenceSeries {
            metric_id: "cpu.usage.total".to_string(),
            label: "CPU usage".to_string(),
            unit: "%".to_string(),
            aggregate_resolution_ms: None,
            points: vec![
                point(0, Some(10.0)),
                point(1_000, None),
                point(2_000, Some(40.0)),
            ],
        }
    }

    fn event() -> IncidentEvent {
        IncidentEvent::new(
            1_000,
            EventCategory::Thermal,
            IncidentSeverity::Warning,
            "investigation.event.thermal",
            Provenance::live("test"),
        )
        .with_component("cpu0")
        .with_evidence(crate::incident::Evidence::new(
            crate::incident::EvidenceClass::MeasuredObservation,
            1_000,
            "test",
            "/home/alice/secret 192.168.1.2",
        ))
    }

    fn bundle() -> EvidenceBundle {
        let payload = EvidencePayload {
            series: vec![series()],
            timeline: vec![event()],
            ..EvidencePayload::default()
        };
        EvidenceBundle::new(payload, 10_000, "0.7.0", BundlePrivacy::default()).unwrap()
    }

    #[test]
    fn signatures_separate_validity_identity_and_trust() {
        use ed25519_dalek::SigningKey;

        let mut bundle = bundle();
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let trusted = key.verifying_key();
        let other = SigningKey::from_bytes(&[8u8; 32]).verifying_key();
        assert_eq!(
            bundle.verify_signature(&trusted).state,
            SignatureState::Absent
        );
        let manifest_before = bundle.manifest.manifest_sha256.clone();
        bundle.sign(&key, 1_234).unwrap();
        // Signing does not change the content identity.
        assert_eq!(manifest_before, bundle.manifest.manifest_sha256);
        let verification = bundle.verify_signature(&trusted);
        assert_eq!(verification.state, SignatureState::ValidTrusted);
        assert_eq!(
            verification.signer_fingerprint,
            verification.trusted_fingerprint
        );
        assert_eq!(
            bundle.verify_signature(&other).state,
            SignatureState::ValidUntrusted
        );
        let imported = EvidenceBundle::from_bytes(&bundle.to_bytes().unwrap()).unwrap();
        assert_eq!(imported.signature, bundle.signature);

        let mut tampered = bundle.clone();
        tampered.signature.as_mut().unwrap().signature = "0".repeat(128);
        assert_eq!(
            tampered.verify_signature(&trusted).state,
            SignatureState::Invalid
        );
        let mut malformed = bundle;
        malformed.signature.as_mut().unwrap().algorithm = "rsa".into();
        assert!(malformed.validate().is_err());
    }

    #[test]
    fn investigation_hypotheses_are_portable_and_tamper_evident() {
        use crate::hypothesis::{
            EvidenceKind, EvidenceLink, FORMAT_VERSION, Hypothesis, HypothesisStatus, Relationship,
        };
        let hypothesis = Hypothesis {
            format_version: FORMAT_VERSION,
            id: "hyp_1".into(),
            incident_id: "inc_1".into(),
            title: "Firmware context".into(),
            statement: "Temporal proximity does not establish causation.".into(),
            status: HypothesisStatus::Open,
            author: "analyst".into(),
            created_at_ms: 1_000,
            updated_at_ms: 2_000,
            links: vec![EvidenceLink {
                kind: EvidenceKind::FirmwareObservation,
                reference: "7".into(),
                relationship: Relationship::Contextual,
                at_ms: Some(1_500),
                label: "platform firmware 1.0".into(),
                note: "source domain: local_physical".into(),
            }],
            notes: String::new(),
        };
        let payload = EvidencePayload {
            hypotheses: vec![hypothesis],
            ..EvidencePayload::default()
        };
        let bundle =
            EvidenceBundle::new(payload, 10_000, "0.10.0", BundlePrivacy::default()).unwrap();
        assert!(bundle.manifest.section_hashes.contains_key("hypotheses"));
        let imported = EvidenceBundle::from_bytes(&bundle.to_bytes().unwrap()).unwrap();
        assert_eq!(imported, bundle);
        assert!(bundle.render_text().contains("Hypothesis hyp_1"));
        assert!(bundle.render_html().contains("Investigation hypotheses"));

        let mut tampered = bundle;
        tampered.payload.hypotheses[0].title = "rewritten".into();
        assert!(tampered.validate().is_err());
    }

    #[test]
    fn firmware_metadata_section_round_trips_and_is_tamper_evident() {
        use crate::firmware::{FirmwareObservation, ImportedFirmwareDocument, ObservationSource};

        let observation = FirmwareObservation {
            id: 1,
            platform_identity: "acme|board".into(),
            source: ObservationSource::LocalPhysical,
            source_id: "local".into(),
            collected_at_ms: 1_000,
            firmware_vendor: Some("Acme".into()),
            firmware_version: Some("1.0".into()),
            firmware_revision: Some("R1".into()),
            firmware_date: None,
            system_manufacturer: Some("Acme".into()),
            system_product: Some("Board".into()),
            board_manufacturer: None,
            board_product: None,
            board_version: None,
            architecture: Some("x86_64".into()),
            document_sha256: None,
        };
        let imported = ImportedFirmwareDocument {
            id: 1,
            imported_at_ms: 2_000,
            source_name: "FirmwareScope".into(),
            source_version: "0.9.0".into(),
            document_id: "doc-1".into(),
            document_type: "platform_inventory".into(),
            observation_domain: "synthetic_fixture".into(),
            contract_version: 1,
            contract_minor: 0,
            document_sha256: "a".repeat(64),
            file_name: "observation.json".into(),
            platform_identity: "acme|board".into(),
            firmware_vendor: Some("Acme".into()),
            firmware_version: Some("2.0".into()),
            firmware_revision: Some("R2".into()),
        };
        let firmware = FirmwareEvidence::new(
            &[observation],
            &[imported],
            Vec::new(),
            vec![crate::firmware::DiscrepancyRow {
                field: "firmware.version".into(),
                local: Some("1.0".into()),
                imported: Some("2.0".into()),
                class: crate::firmware::DiscrepancyClass::Different,
                explanation: "Values differ; this is not automatically a defect.".into(),
            }],
        );
        let payload = EvidencePayload {
            firmware: Some(firmware),
            ..EvidencePayload::default()
        };
        let firmware_bundle =
            EvidenceBundle::new(payload, 10_000, "0.10.0", BundlePrivacy::default()).unwrap();
        assert!(
            firmware_bundle
                .manifest
                .section_hashes
                .contains_key("firmware")
        );
        let bytes = firmware_bundle.to_bytes().unwrap();
        let imported = EvidenceBundle::from_bytes(&bytes).unwrap();
        assert_eq!(imported, firmware_bundle);
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("payload_json"));
        assert!(
            firmware_bundle
                .render_text()
                .contains("Firmware and platform metadata")
        );
        assert!(
            firmware_bundle
                .render_html()
                .contains("Firmware and platform metadata")
        );

        let mut tampered = firmware_bundle;
        tampered.payload.firmware.as_mut().unwrap().observations[0].firmware_version =
            Some("evil".into());
        assert!(tampered.validate().is_err());

        // A bundle without firmware keeps the original 11 section hashes and
        // remains valid (backward compatibility).
        let legacy = bundle();
        assert!(!legacy.manifest.section_hashes.contains_key("firmware"));
        legacy.validate().unwrap();
    }

    #[test]
    fn diagnostic_section_round_trips_and_is_tamper_evident() {
        use crate::diagnosis::{self, EvidenceInput};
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
        let report = diagnosis::evaluate(&EvidenceInput::new(&snapshot, &[]));
        assert!(!report.findings.is_empty());
        let diagnostics = DiagnosticEvidence::from_report(&report)
            .with_evaluation(&crate::evaluation::evaluate_dataset());
        let payload = EvidencePayload {
            diagnostics: Some(diagnostics),
            ..EvidencePayload::default()
        };
        let diagnostic_bundle =
            EvidenceBundle::new(payload, 256 * 1024, "1.1.0-dev", BundlePrivacy::default())
                .unwrap();
        assert!(
            diagnostic_bundle
                .manifest
                .section_hashes
                .contains_key("diagnostics")
        );
        let bytes = diagnostic_bundle.to_bytes().unwrap();
        let imported = EvidenceBundle::from_bytes(&bytes).unwrap();
        assert_eq!(imported, diagnostic_bundle);
        assert!(
            diagnostic_bundle
                .render_text()
                .contains("Diagnostic evidence")
        );
        assert!(
            diagnostic_bundle
                .render_html()
                .contains("Diagnostic evidence")
        );

        let mut tampered = diagnostic_bundle;
        tampered.payload.diagnostics.as_mut().unwrap().findings[0].candidate_summary =
            "evil".into();
        assert!(tampered.validate().is_err());

        // A bundle without the optional section keeps its original hashes.
        let legacy = bundle();
        assert!(!legacy.manifest.section_hashes.contains_key("diagnostics"));
        legacy.validate().unwrap();
    }

    #[test]
    fn diagnostic_energy_summary_is_additive_and_bounded() {
        let profiles = crate::energy_profile::build_energy_profiles(&[], 1_000);
        let summary = DiagnosticEvidence::from_report(&crate::diagnosis::evaluate(
            &crate::diagnosis::EvidenceInput::new(
                &crate::model::snapshot::Snapshot::default(),
                &[],
            ),
        ))
        .with_energy(&profiles);
        assert!(summary.energy.is_some());
        let json = serde_json::to_string(&summary).unwrap();
        let parsed: DiagnosticEvidence = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, summary);
        summary.validate().unwrap();
        // Older documents without the energy field still parse.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("energy");
        let legacy: DiagnosticEvidence = serde_json::from_value(value).unwrap();
        assert!(legacy.energy.is_none());
    }
    #[test]
    fn round_trip_is_deterministic_and_integrity_checked() {
        let bundle = bundle();
        let first = bundle.to_bytes().unwrap();
        let second = bundle.to_bytes().unwrap();
        assert_eq!(first, second);
        let imported = EvidenceBundle::from_bytes(&first).unwrap();
        assert_eq!(imported, bundle);
        assert_eq!(imported.manifest.format, EVIDENCE_FORMAT);
        assert_eq!(imported.manifest.version, EVIDENCE_VERSION);
    }

    #[test]
    fn payload_mutation_is_detected() {
        let mut bundle = bundle();
        bundle.payload.series[0].points[0].value = Some(999.0);
        assert!(matches!(bundle.validate(), Err(EvidenceError::Integrity)));
    }

    #[test]
    fn manifest_and_section_tampering_are_detected() {
        let mut manifest_tamper = bundle();
        manifest_tamper.manifest.app_version = "tampered".to_string();
        assert!(matches!(
            manifest_tamper.validate(),
            Err(EvidenceError::Integrity)
        ));

        let mut section_tamper = bundle();
        section_tamper.payload.series[0].points[0].value = Some(999.0);
        // Recompute the whole-payload digest, but leave the section digest stale.
        let payload_json = serde_json::to_vec(&section_tamper.payload).unwrap();
        section_tamper.manifest.payload_bytes = payload_json.len() as u64;
        section_tamper.manifest.payload_sha256 = sha256_hex(&payload_json);
        assert!(matches!(
            section_tamper.validate(),
            Err(EvidenceError::Integrity)
        ));

        let mut missing = bundle();
        missing.manifest.section_hashes.remove("series");
        assert!(matches!(missing.validate(), Err(EvidenceError::Integrity)));

        let mut unexpected = bundle();
        unexpected
            .manifest
            .section_hashes
            .insert("extra".to_string(), "0".repeat(64));
        assert!(matches!(
            unexpected.validate(),
            Err(EvidenceError::Integrity)
        ));
    }

    #[test]
    fn legacy_version_one_bundle_is_still_accepted() {
        let mut bundle = bundle();
        bundle.manifest.version = LEGACY_EVIDENCE_VERSION;
        bundle.manifest.canonicalization.clear();
        bundle.manifest.section_hashes.clear();
        bundle.manifest.manifest_sha256.clear();
        let payload_json = serde_json::to_vec(&bundle.payload).unwrap();
        bundle.manifest.payload_bytes = payload_json.len() as u64;
        bundle.manifest.payload_sha256 = sha256_hex(&payload_json);
        let json = serde_json::to_vec(&bundle).unwrap();
        let imported = EvidenceBundle::from_json(&json).unwrap();
        assert_eq!(imported.manifest.version, LEGACY_EVIDENCE_VERSION);
    }

    #[test]
    fn malformed_and_oversized_inputs_are_rejected() {
        assert!(EvidenceBundle::from_bytes(b"not json").is_err());
        let mut bundle = bundle();
        bundle.manifest.version = 99;
        let json = serde_json::to_vec(&bundle).unwrap();
        assert!(matches!(
            EvidenceBundle::from_json(&json),
            Err(EvidenceError::Version(99))
        ));
        assert!(matches!(
            EvidenceBundle::from_bytes(&vec![0u8; MAX_COMPRESSED_BUNDLE_BYTES + 1]),
            Err(EvidenceError::TooLarge(_))
        ));
    }

    #[test]
    fn invalid_series_ordering_and_non_finite_values_are_rejected() {
        let mut payload = EvidencePayload {
            series: vec![series()],
            ..EvidencePayload::default()
        };
        payload.series[0].points = vec![point(2_000, Some(1.0)), point(1_000, Some(2.0))];
        assert!(matches!(
            EvidenceBundle::new(payload, 0, "0.7.0", BundlePrivacy::default()),
            Err(EvidenceError::Invalid(_))
        ));

        let payload = EvidencePayload {
            series: vec![EvidenceSeries {
                points: vec![point(0, Some(f64::NAN))],
                ..series()
            }],
            ..EvidencePayload::default()
        };
        assert!(matches!(
            EvidenceBundle::new(payload, 0, "0.7.0", BundlePrivacy::default()),
            Err(EvidenceError::Invalid(_))
        ));
    }

    #[test]
    fn privacy_redacts_paths_and_network_identifiers() {
        let bundle = bundle();
        let evidence = &bundle.payload.timeline[0].evidence[0];
        assert!(!evidence.text.contains("/home/alice"));
        assert!(!evidence.text.contains("192.168.1.2"));
        assert!(bundle.manifest.privacy.redacted);
    }

    #[test]
    fn inventory_can_be_dropped_explicitly() {
        let payload = EvidencePayload {
            inventory: Some(InventoryEvidence {
                cpu_model: Some("Test CPU".to_string()),
                architecture: "x86_64".to_string(),
                physical_cores: 4,
                logical_processors: 8,
                total_memory_bytes: 16,
                gpu_names: Vec::new(),
                disk_models: Vec::new(),
                system_model: None,
                board_name: None,
                os_name: None,
                kernel: None,
            }),
            ..EvidencePayload::default()
        };
        let bundle = EvidenceBundle::new(
            payload,
            0,
            "0.7.0",
            BundlePrivacy {
                include_inventory: false,
                ..BundlePrivacy::default()
            },
        )
        .unwrap();
        assert!(bundle.payload.inventory.is_none());
        assert_eq!(
            bundle.manifest.privacy.dropped_sections,
            vec!["inventory".to_string()]
        );
    }

    #[test]
    fn report_renderers_escape_and_guard_untrusted_text() {
        let event = IncidentEvent::new(
            1_000,
            EventCategory::Thermal,
            IncidentSeverity::Warning,
            "investigation.event.thermal",
            Provenance::live("test"),
        )
        .with_summary("<script>alert(1)</script>")
        .with_evidence(crate::incident::Evidence::new(
            crate::incident::EvidenceClass::MeasuredObservation,
            1_000,
            "test",
            "=HYPERLINK(\"https://example.invalid\")",
        ));
        let incident = crate::assistant::single_event_incident(event);
        let bundle = EvidenceBundle::new(
            EvidencePayload {
                incidents: vec![incident],
                ..EvidencePayload::default()
            },
            0,
            "0.7.0",
            BundlePrivacy::default(),
        )
        .unwrap();
        let text = bundle.render_text();
        assert!(text.contains("HardwareScope evidence bundle"));
        let html = bundle.render_html();
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert"));
        let csv = bundle.render_csv();
        assert!(csv.contains("'=HYPERLINK"));
    }

    #[test]
    fn imported_firmware_text_cannot_inject_html_or_control_characters() {
        const SCRIPT: &str = "<script>alert(1)</script>";
        let discrepancy = crate::firmware::DiscrepancyRow {
            field: SCRIPT.into(),
            local: Some(SCRIPT.into()),
            imported: Some(SCRIPT.into()),
            class: crate::firmware::DiscrepancyClass::Different,
            explanation: SCRIPT.into(),
        };
        let bundle = EvidenceBundle::new(
            EvidencePayload {
                firmware: Some(FirmwareEvidence {
                    discrepancies: vec![discrepancy],
                    ..FirmwareEvidence::default()
                }),
                ..EvidencePayload::default()
            },
            0,
            "1.2.0",
            BundlePrivacy::default(),
        )
        .unwrap();
        let html = bundle.render_html();
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>"), "{html}");

        let escape = "\u{1b}[2J".to_string();
        let mut firmware = bundle.payload.firmware.clone().unwrap();
        firmware.validate().unwrap();
        firmware.discrepancies[0].imported = Some(escape.clone());
        assert!(firmware.validate().is_err());
        firmware.discrepancies.clear();
        firmware.revisions.push(crate::firmware::FirmwareRevision {
            id: 1,
            platform_identity: "board".into(),
            revision_label: escape,
            first_observed_ms: 0,
            last_observed_ms: 0,
            observation_count: 1,
            previous_revision: None,
            transition_uncertain_start_ms: None,
            transition_uncertain_end_ms: None,
        });
        assert!(firmware.validate().is_err());
    }

    #[test]
    fn energy_domains_are_reported_and_escaped() {
        use crate::energy::{Measurement, MeasurementDomain, MeasurementProvenance};

        let measurements: Vec<Measurement> = [0, 60_000]
            .into_iter()
            .map(|at_ms| {
                Measurement::power(
                    MeasurementDomain::gpu("<b>card0</b>"),
                    Some(20.0),
                    at_ms,
                    MeasurementProvenance::new("test", "test", None),
                )
            })
            .collect();
        let profiles = crate::energy_profile::build_energy_profiles(&measurements, 60_000);
        let bundle = EvidenceBundle::new(
            EvidencePayload {
                diagnostics: Some(DiagnosticEvidence::default().with_energy(&profiles)),
                ..EvidencePayload::default()
            },
            0,
            "1.2.0",
            BundlePrivacy::default(),
        )
        .unwrap();
        let text = bundle.render_text();
        assert!(
            text.contains("mean 20.00 W · peak 20.00 W · energy 1200 J · coverage 100.0 %"),
            "{text}"
        );
        let html = bundle.render_html();
        assert!(html.contains("&lt;b&gt;card0"));
        assert!(!html.contains("<b>card0"));
    }

    #[test]
    fn missing_evidence_references_are_rejected() {
        let anomaly = AnomalyEvent {
            id: "anomaly:test".to_string(),
            metric: "cpu.temp".to_string(),
            component: Some("cpu0".to_string()),
            sensor_id: None,
            detected_at_ms: 1_000,
            baseline: BaselineWindow {
                samples: 10,
                start_ms: Some(0),
                end_ms: Some(900),
                mean_interval_ms: Some(1000),
            },
            baseline_value: 50.0,
            observed_value: 80.0,
            deviation: 30.0,
            score: 3.0,
            method: DetectionMethod::RobustZScore,
            severity: crate::anomaly::AnomalySeverity::Warning,
            supporting_samples: 2,
            duration_ms: 1_000,
            limitations: Vec::new(),
            recovery: RecoveryStatus::Active,
        };
        let mut diagnosis = Diagnosis::new(
            "investigation.diagnosis.test",
            crate::incident::EvidenceClass::PlausibleHypothesis,
            IncidentSeverity::Warning,
        );
        diagnosis
            .supporting_evidence
            .push("evidence:missing".to_string());
        let payload = EvidencePayload {
            anomalies: vec![anomaly],
            diagnoses: vec![diagnosis],
            ..EvidencePayload::default()
        };
        assert!(matches!(
            EvidenceBundle::new(payload, 0, "0.7.0", BundlePrivacy::default()),
            Err(EvidenceError::Invalid(_))
        ));
    }
}
