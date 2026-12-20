//! Persistent cross-domain investigation hypotheses.
//!
//! An analyst-authored hypothesis links evidence from incidents, firmware
//! observations, imported FirmwareScope metadata, benchmarks and campaigns.
//! Every link states whether it supports, contradicts or merely contextualizes
//! the hypothesis. Links are evidence, never proof: the engine reports counts
//! and explicit missing/unverified references instead of inferring causation.
//!
//! Hypotheses are pure data. Creating or importing one cannot execute code,
//! change agent policy or authorize a benchmark.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::storage::Storage;

/// Current hypothesis format.
pub const FORMAT_VERSION: u32 = 1;
/// Maximum evidence links per hypothesis.
pub const MAX_LINKS: usize = 64;
/// Maximum hypotheses stored per incident.
pub const MAX_HYPOTHESES_PER_INCIDENT: usize = 200;
/// Maximum title length.
pub const MAX_TITLE: usize = 256;
/// Maximum statement or notes length.
pub const MAX_TEXT: usize = 8_192;
/// Maximum label or note on one link.
pub const MAX_LINK_TEXT: usize = 2_048;
/// Maximum serialized hypothesis size.
pub const MAX_HYPOTHESIS_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HypothesisError {
    #[error("hypothesis is malformed: {0}")]
    Malformed(String),
    #[error("hypothesis has too many evidence links ({0}, maximum {MAX_LINKS})")]
    TooManyLinks(usize),
    #[error("hypothesis exceeds the {MAX_HYPOTHESIS_BYTES} byte limit")]
    TooLarge,
    #[error("duplicate evidence link {0:?}")]
    DuplicateLink(String),
    #[error("confirmed hypotheses require supporting evidence")]
    ConfirmedWithoutSupport,
    #[error("refuted hypotheses require contradicting evidence")]
    RefutedWithoutContradiction,
}

/// Kind of linked evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    IncidentEvent,
    FirmwareObservation,
    FirmwareImport,
    BenchmarkResult,
    BenchmarkRequest,
    CampaignStep,
    Anomaly,
    Diagnosis,
    AnalystNote,
}

impl EvidenceKind {
    pub const ALL: [Self; 9] = [
        Self::IncidentEvent,
        Self::FirmwareObservation,
        Self::FirmwareImport,
        Self::BenchmarkResult,
        Self::BenchmarkRequest,
        Self::CampaignStep,
        Self::Anomaly,
        Self::Diagnosis,
        Self::AnalystNote,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IncidentEvent => "incident_event",
            Self::FirmwareObservation => "firmware_observation",
            Self::FirmwareImport => "firmware_import",
            Self::BenchmarkResult => "benchmark_result",
            Self::BenchmarkRequest => "benchmark_request",
            Self::CampaignStep => "campaign_step",
            Self::Anomaly => "anomaly",
            Self::Diagnosis => "diagnosis",
            Self::AnalystNote => "analyst_note",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// Coarse provenance class shown next to every link.
    pub fn domain(self) -> &'static str {
        match self {
            Self::FirmwareObservation | Self::IncidentEvent | Self::Anomaly => "local_observation",
            Self::FirmwareImport => "imported_metadata",
            Self::BenchmarkResult | Self::BenchmarkRequest | Self::CampaignStep => {
                "benchmark_metadata"
            }
            Self::Diagnosis => "derived_interpretation",
            Self::AnalystNote => "analyst_authored",
        }
    }
}

/// Relationship of one evidence item to the hypothesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relationship {
    Supporting,
    Contradicting,
    Contextual,
}

impl Relationship {
    pub const ALL: [Self; 3] = [Self::Supporting, Self::Contradicting, Self::Contextual];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supporting => "supporting",
            Self::Contradicting => "contradicting",
            Self::Contextual => "contextual",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|relationship| relationship.as_str() == value)
    }
}

/// One linked evidence item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceLink {
    pub kind: EvidenceKind,
    /// Identifier inside the respective store.
    pub reference: String,
    pub relationship: Relationship,
    #[serde(default)]
    pub at_ms: Option<u64>,
    /// Short analyst-facing label (never a secret).
    #[serde(default)]
    pub label: String,
    /// Analyst note explaining the relationship.
    #[serde(default)]
    pub note: String,
}

impl EvidenceLink {
    /// Stable key used for duplicate detection.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.reference)
    }
}

/// Analyst assessment plus the status derived from links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HypothesisStatus {
    Open,
    Supported,
    Contradicted,
    Inconclusive,
    Confirmed,
    Refuted,
}

impl HypothesisStatus {
    pub const ALL: [Self; 6] = [
        Self::Open,
        Self::Supported,
        Self::Contradicted,
        Self::Inconclusive,
        Self::Confirmed,
        Self::Refuted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Supported => "supported",
            Self::Contradicted => "contradicted",
            Self::Inconclusive => "inconclusive",
            Self::Confirmed => "confirmed",
            Self::Refuted => "refuted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }
}

/// Evidence counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkCounts {
    pub supporting: usize,
    pub contradicting: usize,
    pub contextual: usize,
}

impl LinkCounts {
    pub fn total(self) -> usize {
        self.supporting + self.contradicting + self.contextual
    }
}

/// Derive a status from links. Analyst confirmation is never automatic.
pub fn derived_status(links: &[EvidenceLink]) -> HypothesisStatus {
    let counts = count_links(links);
    if counts.supporting == 0 && counts.contradicting == 0 {
        HypothesisStatus::Open
    } else if counts.supporting > 0 && counts.contradicting == 0 {
        HypothesisStatus::Supported
    } else if counts.contradicting > 0 && counts.supporting == 0 {
        HypothesisStatus::Contradicted
    } else {
        HypothesisStatus::Inconclusive
    }
}

pub fn count_links(links: &[EvidenceLink]) -> LinkCounts {
    let mut counts = LinkCounts::default();
    for link in links {
        match link.relationship {
            Relationship::Supporting => counts.supporting += 1,
            Relationship::Contradicting => counts.contradicting += 1,
            Relationship::Contextual => counts.contextual += 1,
        }
    }
    counts
}

/// Analyst-authored hypothesis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hypothesis {
    pub format_version: u32,
    pub id: String,
    /// External incident identifier this hypothesis belongs to.
    pub incident_id: String,
    pub title: String,
    pub statement: String,
    pub status: HypothesisStatus,
    pub author: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub links: Vec<EvidenceLink>,
    #[serde(default)]
    pub notes: String,
}

impl Hypothesis {
    /// Validate bounds and semantics before persistence.
    pub fn validate(&self) -> Result<(), HypothesisError> {
        if self.format_version != FORMAT_VERSION {
            return Err(HypothesisError::Malformed(format!(
                "unsupported format version {}",
                self.format_version
            )));
        }
        if !token(&self.id, 128) {
            return Err(HypothesisError::Malformed("invalid hypothesis id".into()));
        }
        if !token(&self.incident_id, 128) {
            return Err(HypothesisError::Malformed("invalid incident id".into()));
        }
        if self.title.trim().is_empty() || self.title.len() > MAX_TITLE {
            return Err(HypothesisError::Malformed("invalid title".into()));
        }
        if self.statement.len() > MAX_TEXT {
            return Err(HypothesisError::Malformed("statement is too long".into()));
        }
        if self.author.len() > 128 || self.notes.len() > MAX_TEXT {
            return Err(HypothesisError::Malformed(
                "author or notes are too long".into(),
            ));
        }
        if self.links.len() > MAX_LINKS {
            return Err(HypothesisError::TooManyLinks(self.links.len()));
        }
        let mut keys = BTreeSet::new();
        for link in &self.links {
            if !token(&link.reference, 256) {
                return Err(HypothesisError::Malformed(format!(
                    "invalid evidence reference {:?}",
                    link.reference
                )));
            }
            if link.label.len() > MAX_LINK_TEXT || link.note.len() > MAX_LINK_TEXT {
                return Err(HypothesisError::Malformed(
                    "evidence text is too long".into(),
                ));
            }
            if !keys.insert(link.key()) {
                return Err(HypothesisError::DuplicateLink(link.key()));
            }
        }
        let counts = count_links(&self.links);
        if self.status == HypothesisStatus::Confirmed && counts.supporting == 0 {
            return Err(HypothesisError::ConfirmedWithoutSupport);
        }
        if self.status == HypothesisStatus::Refuted && counts.contradicting == 0 {
            return Err(HypothesisError::RefutedWithoutContradiction);
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|error| HypothesisError::Malformed(error.to_string()))?;
        if bytes.len() > MAX_HYPOTHESIS_BYTES {
            return Err(HypothesisError::TooLarge);
        }
        Ok(())
    }

    pub fn counts(&self) -> LinkCounts {
        count_links(&self.links)
    }

    pub fn derived_status(&self) -> HypothesisStatus {
        derived_status(&self.links)
    }

    /// Add one link and re-derive an unconfirmed status.
    pub fn add_link(&mut self, link: EvidenceLink, at_ms: u64) -> Result<(), HypothesisError> {
        if self
            .links
            .iter()
            .any(|existing| existing.key() == link.key())
        {
            return Err(HypothesisError::DuplicateLink(link.key()));
        }
        self.links.push(link);
        if !matches!(
            self.status,
            HypothesisStatus::Confirmed | HypothesisStatus::Refuted
        ) {
            self.status = self.derived_status();
        }
        self.updated_at_ms = at_ms;
        self.validate()
    }

    /// Build an "open" hypothesis from firmware context. The status is derived
    /// and the statement explicitly denies causation.
    pub fn from_firmware_context(
        id: &str,
        incident_id: &str,
        author: &str,
        now_ms: u64,
        observations: &[crate::firmware::FirmwareObservation],
        imports: &[crate::firmware::ImportedFirmwareDocument],
    ) -> Self {
        let mut links = Vec::new();
        for observation in observations.iter().take(MAX_LINKS / 2) {
            links.push(EvidenceLink {
                kind: EvidenceKind::FirmwareObservation,
                reference: observation.id.to_string(),
                relationship: Relationship::Contextual,
                at_ms: Some(observation.collected_at_ms),
                label: format!(
                    "{} firmware {}",
                    observation.platform_identity,
                    observation
                        .firmware_version
                        .as_deref()
                        .unwrap_or("unavailable")
                ),
                note: format!("Source domain: {}", observation.source.as_str()),
            });
        }
        for document in imports.iter().take(MAX_LINKS.saturating_sub(links.len())) {
            links.push(EvidenceLink {
                kind: EvidenceKind::FirmwareImport,
                reference: document.id.to_string(),
                relationship: Relationship::Contextual,
                at_ms: Some(document.imported_at_ms),
                label: format!("{} {}", document.document_type, document.observation_domain),
                note: "Imported metadata is attributed to its source domain.".into(),
            });
        }
        let status = derived_status(&links);
        Self {
            format_version: FORMAT_VERSION,
            id: id.into(),
            incident_id: incident_id.into(),
            title: "Firmware context".into(),
            statement:
                "Firmware observations linked to this incident may be relevant. Temporal proximity does not establish causation."
                    .into(),
            status,
            author: author.into(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            links,
            notes: String::new(),
        }
    }
}

fn token(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// Whether a linked reference could be resolved against local storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionState {
    Available,
    Missing,
    /// The evidence lives in a store this check does not open (for example
    /// the collector database). It is not treated as valid.
    Unverified,
}

/// Resolution result shown next to a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceResolution {
    pub state: ResolutionState,
    pub detail: String,
}

/// Resolve links that can be checked against the local history database.
pub fn resolve_local(storage: &Storage, link: &EvidenceLink) -> EvidenceResolution {
    match link.kind {
        EvidenceKind::FirmwareObservation => {
            let found = storage
                .firmware_observations(None, 10_000)
                .unwrap_or_default()
                .iter()
                .any(|observation| observation.id.to_string() == link.reference);
            resolution(found, "firmware observation")
        }
        EvidenceKind::FirmwareImport => {
            let found = storage
                .firmware_imports(10_000)
                .unwrap_or_default()
                .iter()
                .any(|document| document.id.to_string() == link.reference);
            resolution(found, "imported FirmwareScope document")
        }
        EvidenceKind::BenchmarkResult => {
            let found = storage
                .benchmarks()
                .unwrap_or_default()
                .iter()
                .any(|row| row.id.to_string() == link.reference);
            resolution(found, "benchmark result")
        }
        EvidenceKind::CampaignStep => {
            let found = storage
                .campaigns(10_000)
                .unwrap_or_default()
                .iter()
                .any(|campaign| {
                    campaign.steps.iter().any(|step| {
                        format!("{}:{}", campaign.campaign_id, step.step_id) == link.reference
                    })
                });
            resolution(found, "campaign step")
        }
        EvidenceKind::BenchmarkRequest => EvidenceResolution {
            state: ResolutionState::Unverified,
            detail: "remote benchmark requests live in the collector database".into(),
        },
        EvidenceKind::IncidentEvent | EvidenceKind::Anomaly | EvidenceKind::Diagnosis => {
            EvidenceResolution {
                state: ResolutionState::Unverified,
                detail: "this evidence class has no bounded local id lookup".into(),
            }
        }
        EvidenceKind::AnalystNote => EvidenceResolution {
            state: ResolutionState::Available,
            detail: "analyst-authored context".into(),
        },
    }
}

fn resolution(found: bool, label: &str) -> EvidenceResolution {
    EvidenceResolution {
        state: if found {
            ResolutionState::Available
        } else {
            ResolutionState::Missing
        },
        detail: format!(
            "{label} {}",
            if found { "found" } else { "not found locally" }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(kind: EvidenceKind, reference: &str, relationship: Relationship) -> EvidenceLink {
        EvidenceLink {
            kind,
            reference: reference.into(),
            relationship,
            at_ms: Some(1_000),
            label: "label".into(),
            note: "note".into(),
        }
    }

    fn hypothesis(links: Vec<EvidenceLink>) -> Hypothesis {
        let status = derived_status(&links);
        Hypothesis {
            format_version: FORMAT_VERSION,
            id: "hyp_1".into(),
            incident_id: "inc_1".into(),
            title: "title".into(),
            statement: "statement".into(),
            status,
            author: "analyst".into(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            links,
            notes: String::new(),
        }
    }

    #[test]
    fn status_is_derived_from_evidence_not_assumed() {
        assert_eq!(derived_status(&[]), HypothesisStatus::Open);
        assert_eq!(
            derived_status(&[link(EvidenceKind::Anomaly, "a", Relationship::Supporting)]),
            HypothesisStatus::Supported
        );
        assert_eq!(
            derived_status(&[link(
                EvidenceKind::Anomaly,
                "a",
                Relationship::Contradicting
            )]),
            HypothesisStatus::Contradicted
        );
        assert_eq!(
            derived_status(&[
                link(EvidenceKind::Anomaly, "a", Relationship::Supporting),
                link(EvidenceKind::Anomaly, "b", Relationship::Contradicting),
            ]),
            HypothesisStatus::Inconclusive
        );
        assert_eq!(
            derived_status(&[link(
                EvidenceKind::FirmwareImport,
                "c",
                Relationship::Contextual
            )]),
            HypothesisStatus::Open
        );
    }

    #[test]
    fn validation_is_bounded_and_rejects_ambiguous_links() {
        let mut value = hypothesis(vec![link(
            EvidenceKind::Anomaly,
            "a",
            Relationship::Supporting,
        )]);
        value.validate().unwrap();
        assert_eq!(
            value.add_link(
                link(EvidenceKind::Anomaly, "a", Relationship::Contextual),
                2_000
            ),
            Err(HypothesisError::DuplicateLink("anomaly:a".into()))
        );
        value.links = (0..=MAX_LINKS)
            .map(|index| {
                link(
                    EvidenceKind::Anomaly,
                    &format!("a{index}"),
                    Relationship::Contextual,
                )
            })
            .collect();
        assert!(matches!(
            value.validate(),
            Err(HypothesisError::TooManyLinks(_))
        ));
        let mut value = hypothesis(Vec::new());
        value.status = HypothesisStatus::Confirmed;
        assert_eq!(
            value.validate(),
            Err(HypothesisError::ConfirmedWithoutSupport)
        );
        value.status = HypothesisStatus::Refuted;
        assert_eq!(
            value.validate(),
            Err(HypothesisError::RefutedWithoutContradiction)
        );
    }

    #[test]
    fn domains_keep_observations_and_interpretations_distinct() {
        assert_eq!(
            EvidenceKind::FirmwareObservation.domain(),
            "local_observation"
        );
        assert_eq!(EvidenceKind::FirmwareImport.domain(), "imported_metadata");
        assert_eq!(EvidenceKind::Diagnosis.domain(), "derived_interpretation");
        assert_eq!(EvidenceKind::AnalystNote.domain(), "analyst_authored");
        for kind in EvidenceKind::ALL {
            assert_eq!(EvidenceKind::parse(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn firmware_context_builder_links_without_claiming_causation() {
        let observation = crate::firmware::FirmwareObservation {
            id: 7,
            platform_identity: "acme|board".into(),
            source: crate::firmware::ObservationSource::LocalPhysical,
            source_id: "local".into(),
            collected_at_ms: 1_000,
            firmware_vendor: Some("Acme".into()),
            firmware_version: Some("1.0".into()),
            firmware_revision: None,
            firmware_date: None,
            system_manufacturer: None,
            system_product: None,
            board_manufacturer: None,
            board_product: None,
            board_version: None,
            architecture: None,
            document_sha256: None,
        };
        let value = Hypothesis::from_firmware_context(
            "hyp_1",
            "inc_1",
            "analyst",
            2_000,
            &[observation],
            &[],
        );
        value.validate().unwrap();
        assert_eq!(value.links.len(), 1);
        assert_eq!(value.links[0].kind, EvidenceKind::FirmwareObservation);
        assert_eq!(value.status, HypothesisStatus::Open);
        assert!(value.statement.contains("does not establish causation"));
    }

    #[test]
    fn local_resolution_reports_missing_instead_of_guessing() {
        let storage = Storage::in_memory().unwrap();
        let resolution = resolve_local(
            &storage,
            &link(
                EvidenceKind::FirmwareObservation,
                "999",
                Relationship::Contextual,
            ),
        );
        assert_eq!(resolution.state, ResolutionState::Missing);
        let resolution = resolve_local(
            &storage,
            &link(
                EvidenceKind::BenchmarkRequest,
                "req_1",
                Relationship::Contextual,
            ),
        );
        assert_eq!(resolution.state, ResolutionState::Unverified);
        let resolution = resolve_local(
            &storage,
            &link(EvidenceKind::AnalystNote, "note", Relationship::Contextual),
        );
        assert_eq!(resolution.state, ResolutionState::Available);
    }
}
