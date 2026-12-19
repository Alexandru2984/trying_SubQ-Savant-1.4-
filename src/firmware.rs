//! Hardware/firmware observation domain.
//!
//! Observations from different sources are kept distinct: a local physical
//! reading, a remote agent report, an imported FirmwareScope document, a
//! synthetic fixture and an analyst interpretation are never merged into one
//! undifferentiated "fact". Platform identity uses only non-sensitive DMI
//! fields, never serial numbers or UUIDs.

use serde::{Deserialize, Serialize};

use crate::exchange::ExchangeDocument;
use crate::model::snapshot::Inventory;

/// Platform identity used when the system exposes nothing.
pub const UNKNOWN_PLATFORM: &str = "unknown-platform";

/// Where an observation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    /// Actual local read-only hardware collection.
    LocalPhysical,
    /// Local collection while running inside a VM/container.
    LocalVirtual,
    /// Telemetry reported by an authenticated remote agent.
    RemoteAgent,
    /// Metadata imported from a FirmwareScope exchange document.
    ImportedFirmwareScope,
    /// Deterministic test/synthetic data.
    SyntheticFixture,
    /// Operator-supplied metadata.
    UserMetadata,
    /// Analyst-authored interpretation, not an observation.
    AnalystDerived,
}

impl ObservationSource {
    pub const ALL: [Self; 7] = [
        Self::LocalPhysical,
        Self::LocalVirtual,
        Self::RemoteAgent,
        Self::ImportedFirmwareScope,
        Self::SyntheticFixture,
        Self::UserMetadata,
        Self::AnalystDerived,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalPhysical => "local_physical",
            Self::LocalVirtual => "local_virtual",
            Self::RemoteAgent => "remote_agent",
            Self::ImportedFirmwareScope => "imported_firmwarescope",
            Self::SyntheticFixture => "synthetic_fixture",
            Self::UserMetadata => "user_metadata",
            Self::AnalystDerived => "analyst_derived",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|source| source.as_str() == value)
    }

    /// Whether values from this source describe real hardware directly.
    pub fn is_direct_observation(self) -> bool {
        matches!(self, Self::LocalPhysical | Self::RemoteAgent)
    }

    pub fn is_physical(self) -> bool {
        matches!(self, Self::LocalPhysical | Self::RemoteAgent)
    }
}

/// Derive a stable, non-sensitive platform identity from DMI fields.
pub fn platform_identity(inventory: &Inventory) -> String {
    let parts: Vec<String> = [
        inventory.dmi.system_vendor.as_deref(),
        inventory.dmi.system_model.as_deref(),
        inventory.dmi.board_vendor.as_deref(),
        inventory.dmi.board_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(normalize)
    .filter(|part| !part.is_empty())
    .collect();
    if parts.is_empty() {
        UNKNOWN_PLATFORM.to_string()
    } else {
        parts.join("|")
    }
}

/// Same identity from exchange platform metadata.
pub fn platform_identity_from_exchange(document: &ExchangeDocument) -> String {
    let identity = document.payload.get("identity");
    let parts: Vec<String> = [
        identity.and_then(|value| value.get("manufacturer")),
        identity.and_then(|value| value.get("productName")),
        identity.and_then(|value| value.get("boardManufacturer")),
        identity.and_then(|value| value.get("boardProduct")),
    ]
    .into_iter()
    .flatten()
    .filter_map(serde_json::Value::as_str)
    .map(normalize)
    .filter(|part| !part.is_empty())
    .collect();
    if parts.is_empty() {
        UNKNOWN_PLATFORM.to_string()
    } else {
        parts.join("|")
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase().chars().take(128).collect()
}

/// One recorded platform/firmware observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirmwareObservation {
    pub id: i64,
    pub platform_identity: String,
    pub source: ObservationSource,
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
    /// Exchange document digest when the observation came from one.
    pub document_sha256: Option<String>,
}

impl FirmwareObservation {
    /// Build a real local observation from inventory.
    pub fn from_inventory(inventory: &Inventory, collected_at_ms: u64) -> Self {
        let virtualized = inventory.os.virtualization.is_some() || inventory.os.container.is_some();
        Self {
            id: 0,
            platform_identity: platform_identity(inventory),
            source: if virtualized {
                ObservationSource::LocalVirtual
            } else {
                ObservationSource::LocalPhysical
            },
            source_id: "hardwarescope-local".into(),
            collected_at_ms,
            firmware_vendor: inventory.dmi.bios_vendor.clone(),
            firmware_version: inventory.dmi.bios_version.clone(),
            firmware_revision: inventory.dmi.bios_date.clone(),
            firmware_date: inventory.dmi.bios_date.clone(),
            system_manufacturer: inventory.dmi.system_vendor.clone(),
            system_product: inventory.dmi.system_model.clone(),
            board_manufacturer: inventory.dmi.board_vendor.clone(),
            board_product: inventory.dmi.board_name.clone(),
            board_version: inventory.dmi.board_version.clone(),
            architecture: Some(inventory.os.architecture.clone()),
            document_sha256: None,
        }
    }

    /// Best revision label, keeping absence explicit.
    pub fn revision_label(&self) -> Option<&str> {
        self.firmware_version
            .as_deref()
            .or(self.firmware_revision.as_deref())
    }
}

/// One row of longitudinal revision history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareRevision {
    pub id: i64,
    pub platform_identity: String,
    pub revision_label: String,
    pub first_observed_ms: u64,
    pub last_observed_ms: u64,
    pub observation_count: u64,
    pub previous_revision: Option<String>,
    /// Last observation of the previous revision.
    pub transition_uncertain_start_ms: Option<u64>,
    /// First observation of this revision.
    pub transition_uncertain_end_ms: Option<u64>,
}

/// Extend revision history with one observation.
///
/// A changed revision never invents an installation timestamp: the transition
/// is an interval between the last old observation and the first new one.
pub fn merge_revision(
    existing: Option<&FirmwareRevision>,
    latest_other: Option<&FirmwareRevision>,
    platform: &str,
    label: &str,
    observed_at_ms: u64,
) -> FirmwareRevision {
    match existing {
        Some(revision) => FirmwareRevision {
            first_observed_ms: revision.first_observed_ms.min(observed_at_ms),
            last_observed_ms: revision.last_observed_ms.max(observed_at_ms),
            observation_count: revision.observation_count.saturating_add(1),
            ..revision.clone()
        },
        None => FirmwareRevision {
            id: 0,
            platform_identity: platform.into(),
            revision_label: label.into(),
            first_observed_ms: observed_at_ms,
            last_observed_ms: observed_at_ms,
            observation_count: 1,
            previous_revision: latest_other.map(|revision| revision.revision_label.clone()),
            transition_uncertain_start_ms: latest_other.map(|revision| revision.last_observed_ms),
            transition_uncertain_end_ms: latest_other.map(|_| observed_at_ms),
        },
    }
}

/// An imported FirmwareScope document record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedFirmwareDocument {
    pub id: i64,
    pub imported_at_ms: u64,
    pub source_name: String,
    pub source_version: String,
    pub document_id: String,
    pub document_type: String,
    pub observation_domain: String,
    pub contract_version: u32,
    pub contract_minor: u32,
    pub document_sha256: String,
    pub file_name: String,
    pub platform_identity: String,
    pub firmware_vendor: Option<String>,
    pub firmware_version: Option<String>,
    pub firmware_revision: Option<String>,
}

/// Result of importing a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    Imported(i64),
    Duplicate(i64),
}

/// How one field compares between local and imported metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscrepancyClass {
    Consistent,
    Different,
    MissingLocal,
    MissingImported,
    Incomparable,
    Ambiguous,
    Unsupported,
}

impl DiscrepancyClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Consistent => "consistent",
            Self::Different => "different",
            Self::MissingLocal => "missing_local",
            Self::MissingImported => "missing_imported",
            Self::Incomparable => "incomparable",
            Self::Ambiguous => "ambiguous",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One row of the comparison matrix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscrepancyRow {
    pub field: String,
    pub local: Option<String>,
    pub imported: Option<String>,
    pub class: DiscrepancyClass,
    pub explanation: String,
}

/// One compared field: name plus accessors for each source.
type FieldAccessor = (
    &'static str,
    fn(&FirmwareObservation) -> Option<String>,
    fn(&ImportedFirmwareDocument) -> Option<String>,
);

/// Compare one local observation with one imported observation.
///
/// Differences are reported neutrally; they are not defects or
/// incompatibilities.
pub fn discrepancy_matrix(
    local: Option<&FirmwareObservation>,
    imported: Option<&ImportedFirmwareDocument>,
) -> Vec<DiscrepancyRow> {
    let fields: [FieldAccessor; 5] = [
        (
            "firmware.vendor",
            |observation| observation.firmware_vendor.clone(),
            |document| document.firmware_vendor.clone(),
        ),
        (
            "firmware.version",
            |observation| observation.firmware_version.clone(),
            |document| document.firmware_version.clone(),
        ),
        (
            "firmware.revision",
            |observation| observation.firmware_revision.clone(),
            |document| document.firmware_revision.clone(),
        ),
        (
            "platform.identity",
            |observation| Some(observation.platform_identity.clone()),
            |document| Some(document.platform_identity.clone()),
        ),
        (
            "observation.domain",
            |observation| Some(observation.source.as_str().into()),
            |document| Some(document.observation_domain.clone()),
        ),
    ];
    let mut rows = Vec::new();
    for (field, local_value, imported_value) in fields {
        let local = local
            .and_then(local_value)
            .filter(|value| !value.is_empty());
        let imported = imported
            .and_then(imported_value)
            .filter(|value| !value.is_empty());
        let (class, explanation) = match (&local, &imported) {
            (None, None) => (
                DiscrepancyClass::Unsupported,
                "Neither source reports this field.",
            ),
            (Some(_), None) => (
                DiscrepancyClass::MissingImported,
                "The imported document does not report this field.",
            ),
            (None, Some(_)) => (
                DiscrepancyClass::MissingLocal,
                "The local observation does not report this field.",
            ),
            (Some(left), Some(right)) => {
                let normalized_left = left.trim().to_lowercase();
                let normalized_right = right.trim().to_lowercase();
                let domain_mismatch = field == "observation.domain"
                    && local_domain_is_physical(local.as_deref())
                    && !imported_domain_is_physical(imported.as_deref());
                if domain_mismatch {
                    (
                        DiscrepancyClass::Incomparable,
                        "Physical local evidence cannot be equated with imported virtual/synthetic metadata.",
                    )
                } else if field == "platform.identity" && normalized_left != normalized_right {
                    (
                        DiscrepancyClass::Different,
                        "Platform identity strings differ; a manual association needs recorded provenance.",
                    )
                } else if normalized_left == normalized_right {
                    (
                        DiscrepancyClass::Consistent,
                        "Both sources report the same value.",
                    )
                } else if field == "firmware.version" {
                    (
                        DiscrepancyClass::Different,
                        "Version strings differ; they are not assumed to be ordered or globally unique.",
                    )
                } else {
                    (
                        DiscrepancyClass::Different,
                        "Values differ; this is not automatically a defect.",
                    )
                }
            }
        };
        rows.push(DiscrepancyRow {
            field: field.into(),
            local,
            imported,
            class,
            explanation: explanation.into(),
        });
    }
    rows
}

fn local_domain_is_physical(source: Option<&str>) -> bool {
    matches!(source, Some("local_physical") | Some("remote_agent"))
}

fn imported_domain_is_physical(domain: Option<&str>) -> bool {
    matches!(domain, Some("physical_hardware_observation"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(source: ObservationSource) -> FirmwareObservation {
        FirmwareObservation {
            id: 1,
            platform_identity: "acme|board|x|y".into(),
            source,
            source_id: "s".into(),
            collected_at_ms: 1_000,
            firmware_vendor: Some("Acme".into()),
            firmware_version: Some("1.0".into()),
            firmware_revision: Some("R1".into()),
            firmware_date: Some("2026-01-01".into()),
            system_manufacturer: Some("Acme".into()),
            system_product: Some("Board".into()),
            board_manufacturer: Some("Acme".into()),
            board_product: Some("X".into()),
            board_version: Some("1".into()),
            architecture: Some("x86_64".into()),
            document_sha256: None,
        }
    }

    fn imported(domain: &str) -> ImportedFirmwareDocument {
        ImportedFirmwareDocument {
            id: 1,
            imported_at_ms: 2_000,
            source_name: "FirmwareScope".into(),
            source_version: "0.9.0".into(),
            document_id: "doc".into(),
            document_type: "platform_inventory".into(),
            observation_domain: domain.into(),
            contract_version: 1,
            contract_minor: 0,
            document_sha256: "a".repeat(64),
            file_name: "doc.json".into(),
            platform_identity: "acme|board|x|y".into(),
            firmware_vendor: Some("Acme".into()),
            firmware_version: Some("2.0".into()),
            firmware_revision: Some("R2".into()),
        }
    }

    #[test]
    fn platform_identity_uses_no_serials() {
        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("ACME".into());
        inventory.dmi.system_model = Some("Board 1".into());
        let identity = platform_identity(&inventory);
        assert_eq!(identity, "acme|board 1");
        assert!(!identity.contains("serial"));
        assert_eq!(platform_identity(&Inventory::default()), UNKNOWN_PLATFORM);
    }

    #[test]
    fn local_source_classification_distinguishes_virtual() {
        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("QEMU".into());
        assert_eq!(
            FirmwareObservation::from_inventory(&inventory, 1).source,
            ObservationSource::LocalPhysical
        );
        inventory.os.virtualization = Some("kvm".into());
        assert_eq!(
            FirmwareObservation::from_inventory(&inventory, 1).source,
            ObservationSource::LocalVirtual
        );
    }

    #[test]
    fn revision_changes_record_an_uncertain_transition() {
        let first = merge_revision(None, None, "p", "1.0", 1_000);
        assert_eq!(first.previous_revision, None);
        let extended = merge_revision(Some(&first), None, "p", "1.0", 2_000);
        assert_eq!(extended.observation_count, 2);
        assert_eq!(extended.last_observed_ms, 2_000);
        let second = merge_revision(None, Some(&extended), "p", "2.0", 5_000);
        assert_eq!(second.previous_revision.as_deref(), Some("1.0"));
        assert_eq!(second.transition_uncertain_start_ms, Some(2_000));
        assert_eq!(second.transition_uncertain_end_ms, Some(5_000));
        assert_eq!(second.first_observed_ms, 5_000);
    }

    #[test]
    fn discrepancy_matrix_is_neutral_and_domain_aware() {
        let local = observation(ObservationSource::LocalPhysical);
        let rows = discrepancy_matrix(Some(&local), Some(&imported("synthetic_fixture")));
        let domain = rows
            .iter()
            .find(|row| row.field == "observation.domain")
            .unwrap();
        assert_eq!(domain.class, DiscrepancyClass::Incomparable);
        let version = rows
            .iter()
            .find(|row| row.field == "firmware.version")
            .unwrap();
        assert_eq!(version.class, DiscrepancyClass::Different);
        assert!(!version.explanation.contains("defect"));
        let rows = discrepancy_matrix(
            Some(&local),
            Some(&imported("physical_hardware_observation")),
        );
        assert!(
            rows.iter()
                .all(|row| row.class != DiscrepancyClass::Incomparable)
        );
    }

    #[test]
    fn missing_fields_are_explicit() {
        let mut local = observation(ObservationSource::LocalPhysical);
        local.firmware_version = None;
        let rows = discrepancy_matrix(
            Some(&local),
            Some(&imported("physical_hardware_observation")),
        );
        let version = rows
            .iter()
            .find(|row| row.field == "firmware.version")
            .unwrap();
        assert_eq!(version.class, DiscrepancyClass::MissingLocal);
        let rows = discrepancy_matrix(None, None);
        assert!(
            rows.iter()
                .all(|row| row.class == DiscrepancyClass::Unsupported)
        );
    }
}
