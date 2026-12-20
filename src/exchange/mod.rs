//! HardwareScope/FirmwareScope metadata exchange contract v1.
//!
//! This is an independent Rust implementation of the contract published by
//! FirmwareScope 0.9.0 at commit `665fcae` (`docs/interoperability.md`,
//! `schemas/interop/hardwarescope-exchange-v1.schema.json` and the interop
//! fixtures). FirmwareScope's C++ validator is authoritative for semantics;
//! this module mirrors the documented rules and records where it is stricter
//! or less complete.
//!
//! The contract is metadata-only. Imported documents are untrusted data: they
//! are bounded before parsing and can never execute commands or change
//! infrastructure.

pub mod firmware_metadata;
pub mod observe;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Exchange schema identifier.
pub const SCHEMA: &str = "firmwarescope.hardwarescope.exchange.v1";
/// Legacy schema accepted for in-memory conversion.
pub const LEGACY_SCHEMA: &str = "firmwarescope.lab.hardware-scope-observation.v1";
/// Contract major version.
pub const CONTRACT_VERSION: u32 = 1;
/// Contract minor version implemented here.
pub const CONTRACT_MINOR: u32 = 0;
/// Maximum document size (16 MiB).
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
/// Maximum JSON depth.
pub const MAX_DEPTH: usize = 32;
/// Maximum JSON nodes.
pub const MAX_NODES: usize = 60_000;
/// Maximum single string length.
pub const MAX_STRING: usize = 64 * 1024;

/// Stable diagnostic severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// Structured validation diagnostic with a stable code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub field: String,
    pub message: String,
}

impl Diagnostic {
    fn error(code: &str, field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            code: code.to_string(),
            field: field.into(),
            message: message.into(),
        }
    }

    fn warning(code: &str, field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            code: code.to_string(),
            field: field.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "[{}] {}: {}",
            self.code, self.field, self.message
        )
    }
}

/// Document types in contract v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentType {
    FirmwareIdentity,
    PlatformInventory,
    AcpiObservations,
    SmbiosObservations,
    FirmwareRevisionObservations,
    TelemetryWindow,
    BenchmarkMetadata,
    IncidentSummary,
    VirtualLaboratoryObservation,
    EvidenceReferences,
}

impl DocumentType {
    pub const ALL: [Self; 10] = [
        Self::FirmwareIdentity,
        Self::PlatformInventory,
        Self::AcpiObservations,
        Self::SmbiosObservations,
        Self::FirmwareRevisionObservations,
        Self::TelemetryWindow,
        Self::BenchmarkMetadata,
        Self::IncidentSummary,
        Self::VirtualLaboratoryObservation,
        Self::EvidenceReferences,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirmwareIdentity => "firmware_identity",
            Self::PlatformInventory => "platform_inventory",
            Self::AcpiObservations => "acpi_observations",
            Self::SmbiosObservations => "smbios_observations",
            Self::FirmwareRevisionObservations => "firmware_revision_observations",
            Self::TelemetryWindow => "telemetry_window",
            Self::BenchmarkMetadata => "benchmark_metadata",
            Self::IncidentSummary => "incident_summary",
            Self::VirtualLaboratoryObservation => "virtual_laboratory_observation",
            Self::EvidenceReferences => "evidence_references",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// Required capability announced by this document type.
    pub fn feature(self) -> &'static str {
        match self {
            Self::FirmwareIdentity => "firmware.identity",
            Self::PlatformInventory => "platform.inventory",
            Self::AcpiObservations => "acpi.observations",
            Self::SmbiosObservations => "smbios.observations",
            Self::FirmwareRevisionObservations => "firmware.revisions",
            Self::TelemetryWindow => "telemetry.windows",
            Self::BenchmarkMetadata => "benchmark.metadata",
            Self::IncidentSummary => "incident.summaries",
            Self::VirtualLaboratoryObservation => "virtual.laboratory",
            Self::EvidenceReferences => "evidence.references",
        }
    }
}

/// Observation domains. Values are never relabelled across domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationDomain {
    StaticArtifact,
    PhysicalHardwareObservation,
    VirtualMachineConfiguration,
    VirtualRuntimeObservation,
    SyntheticFixture,
    ExternalToolResult,
    AnalystInterpretation,
}

impl ObservationDomain {
    pub const ALL: [Self; 7] = [
        Self::StaticArtifact,
        Self::PhysicalHardwareObservation,
        Self::VirtualMachineConfiguration,
        Self::VirtualRuntimeObservation,
        Self::SyntheticFixture,
        Self::ExternalToolResult,
        Self::AnalystInterpretation,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StaticArtifact => "static_artifact",
            Self::PhysicalHardwareObservation => "physical_hardware_observation",
            Self::VirtualMachineConfiguration => "virtual_machine_configuration",
            Self::VirtualRuntimeObservation => "virtual_runtime_observation",
            Self::SyntheticFixture => "synthetic_fixture",
            Self::ExternalToolResult => "external_tool_result",
            Self::AnalystInterpretation => "analyst_interpretation",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|domain| domain.as_str() == value)
    }
}

/// Producer identity in the envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Producer {
    pub name: String,
    pub version: String,
}

/// Capability negotiation lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub optional: Vec<String>,
}

/// Provenance labels preserved verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub source_id: String,
    pub source_kind: String,
    #[serde(default)]
    pub collection_method: Option<String>,
    #[serde(default)]
    pub collected_at: Option<String>,
    #[serde(default)]
    pub synthetic: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

/// Parsed, validated envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub schema: String,
    pub contract_version: u32,
    pub contract_minor: u32,
    pub document_type: DocumentType,
    pub observation_domain: ObservationDomain,
    pub document_id: String,
    pub created_at: String,
    pub producer: Producer,
    pub capabilities: Capabilities,
    pub provenance: Provenance,
}

/// A validated exchange document. Unknown optional fields remain in `raw`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeDocument {
    pub envelope: Envelope,
    pub payload: Value,
    /// Complete original document, including unknown optional fields.
    pub raw: Value,
}

/// Result of validating a document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub document: Option<ExchangeDocument>,
    pub errors: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
}

impl Outcome {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty() && self.document.is_some()
    }

    pub fn error_codes(&self) -> Vec<&str> {
        self.errors
            .iter()
            .map(|error| error.code.as_str())
            .collect()
    }
}

/// Validate an untrusted JSON document with all contract bounds.
pub fn validate_bytes(bytes: &[u8]) -> Outcome {
    let mut outcome = Outcome::default();
    if bytes.len() > MAX_BYTES {
        outcome.errors.push(Diagnostic::error(
            "too_large",
            "$",
            "document exceeds 16 MiB",
        ));
        return outcome;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            outcome.errors.push(Diagnostic::error(
                "invalid_utf8",
                "$",
                "document is not UTF-8",
            ));
            return outcome;
        }
    };
    if text.starts_with('\u{feff}') {
        outcome.errors.push(Diagnostic::error(
            "invalid_utf8",
            "$",
            "UTF-8 BOM is not accepted",
        ));
        return outcome;
    }
    if let Err(error) = check_number_ranges(text) {
        outcome.errors.push(error);
        return outcome;
    }
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            outcome.errors.push(Diagnostic::error(
                "invalid_json",
                "$",
                format!("JSON is malformed: {error}"),
            ));
            return outcome;
        }
    };
    // The legacy virtual-observation schema is accepted for in-memory
    // conversion, exactly like the reference implementation.
    if value.get("schema").and_then(Value::as_str) == Some(LEGACY_SCHEMA) {
        return match convert_legacy_bytes(bytes) {
            Ok(conversion) => {
                let converted = serde_json::to_vec(&conversion.document).unwrap_or_default();
                validate_bytes(&converted)
            }
            Err(error) => {
                outcome.errors.push(error);
                outcome
            }
        };
    }
    validate_value(value, &mut outcome);
    outcome
}

/// Validate an already parsed value (still applies bounds).
pub fn validate_value(value: Value, outcome: &mut Outcome) {
    let mut nodes = 0usize;
    check_bounds(&value, "$", 0, &mut nodes, &mut outcome.errors);
    if !outcome.errors.is_empty() {
        return;
    }
    let envelope = match parse_envelope(&value, outcome) {
        Some(envelope) => envelope,
        None => return,
    };
    if !outcome.errors.is_empty() {
        return;
    }
    let Some(payload) = value.get("payload").and_then(Value::as_object) else {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            "payload",
            "payload object is required",
        ));
        return;
    };
    validate_payload(&envelope, payload, outcome);
    if outcome.errors.is_empty() {
        outcome.document = Some(ExchangeDocument {
            envelope,
            payload: Value::Object(payload.clone()),
            raw: value,
        });
    }
}

fn check_bounds(
    value: &Value,
    path: &str,
    depth: usize,
    nodes: &mut usize,
    errors: &mut Vec<Diagnostic>,
) {
    *nodes += 1;
    if *nodes > MAX_NODES {
        if !errors.iter().any(|error| error.code == "too_many_nodes") {
            errors.push(Diagnostic::error(
                "too_many_nodes",
                "$",
                "document has too many JSON nodes",
            ));
        }
        return;
    }
    if depth > MAX_DEPTH {
        if !errors.iter().any(|error| error.code == "too_deep") {
            errors.push(Diagnostic::error(
                "too_deep",
                path,
                "document nesting is too deep",
            ));
        }
        return;
    }
    match value {
        Value::String(text) => {
            if text.len() > MAX_STRING {
                errors.push(Diagnostic::error(
                    "string_too_long",
                    path,
                    "string exceeds 64 KiB",
                ));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                check_bounds(item, &format!("{path}[{index}]"), depth + 1, nodes, errors);
            }
        }
        Value::Object(object) => {
            for (key, item) in object {
                check_bounds(item, &format!("{path}.{key}"), depth + 1, nodes, errors);
            }
        }
        Value::Number(number) if number.as_f64().is_some_and(|value| !value.is_finite()) => {
            errors.push(Diagnostic::error(
                "invalid_number",
                path,
                "number is not finite",
            ));
        }
        _ => {}
    }
}

fn parse_envelope(value: &Value, outcome: &mut Outcome) -> Option<Envelope> {
    let object = match value.as_object() {
        Some(object) => object,
        None => {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                "$",
                "document must be an object",
            ));
            return None;
        }
    };
    let schema = required_string(object, "schema", "schema", 128, outcome)?;
    if schema != SCHEMA {
        outcome.errors.push(Diagnostic::error(
            "unsupported_schema",
            "schema",
            format!("unsupported schema {schema:?}"),
        ));
        return None;
    }
    let contract_version = required_u64(object, "contractVersion", "contractVersion", outcome)?;
    if contract_version != CONTRACT_VERSION as u64 {
        outcome.errors.push(Diagnostic::error(
            "unsupported_major_version",
            "contractVersion",
            format!("contract major version {contract_version} is not supported"),
        ));
        return None;
    }
    let contract_minor = required_u64(object, "contractMinor", "contractMinor", outcome)?;
    if contract_minor > 999 {
        outcome.errors.push(Diagnostic::error(
            "invalid_value",
            "contractMinor",
            "must be 0..=999",
        ));
    }
    let document_type_text = required_string(object, "documentType", "documentType", 64, outcome)?;
    let document_type = match DocumentType::parse(&document_type_text) {
        Some(kind) => kind,
        None => {
            outcome.errors.push(Diagnostic::error(
                "unsupported_document_type",
                "documentType",
                format!("unknown document type {document_type_text:?}"),
            ));
            return None;
        }
    };
    let domain_text = required_string(
        object,
        "observationDomain",
        "observationDomain",
        96,
        outcome,
    )?;
    let observation_domain = match ObservationDomain::parse(&domain_text) {
        Some(domain) => domain,
        None => {
            outcome.errors.push(Diagnostic::error(
                "invalid_value",
                "observationDomain",
                format!("unknown observation domain {domain_text:?}"),
            ));
            return None;
        }
    };
    let document_id = required_string(object, "documentId", "documentId", 128, outcome)?;
    if !is_token(&document_id, 128) {
        outcome.errors.push(Diagnostic::error(
            "invalid_identifier",
            "documentId",
            "identifier must match [A-Za-z0-9._:-]",
        ));
    }
    let created_at = required_string(object, "createdAt", "createdAt", 64, outcome)?;
    if !valid_timestamp(&created_at) {
        outcome.errors.push(Diagnostic::error(
            "invalid_timestamp",
            "createdAt",
            "timestamp must be strict UTC ISO-8601 ending in Z",
        ));
    }
    let producer = match object.get("producer").and_then(Value::as_object) {
        Some(producer) => Producer {
            name: required_string(producer, "name", "producer.name", 128, outcome)
                .unwrap_or_default(),
            version: required_string(producer, "version", "producer.version", 64, outcome)
                .unwrap_or_default(),
        },
        None => {
            outcome.errors.push(Diagnostic::error(
                "missing_field",
                "producer",
                "producer object is required",
            ));
            Producer {
                name: String::new(),
                version: String::new(),
            }
        }
    };
    let capabilities = parse_capabilities(object, outcome);
    let provenance = parse_provenance(object, outcome)?;
    Some(Envelope {
        schema,
        contract_version: contract_version as u32,
        contract_minor: contract_minor as u32,
        document_type,
        observation_domain,
        document_id,
        created_at,
        producer,
        capabilities,
        provenance,
    })
}

fn parse_capabilities(object: &Map<String, Value>, outcome: &mut Outcome) -> Capabilities {
    let Some(capabilities) = object.get("capabilities") else {
        return Capabilities::default();
    };
    let Some(capabilities) = capabilities.as_object() else {
        outcome.errors.push(Diagnostic::error(
            "wrong_type",
            "capabilities",
            "capabilities must be an object",
        ));
        return Capabilities::default();
    };
    let required = string_array(
        capabilities.get("required"),
        "capabilities.required",
        128,
        96,
        outcome,
    )
    .unwrap_or_default();
    let optional = string_array(
        capabilities.get("optional"),
        "capabilities.optional",
        128,
        96,
        outcome,
    )
    .unwrap_or_default();
    let known = known_features();
    for feature in &required {
        if !known.contains(feature.as_str()) {
            outcome.errors.push(Diagnostic::error(
                "unsupported_feature",
                "capabilities.required",
                format!("required capability {feature:?} is not supported"),
            ));
        }
    }
    for feature in &optional {
        if !known.contains(feature.as_str()) {
            outcome.warnings.push(Diagnostic::warning(
                "unknown_optional_feature",
                "capabilities.optional",
                format!("optional capability {feature:?} was preserved but not interpreted"),
            ));
        }
    }
    Capabilities { required, optional }
}

/// Features this implementation understands.
pub fn known_features() -> BTreeSet<&'static str> {
    let mut features = BTreeSet::new();
    features.insert("exchange.core");
    for kind in DocumentType::ALL {
        features.insert(kind.feature());
    }
    features
}

fn parse_provenance(object: &Map<String, Value>, outcome: &mut Outcome) -> Option<Provenance> {
    let Some(provenance) = object.get("provenance") else {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            "provenance",
            "provenance object is required",
        ));
        return None;
    };
    let Some(provenance) = provenance.as_object() else {
        outcome.errors.push(Diagnostic::error(
            "wrong_type",
            "provenance",
            "provenance must be an object",
        ));
        return None;
    };
    let source_id = required_string(provenance, "sourceId", "provenance.sourceId", 128, outcome)?;
    let source_kind = required_string(
        provenance,
        "sourceKind",
        "provenance.sourceKind",
        64,
        outcome,
    )?;
    let collection_method = optional_string(
        provenance,
        "collectionMethod",
        "provenance.collectionMethod",
        128,
        outcome,
    );
    let collected_at = optional_string(
        provenance,
        "collectedAt",
        "provenance.collectedAt",
        64,
        outcome,
    );
    if let Some(timestamp) = &collected_at
        && !valid_timestamp(timestamp)
    {
        outcome.errors.push(Diagnostic::error(
            "invalid_timestamp",
            "provenance.collectedAt",
            "timestamp must be strict UTC ISO-8601 ending in Z",
        ));
    }
    let synthetic = match provenance.get("synthetic") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                "provenance.synthetic",
                "must be a boolean",
            ));
            false
        }
    };
    let notes = optional_string(provenance, "notes", "provenance.notes", 4096, outcome);
    Some(Provenance {
        source_id,
        source_kind,
        collection_method,
        collected_at,
        synthetic,
        notes,
    })
}

fn validate_payload(envelope: &Envelope, payload: &Map<String, Value>, outcome: &mut Outcome) {
    // Domain/type restrictions from the published contract.
    let domain = envelope.observation_domain;
    if envelope.provenance.synthetic && domain == ObservationDomain::PhysicalHardwareObservation {
        outcome.errors.push(Diagnostic::error(
            "domain_mismatch",
            "observationDomain",
            "synthetic provenance cannot claim a physical hardware observation",
        ));
    }
    let allowed = match envelope.document_type {
        DocumentType::FirmwareIdentity => matches!(
            domain,
            ObservationDomain::StaticArtifact
                | ObservationDomain::SyntheticFixture
                | ObservationDomain::ExternalToolResult
        ),
        DocumentType::PlatformInventory => true,
        DocumentType::AcpiObservations | DocumentType::SmbiosObservations => {
            !matches!(domain, ObservationDomain::AnalystInterpretation)
        }
        DocumentType::FirmwareRevisionObservations => matches!(
            domain,
            ObservationDomain::StaticArtifact
                | ObservationDomain::PhysicalHardwareObservation
                | ObservationDomain::VirtualRuntimeObservation
                | ObservationDomain::SyntheticFixture
                | ObservationDomain::ExternalToolResult
        ),
        DocumentType::TelemetryWindow | DocumentType::BenchmarkMetadata => matches!(
            domain,
            ObservationDomain::PhysicalHardwareObservation
                | ObservationDomain::VirtualRuntimeObservation
                | ObservationDomain::SyntheticFixture
                | ObservationDomain::ExternalToolResult
        ),
        DocumentType::IncidentSummary => true,
        DocumentType::VirtualLaboratoryObservation => matches!(
            domain,
            ObservationDomain::VirtualRuntimeObservation
                | ObservationDomain::VirtualMachineConfiguration
                | ObservationDomain::SyntheticFixture
        ),
        DocumentType::EvidenceReferences => true,
    };
    if !allowed {
        outcome.errors.push(Diagnostic::error(
            "domain_mismatch",
            "observationDomain",
            format!(
                "domain {} is not valid for document type {}",
                domain.as_str(),
                envelope.document_type.as_str()
            ),
        ));
        return;
    }

    match envelope.document_type {
        DocumentType::FirmwareIdentity => validate_firmware_identity(payload, outcome),
        DocumentType::PlatformInventory => validate_platform_inventory(payload, outcome),
        DocumentType::AcpiObservations => validate_acpi(payload, outcome),
        DocumentType::SmbiosObservations => validate_smbios(payload, outcome),
        DocumentType::FirmwareRevisionObservations => validate_revisions(payload, outcome),
        DocumentType::TelemetryWindow => validate_telemetry(payload, outcome),
        DocumentType::BenchmarkMetadata => validate_benchmark(payload, outcome),
        DocumentType::IncidentSummary => validate_incident(payload, &envelope.document_id, outcome),
        DocumentType::VirtualLaboratoryObservation => validate_virtual(payload, outcome),
        DocumentType::EvidenceReferences => validate_references(payload, outcome),
    }
}

fn validate_firmware_identity(payload: &Map<String, Value>, outcome: &mut Outcome) {
    if !sha_field(
        payload,
        "firmwareSha256",
        "payload.firmwareSha256",
        true,
        outcome,
    ) {
        return;
    }
    required_string(payload, "formatKey", "payload.formatKey", 128, outcome);
    required_string(
        payload,
        "parserVersion",
        "payload.parserVersion",
        64,
        outcome,
    );
    optional_string(
        payload,
        "versionLabel",
        "payload.versionLabel",
        256,
        outcome,
    );
    optional_string(
        payload,
        "manufacturer",
        "payload.manufacturer",
        256,
        outcome,
    );
    optional_string(payload, "productName", "payload.productName", 256, outcome);
    optional_string(
        payload,
        "boardProduct",
        "payload.boardProduct",
        256,
        outcome,
    );
}

fn validate_platform_inventory(payload: &Map<String, Value>, outcome: &mut Outcome) {
    timestamp_field(payload, "observedAt", "payload.observedAt", true, outcome);
    let identity = match payload.get("identity").and_then(Value::as_object) {
        Some(identity) => identity,
        None => {
            outcome.errors.push(Diagnostic::error(
                "missing_field",
                "payload.identity",
                "identity object is required",
            ));
            return;
        }
    };
    let manufacturer = identity
        .get("manufacturer")
        .and_then(Value::as_str)
        .unwrap_or("");
    let product = identity
        .get("productName")
        .and_then(Value::as_str)
        .unwrap_or("");
    if manufacturer.is_empty() && product.is_empty() {
        outcome.errors.push(Diagnostic::error(
            "missing_identity",
            "payload.identity",
            "at least a manufacturer or productName is required",
        ));
    }
    for key in [
        "manufacturer",
        "productName",
        "boardManufacturer",
        "boardProduct",
        "boardVersion",
        "firmwareVendor",
        "firmwareVersion",
        "firmwareRevision",
        "systemSerial",
        "systemUuid",
        "hostname",
    ] {
        optional_string(
            identity,
            key,
            &format!("payload.identity.{key}"),
            512,
            outcome,
        );
    }
    sha_field(
        payload,
        "firmwareSha256",
        "payload.firmwareSha256",
        false,
        outcome,
    );
    for key in [
        "missingFields",
        "inferredFields",
        "conflictingFields",
        "redactedFields",
    ] {
        string_array(
            payload.get(key),
            &format!("payload.{key}"),
            256,
            128,
            outcome,
        );
    }
    if let Some(cpu) = payload.get("cpu") {
        if let Some(cpu) = cpu.as_object() {
            optional_string(cpu, "architecture", "payload.cpu.architecture", 64, outcome);
            optional_string(cpu, "model", "payload.cpu.model", 512, outcome);
            optional_number(cpu, "logicalCount", "payload.cpu.logicalCount", outcome);
        } else {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                "payload.cpu",
                "must be an object",
            ));
        }
    }
    if let Some(memory) = payload.get("memory").and_then(Value::as_object) {
        optional_number(memory, "totalMiB", "payload.memory.totalMiB", outcome);
        optional_number(memory, "modules", "payload.memory.modules", outcome);
    }
    let pci = payload.get("pciDevices").and_then(Value::as_array);
    if let Some(pci) = pci {
        if pci.len() > 4096 {
            outcome.errors.push(Diagnostic::error(
                "too_many_items",
                "payload.pciDevices",
                "too many devices",
            ));
        }
        let mut ids = BTreeSet::new();
        for (index, device) in pci.iter().enumerate() {
            let Some(device) = device.as_object() else {
                outcome.errors.push(Diagnostic::error(
                    "wrong_type",
                    format!("payload.pciDevices[{index}]"),
                    "must be an object",
                ));
                continue;
            };
            let id = required_string(
                device,
                "id",
                &format!("payload.pciDevices[{index}].id"),
                128,
                outcome,
            )
            .unwrap_or_default();
            if !ids.insert(id) {
                outcome.errors.push(Diagnostic::error(
                    "duplicate_identifier",
                    format!("payload.pciDevices[{index}].id"),
                    "duplicate PCI device identifier",
                ));
            }
            optional_string(
                device,
                "vendorId",
                &format!("payload.pciDevices[{index}].vendorId"),
                16,
                outcome,
            );
            optional_string(
                device,
                "deviceId",
                &format!("payload.pciDevices[{index}].deviceId"),
                16,
                outcome,
            );
            optional_string(
                device,
                "classCode",
                &format!("payload.pciDevices[{index}].classCode"),
                16,
                outcome,
            );
            optional_string(
                device,
                "description",
                &format!("payload.pciDevices[{index}].description"),
                512,
                outcome,
            );
        }
    }
    validate_acpi_tables(
        payload.get("acpiTables"),
        "payload.acpiTables",
        false,
        outcome,
    );
    validate_smbios_structures(
        payload.get("smbiosStructures"),
        "payload.smbiosStructures",
        false,
        outcome,
    );
}

fn validate_acpi(payload: &Map<String, Value>, outcome: &mut Outcome) {
    if !validate_acpi_tables(payload.get("tables"), "payload.tables", true, outcome) {}
}

fn validate_acpi_tables(
    value: Option<&Value>,
    field: &str,
    required: bool,
    outcome: &mut Outcome,
) -> bool {
    let Some(value) = value else {
        if required {
            outcome.errors.push(Diagnostic::error(
                "missing_field",
                field,
                "ACPI tables are required",
            ));
        }
        return !required;
    };
    let Some(tables) = value.as_array() else {
        outcome
            .errors
            .push(Diagnostic::error("wrong_type", field, "must be an array"));
        return false;
    };
    if required && tables.is_empty() {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            field,
            "at least one table is required",
        ));
    }
    if tables.len() > 4096 {
        outcome.errors.push(Diagnostic::error(
            "too_many_items",
            field,
            "too many tables",
        ));
    }
    for (index, table) in tables.iter().enumerate() {
        let Some(table) = table.as_object() else {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("{field}[{index}]"),
                "must be an object",
            ));
            continue;
        };
        let base = format!("{field}[{index}]");
        match required_string(table, "signature", &format!("{base}.signature"), 4, outcome) {
            Some(signature) if signature.len() == 4 => {}
            Some(_) => outcome.errors.push(Diagnostic::error(
                "invalid_value",
                format!("{base}.signature"),
                "signature must be four characters",
            )),
            None => {}
        }
        optional_number(table, "length", &format!("{base}.length"), outcome);
        if let Some(checksum) = table.get("checksumValid")
            && !checksum.is_boolean()
        {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("{base}.checksumValid"),
                "must be boolean",
            ));
        }
        optional_string(table, "source", &format!("{base}.source"), 128, outcome);
    }
    true
}

fn validate_smbios(payload: &Map<String, Value>, outcome: &mut Outcome) {
    validate_smbios_structures(
        payload.get("structures"),
        "payload.structures",
        true,
        outcome,
    );
}

fn validate_smbios_structures(
    value: Option<&Value>,
    field: &str,
    required: bool,
    outcome: &mut Outcome,
) -> bool {
    let Some(value) = value else {
        if required {
            outcome.errors.push(Diagnostic::error(
                "missing_field",
                field,
                "SMBIOS structures are required",
            ));
        }
        return !required;
    };
    let Some(structures) = value.as_array() else {
        outcome
            .errors
            .push(Diagnostic::error("wrong_type", field, "must be an array"));
        return false;
    };
    if required && structures.is_empty() {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            field,
            "at least one structure is required",
        ));
    }
    if structures.len() > 4096 {
        outcome.errors.push(Diagnostic::error(
            "too_many_items",
            field,
            "too many structures",
        ));
    }
    for (index, structure) in structures.iter().enumerate() {
        let Some(structure) = structure.as_object() else {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("{field}[{index}]"),
                "must be an object",
            ));
            continue;
        };
        let base = format!("{field}[{index}]");
        optional_number(structure, "type", &format!("{base}.type"), outcome);
        optional_string(
            structure,
            "typeName",
            &format!("{base}.typeName"),
            128,
            outcome,
        );
        optional_number(structure, "length", &format!("{base}.length"), outcome);
        string_array(
            structure.get("strings"),
            &format!("{base}.strings"),
            64,
            256,
            outcome,
        );
    }
    true
}

fn validate_revisions(payload: &Map<String, Value>, outcome: &mut Outcome) {
    let Some(revisions) = payload.get("revisions").and_then(Value::as_array) else {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            "payload.revisions",
            "revisions array is required",
        ));
        return;
    };
    if revisions.is_empty() || revisions.len() > 128 {
        outcome.errors.push(Diagnostic::error(
            "invalid_collection_size",
            "payload.revisions",
            "requires 1 to 128 revisions",
        ));
    }
    let mut ids = BTreeSet::new();
    for (index, revision) in revisions.iter().enumerate() {
        let Some(revision) = revision.as_object() else {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("payload.revisions[{index}]"),
                "must be an object",
            ));
            continue;
        };
        let base = format!("payload.revisions[{index}]");
        let id = required_string(revision, "id", &format!("{base}.id"), 128, outcome)
            .unwrap_or_default();
        if !is_token(&id, 128) {
            outcome.errors.push(Diagnostic::error(
                "invalid_identifier",
                format!("{base}.id"),
                "invalid identifier",
            ));
        }
        if !ids.insert(id) {
            outcome.errors.push(Diagnostic::error(
                "duplicate_identifier",
                format!("{base}.id"),
                "duplicate revision id",
            ));
        }
        if !sha_field(
            revision,
            "firmwareSha256",
            &format!("{base}.firmwareSha256"),
            true,
            outcome,
        ) {
            continue;
        }
        timestamp_field(
            revision,
            "observedAt",
            &format!("{base}.observedAt"),
            true,
            outcome,
        );
        let have_revision = revision
            .get("firmwareRevision")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty());
        let have_label = revision
            .get("versionLabel")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty());
        if !have_revision && !have_label {
            outcome.errors.push(Diagnostic::error(
                "missing_identity",
                base,
                "firmwareRevision or versionLabel is required",
            ));
        }
    }
}

fn validate_telemetry(payload: &Map<String, Value>, outcome: &mut Outcome) {
    required_string(payload, "id", "payload.id", 128, outcome);
    let start = timestamp_field(payload, "startedAt", "payload.startedAt", true, outcome);
    let end = timestamp_field(payload, "endedAt", "payload.endedAt", true, outcome);
    if let (Some(start), Some(end)) = (start, end)
        && end < start
    {
        outcome.errors.push(Diagnostic::error(
            "invalid_timestamp",
            "payload.endedAt",
            "ends before it starts",
        ));
    }
    optional_number(payload, "durationMs", "payload.durationMs", outcome);
    optional_number(payload, "sampleCount", "payload.sampleCount", outcome);
    optional_number(payload, "missingSamples", "payload.missingSamples", outcome);
    optional_number(
        payload,
        "coveragePercent",
        "payload.coveragePercent",
        outcome,
    );
    optional_string(payload, "aggregation", "payload.aggregation", 128, outcome);
    if let Some(units) = payload.get("units") {
        match units.as_array() {
            Some(items) => {
                if items.len() > 64 {
                    outcome.errors.push(Diagnostic::error(
                        "collection_too_large",
                        "payload.units",
                        "at most 64 units are accepted",
                    ));
                }
                for (index, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(text) if !text.is_empty() && text.len() <= 32 => {}
                        Some(_) => outcome.errors.push(Diagnostic::error(
                            "invalid_string",
                            format!("payload.units[{index}]"),
                            "must be 1..=32 characters",
                        )),
                        None => outcome.errors.push(Diagnostic::error(
                            "wrong_type",
                            format!("payload.units[{index}]"),
                            "must be a string",
                        )),
                    }
                }
            }
            None => outcome.errors.push(Diagnostic::error(
                "wrong_type",
                "payload.units",
                "must be an array",
            )),
        }
    }
    let Some(metrics) = payload.get("metrics").and_then(Value::as_array) else {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            "payload.metrics",
            "metrics array is required",
        ));
        return;
    };
    if metrics.len() > 128 {
        outcome.errors.push(Diagnostic::error(
            "collection_too_large",
            "payload.metrics",
            "telemetry metrics exceed the contract limit of 128",
        ));
    }
    let mut metric_names = BTreeSet::new();
    for (index, metric) in metrics.iter().enumerate() {
        let Some(metric) = metric.as_object() else {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("payload.metrics[{index}]"),
                "must be an object",
            ));
            continue;
        };
        let base = format!("payload.metrics[{index}]");
        let name = required_string(metric, "name", &format!("{base}.name"), 128, outcome);
        if let Some(name) = name {
            if !is_token(&name, 128) {
                outcome.errors.push(Diagnostic::error(
                    "invalid_identifier",
                    format!("{base}.name"),
                    "metric name must match [A-Za-z0-9._:-]",
                ));
            }
            if !metric_names.insert(name) {
                outcome.errors.push(Diagnostic::error(
                    "duplicate_identifier",
                    format!("{base}.name"),
                    "metric names must be unique",
                ));
            }
        }
        match metric.get("unit") {
            Some(Value::String(unit)) if !unit.is_empty() && unit.len() <= 32 => {}
            Some(Value::String(_)) => outcome.errors.push(Diagnostic::error(
                "invalid_string",
                format!("{base}.unit"),
                "must be 1..=32 characters",
            )),
            Some(_) => outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("{base}.unit"),
                "must be a string",
            )),
            None => outcome.errors.push(Diagnostic::error(
                "missing_field",
                format!("{base}.unit"),
                "is required",
            )),
        }
        for key in ["min", "max", "mean"] {
            optional_number(metric, key, &format!("{base}.{key}"), outcome);
        }
        optional_number(
            metric,
            "sampleCount",
            &format!("{base}.sampleCount"),
            outcome,
        );
    }
}

fn validate_benchmark(payload: &Map<String, Value>, outcome: &mut Outcome) {
    required_string(payload, "id", "payload.id", 128, outcome);
    required_string(payload, "name", "payload.name", 256, outcome);
    timestamp_field(payload, "startedAt", "payload.startedAt", true, outcome);
    timestamp_field(payload, "endedAt", "payload.endedAt", false, outcome);
    if let Some(tool) = payload.get("tool").and_then(Value::as_object) {
        required_string(tool, "name", "payload.tool.name", 128, outcome);
        required_string(tool, "version", "payload.tool.version", 64, outcome);
    } else {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            "payload.tool",
            "tool object is required",
        ));
    }
    if let Some(windows) = payload.get("windows").and_then(Value::as_array) {
        if windows.len() > 128 {
            outcome.errors.push(Diagnostic::error(
                "too_many_items",
                "payload.windows",
                "benchmark windows exceed the contract limit of 128",
            ));
        }
        for (index, window) in windows.iter().enumerate() {
            if let Some(window) = window.as_object() {
                timestamp_field(
                    window,
                    "startedAt",
                    &format!("payload.windows[{index}].startedAt"),
                    false,
                    outcome,
                );
                timestamp_field(
                    window,
                    "endedAt",
                    &format!("payload.windows[{index}].endedAt"),
                    false,
                    outcome,
                );
                optional_number(
                    window,
                    "durationMs",
                    &format!("payload.windows[{index}].durationMs"),
                    outcome,
                );
            }
        }
    }
    if let Some(metrics) = payload.get("metrics").and_then(Value::as_array) {
        if metrics.len() > 128 {
            outcome.errors.push(Diagnostic::error(
                "too_many_items",
                "payload.metrics",
                "benchmark metrics exceed the contract limit of 128",
            ));
        }
        for (index, metric) in metrics.iter().enumerate() {
            if let Some(metric) = metric.as_object() {
                let name = required_string(
                    metric,
                    "name",
                    &format!("payload.metrics[{index}].name"),
                    128,
                    outcome,
                );
                if let Some(name) = name
                    && !is_token(&name, 128)
                {
                    outcome.errors.push(Diagnostic::error(
                        "invalid_identifier",
                        format!("payload.metrics[{index}].name"),
                        "metric name must match [A-Za-z0-9._:-]",
                    ));
                }
                required_string(
                    metric,
                    "unit",
                    &format!("payload.metrics[{index}].unit"),
                    32,
                    outcome,
                );
                optional_number(
                    metric,
                    "value",
                    &format!("payload.metrics[{index}].value"),
                    outcome,
                );
            }
        }
    }
}

fn validate_incident(payload: &Map<String, Value>, document_id: &str, outcome: &mut Outcome) {
    let id = required_string(payload, "id", "payload.id", 128, outcome).unwrap_or_default();
    if !is_token(&id, 128) {
        outcome.errors.push(Diagnostic::error(
            "invalid_identifier",
            "payload.id",
            "invalid identifier",
        ));
    }
    // FirmwareScope keeps payload.id and documentId as distinct namespaces
    // and warns when they differ.
    if !id.is_empty() && id != document_id {
        outcome.warnings.push(Diagnostic::warning(
            "id_mismatch",
            "payload.id",
            "payload.id differs from documentId; both identifiers are retained as distinct namespaces.",
        ));
    }
    required_string(payload, "title", "payload.title", 256, outcome);
    required_string(payload, "severity", "payload.severity", 16, outcome);
    timestamp_field(payload, "startedAt", "payload.startedAt", true, outcome);
    timestamp_field(payload, "endedAt", "payload.endedAt", false, outcome);
    sha_field(
        payload,
        "firmwareSha256",
        "payload.firmwareSha256",
        false,
        outcome,
    );
    string_array(
        payload.get("evidenceRefs"),
        "payload.evidenceRefs",
        256,
        128,
        outcome,
    );
    string_array(
        payload.get("affectedComponents"),
        "payload.affectedComponents",
        256,
        256,
        outcome,
    );
}

fn validate_virtual(payload: &Map<String, Value>, outcome: &mut Outcome) {
    required_string(
        payload,
        "experimentId",
        "payload.experimentId",
        128,
        outcome,
    );
    for key in [
        "firmwareCodeSha256",
        "firmwareVarsSha256",
        "applicationSha256",
    ] {
        sha_field(payload, key, &format!("payload.{key}"), false, outcome);
    }
    if let Some(acpi) = payload.get("acpiTables") {
        validate_acpi_tables(Some(acpi), "payload.acpiTables", false, outcome);
    }
    if let Some(smbios) = payload.get("smbios").and_then(Value::as_object)
        && let Some(structures) = smbios.get("structures")
    {
        validate_smbios_structures(
            Some(structures),
            "payload.smbios.structures",
            false,
            outcome,
        );
    }
}

fn validate_references(payload: &Map<String, Value>, outcome: &mut Outcome) {
    let Some(references) = payload.get("references").and_then(Value::as_array) else {
        outcome.errors.push(Diagnostic::error(
            "missing_field",
            "payload.references",
            "references array is required",
        ));
        return;
    };
    if references.is_empty() || references.len() > 1024 {
        outcome.errors.push(Diagnostic::error(
            "invalid_collection_size",
            "payload.references",
            "requires 1 to 1024 references",
        ));
    }
    let mut ids = BTreeSet::new();
    let mut related: Vec<(String, Vec<String>)> = Vec::new();
    for (index, reference) in references.iter().enumerate() {
        let Some(reference) = reference.as_object() else {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("payload.references[{index}]"),
                "must be an object",
            ));
            continue;
        };
        let base = format!("payload.references[{index}]");
        let id = required_string(reference, "id", &format!("{base}.id"), 128, outcome)
            .unwrap_or_default();
        if !is_token(&id, 128) {
            outcome.errors.push(Diagnostic::error(
                "invalid_identifier",
                format!("{base}.id"),
                "invalid identifier",
            ));
        }
        if !ids.insert(id.clone()) {
            outcome.errors.push(Diagnostic::error(
                "duplicate_identifier",
                format!("{base}.id"),
                "duplicate reference id",
            ));
        }
        required_string(reference, "kind", &format!("{base}.kind"), 64, outcome);
        if let Some(domain) =
            required_string(reference, "domain", &format!("{base}.domain"), 96, outcome)
            && ObservationDomain::parse(&domain).is_none()
        {
            outcome.errors.push(Diagnostic::error(
                "invalid_value",
                format!("{base}.domain"),
                "unknown domain",
            ));
        }
        sha_field(
            reference,
            "sha256",
            &format!("{base}.sha256"),
            false,
            outcome,
        );
        let related_ids = string_array(
            reference.get("relatedIds"),
            &format!("{base}.relatedIds"),
            64,
            128,
            outcome,
        )
        .unwrap_or_default();
        related.push((id, related_ids));
    }
    for (id, related_ids) in related {
        for target in related_ids {
            if !ids.contains(&target) {
                outcome.errors.push(Diagnostic::error(
                    "broken_reference",
                    format!("payload.references[{id}].relatedIds"),
                    format!("related reference {target:?} does not exist"),
                ));
            }
        }
    }
}

// --------------------------------------------------------------- primitives

fn required_string(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    max: usize,
    outcome: &mut Outcome,
) -> Option<String> {
    match object.get(key) {
        Some(Value::String(text)) => {
            if text.is_empty() || text.len() > max {
                outcome.errors.push(Diagnostic::error(
                    "invalid_value",
                    field,
                    format!("must be 1..={max} characters"),
                ));
            } else if text.contains('\0') {
                outcome
                    .errors
                    .push(Diagnostic::error("invalid_value", field, "contains NUL"));
            }
            Some(text.clone())
        }
        Some(_) => {
            outcome
                .errors
                .push(Diagnostic::error("wrong_type", field, "must be a string"));
            None
        }
        None => {
            outcome
                .errors
                .push(Diagnostic::error("missing_field", field, "is required"));
            None
        }
    }
}

fn optional_string(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    max: usize,
    outcome: &mut Outcome,
) -> Option<String> {
    match object.get(key) {
        None => None,
        Some(Value::String(text)) => {
            if text.len() > max {
                outcome.errors.push(Diagnostic::error(
                    "invalid_value",
                    field,
                    format!("longer than {max} characters"),
                ));
            }
            Some(text.clone())
        }
        Some(_) => {
            outcome
                .errors
                .push(Diagnostic::error("wrong_type", field, "must be a string"));
            None
        }
    }
}

fn required_u64(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    outcome: &mut Outcome,
) -> Option<u64> {
    match object.get(key) {
        Some(Value::Number(number)) => number.as_u64().or_else(|| {
            outcome.errors.push(Diagnostic::error(
                "invalid_value",
                field,
                "must be a non-negative integer",
            ));
            None
        }),
        Some(Value::Bool(_)) => {
            outcome.errors.push(Diagnostic::error(
                "wrong_type",
                field,
                "booleans are not numbers",
            ));
            None
        }
        Some(_) => {
            outcome
                .errors
                .push(Diagnostic::error("wrong_type", field, "must be an integer"));
            None
        }
        None => {
            outcome
                .errors
                .push(Diagnostic::error("missing_field", field, "is required"));
            None
        }
    }
}

fn optional_number(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    outcome: &mut Outcome,
) -> Option<f64> {
    match object.get(key) {
        None => None,
        Some(Value::Number(number)) => {
            number
                .as_f64()
                .filter(|value| value.is_finite())
                .or_else(|| {
                    outcome.errors.push(Diagnostic::error(
                        "invalid_value",
                        field,
                        "must be a finite number",
                    ));
                    None
                })
        }
        Some(_) => {
            outcome
                .errors
                .push(Diagnostic::error("wrong_type", field, "must be a number"));
            None
        }
    }
}

fn string_array(
    value: Option<&Value>,
    field: &str,
    max_items: usize,
    max_len: usize,
    outcome: &mut Outcome,
) -> Option<Vec<String>> {
    let value = value?;
    let Some(items) = value.as_array() else {
        outcome
            .errors
            .push(Diagnostic::error("wrong_type", field, "must be an array"));
        return None;
    };
    if items.len() > max_items {
        outcome
            .errors
            .push(Diagnostic::error("too_many_items", field, "too many items"));
    }
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::String(text) if text.len() <= max_len => out.push(text.clone()),
            Value::String(_) => outcome.errors.push(Diagnostic::error(
                "invalid_value",
                format!("{field}[{index}]"),
                "string is too long",
            )),
            _ => outcome.errors.push(Diagnostic::error(
                "wrong_type",
                format!("{field}[{index}]"),
                "must be a string",
            )),
        }
    }
    Some(out)
}

fn timestamp_field(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    required: bool,
    outcome: &mut Outcome,
) -> Option<String> {
    let value = match object.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(_) => {
            outcome
                .errors
                .push(Diagnostic::error("wrong_type", field, "must be a string"));
            return None;
        }
        None => {
            if required {
                outcome
                    .errors
                    .push(Diagnostic::error("missing_field", field, "is required"));
            }
            return None;
        }
    };
    if !valid_timestamp(&value) {
        outcome.errors.push(Diagnostic::error(
            "invalid_timestamp",
            field,
            "must be strict UTC ISO-8601 ending in Z",
        ));
        return None;
    }
    Some(value)
}

fn sha_field(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    required: bool,
    outcome: &mut Outcome,
) -> bool {
    match object.get(key) {
        Some(Value::String(text)) => {
            if text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                true
            } else {
                outcome.errors.push(Diagnostic::error(
                    "invalid_value",
                    field,
                    "must be a 64-character SHA-256",
                ));
                false
            }
        }
        Some(_) => {
            outcome
                .errors
                .push(Diagnostic::error("wrong_type", field, "must be a string"));
            false
        }
        None => {
            if required {
                outcome
                    .errors
                    .push(Diagnostic::error("missing_field", field, "is required"));
            }
            !required
        }
    }
}

/// Identifier characters allowed by the contract.
pub fn is_token(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// Strict UTC timestamp: `YYYY-MM-DDTHH:MM:SS[.fraction]Z` with 1-6 fraction
/// digits and real calendar ranges.
pub fn valid_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !value.ends_with('Z') || bytes.len() < 20 {
        return false;
    }
    let body = &value[..value.len() - 1];
    let expected = [
        (0, 4, b'-'),
        (5, 2, b'-'),
        (8, 2, b'T'),
        (11, 2, b':'),
        (14, 2, b':'),
        (17, 2, 0),
    ];
    for (start, length, separator) in expected {
        if body.len() < start + length {
            return false;
        }
        if !body[start..start + length]
            .bytes()
            .all(|byte| byte.is_ascii_digit())
        {
            return false;
        }
        if separator != 0 && body.as_bytes().get(start + length) != Some(&separator) {
            return false;
        }
    }
    let year: i32 = body[0..4].parse().unwrap_or(0);
    let month: u32 = body[5..7].parse().unwrap_or(0);
    let day: u32 = body[8..10].parse().unwrap_or(0);
    let hour: u32 = body[11..13].parse().unwrap_or(0);
    let minute: u32 = body[14..16].parse().unwrap_or(0);
    let second: u32 = body[17..19].parse().unwrap_or(0);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
        || year == 0
    {
        return false;
    }
    // Days per month, including leap years.
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    if day > days {
        return false;
    }
    match body.get(19..) {
        None => true,
        Some("") => true,
        Some(rest) => {
            let Some(fraction) = rest.strip_prefix('.') else {
                return false;
            };
            (1..=6).contains(&fraction.len()) && fraction.bytes().all(|byte| byte.is_ascii_digit())
        }
    }
}

/// Canonical JSON for the Exchange v1 identity profile
/// (`firmwarescope.exchange.canonical-json.v1`): UTF-8 key order, compact
/// output, exact integer tokens and shortest round-trip binary64 with fixed
/// notation for decimal exponents -5..=15.
pub fn canonical_json(value: &Value) -> Vec<u8> {
    let mut output = String::new();
    write_canonical(value, &mut output);
    output.into_bytes()
}

fn write_canonical(value: &Value, output: &mut String) {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(true) => output.push_str("true"),
        Value::Bool(false) => output.push_str("false"),
        Value::Number(number) => output.push_str(&canonical_number(number)),
        Value::String(text) => {
            output.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into()));
        }
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_canonical(item, output);
            }
            output.push(']');
        }
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            output.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into()));
                output.push(':');
                write_canonical(item, output);
            }
            output.push('}');
        }
    }
}

fn canonical_number(number: &serde_json::Number) -> String {
    if number.is_u64() || number.is_i64() {
        return number.to_string();
    }
    format_binary64(number.as_f64().unwrap_or(0.0))
}

/// Shortest round-trip binary64 text using the Exchange v1 formatting rules.
pub fn format_binary64(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    if !value.is_finite() {
        // Exchange documents reject non-finite numbers; this fallback keeps
        // the function total for internal use.
        return "null".to_string();
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let digits: String = mantissa
        .chars()
        .filter(|character| *character != '.')
        .collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let mut output = String::new();
    if negative {
        output.push('-');
    }
    if (-5..=15).contains(&exponent) {
        let point = exponent + 1;
        if point <= 0 {
            output.push_str("0.");
            for _ in 0..(-point) {
                output.push('0');
            }
            output.push_str(digits);
        } else if point as usize >= digits.len() {
            output.push_str(digits);
            for _ in 0..(point as usize - digits.len()) {
                output.push('0');
            }
            output.push_str(".0");
        } else {
            output.push_str(&digits[..point as usize]);
            output.push('.');
            output.push_str(&digits[point as usize..]);
        }
    } else {
        let mut characters = digits.chars();
        output.push(characters.next().unwrap_or('0'));
        let rest: String = characters.collect();
        if !rest.is_empty() {
            output.push('.');
            output.push_str(&rest);
        }
        output.push('e');
        if exponent >= 0 {
            output.push('+');
        }
        output.push_str(&exponent.to_string());
    }
    output
}

/// Reject numeric tokens that overflow to infinity or underflow to zero when
/// the mantissa is non-zero. Both would silently change a value.
pub fn check_number_ranges(text: &str) -> Result<(), Diagnostic> {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                index += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && matches!(bytes[index], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    index += 1;
                }
                let token = &text[start..index];
                let value: f64 = token.parse().unwrap_or(0.0);
                if !value.is_finite() {
                    return Err(Diagnostic::error(
                        "number_out_of_range",
                        "$",
                        format!("number {token:?} overflows binary64"),
                    ));
                }
                let mantissa = token.split(['e', 'E']).next().unwrap_or(token);
                let non_zero = mantissa.bytes().any(|digit| matches!(digit, b'1'..=b'9'));
                if value == 0.0 && non_zero {
                    return Err(Diagnostic::error(
                        "number_out_of_range",
                        "$",
                        format!("number {token:?} underflows binary64"),
                    ));
                }
            }
            _ => index += 1,
        }
    }
    Ok(())
}

/// Parse one JSON value under the Exchange v1 bounds and return its canonical
/// bytes. Used by conformance tests and by document identity checks.
pub fn canonical_exchange_json(bytes: &[u8]) -> Result<Vec<u8>, Diagnostic> {
    if bytes.len() > MAX_BYTES {
        return Err(Diagnostic::error(
            "too_large",
            "$",
            "document exceeds 16 MiB",
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Diagnostic::error("invalid_utf8", "$", "document is not UTF-8"))?;
    if text.starts_with('\u{feff}') {
        return Err(Diagnostic::error(
            "invalid_utf8",
            "$",
            "UTF-8 BOM is not accepted",
        ));
    }
    check_number_ranges(text)?;
    let value: Value = serde_json::from_str(text)
        .map_err(|error| Diagnostic::error("invalid_json", "$", error.to_string()))?;
    let mut nodes = 0usize;
    let mut errors = Vec::new();
    check_bounds(&value, "$", 0, &mut nodes, &mut errors);
    if let Some(error) = errors.into_iter().next() {
        return Err(error);
    }
    Ok(canonical_json(&value))
}

/// Result of converting a legacy virtual observation.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyConversion {
    /// Converted exchange document.
    pub document: Value,
    /// Identity digest of the original bytes, preserved for provenance.
    pub original_sha256: String,
}

/// Convert the legacy `firmwarescope.lab.hardware-scope-observation.v1`
/// document into a `virtual_laboratory_observation` exchange document.
///
/// The original object is never re-interpreted as physical evidence: the
/// converted provenance says it is a legacy virtual observation, and the
/// original digest is returned.
pub fn convert_legacy_bytes(bytes: &[u8]) -> Result<LegacyConversion, Diagnostic> {
    if bytes.len() > MAX_BYTES {
        return Err(Diagnostic::error(
            "too_large",
            "$",
            "document exceeds 16 MiB",
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Diagnostic::error("invalid_utf8", "$", "document is not UTF-8"))?;
    if text.starts_with('\u{feff}') {
        return Err(Diagnostic::error(
            "invalid_utf8",
            "$",
            "UTF-8 BOM is not accepted",
        ));
    }
    check_number_ranges(text)?;
    let value: Value = serde_json::from_str(text)
        .map_err(|error| Diagnostic::error("invalid_json", "$", error.to_string()))?;
    let mut nodes = 0;
    let mut errors = Vec::new();
    check_bounds(&value, "$", 0, &mut nodes, &mut errors);
    if let Some(error) = errors.into_iter().next() {
        return Err(error);
    }
    let object = value
        .as_object()
        .ok_or_else(|| Diagnostic::error("wrong_type", "$", "must be an object"))?;
    if object.get("schema").and_then(Value::as_str) != Some(LEGACY_SCHEMA) {
        return Err(Diagnostic::error(
            "unsupported_schema",
            "schema",
            "not a legacy HardwareScope observation",
        ));
    }
    // Required legacy fields: missing values are rejected, never defaulted.
    let exported_at = object
        .get("exportedAt")
        .and_then(Value::as_str)
        .ok_or_else(|| Diagnostic::error("missing_field", "exportedAt", "is required"))?;
    if !valid_timestamp(exported_at) {
        return Err(Diagnostic::error(
            "invalid_timestamp",
            "exportedAt",
            "must be strict UTC ISO-8601 ending in Z",
        ));
    }
    let provenance = match object.get("provenance") {
        None => {
            return Err(Diagnostic::error(
                "missing_field",
                "provenance",
                "is required",
            ));
        }
        Some(value) => value
            .as_object()
            .ok_or_else(|| Diagnostic::error("wrong_type", "provenance", "must be an object"))?,
    };
    let experiment_id = provenance
        .get("experimentId")
        .and_then(Value::as_str)
        .filter(|value| is_token(value, 128))
        .ok_or_else(|| {
            Diagnostic::error(
                "missing_field",
                "provenance.experimentId",
                "a valid experiment identifier is required",
            )
        })?;
    let generated_by = match object.get("generatedBy") {
        None => {
            return Err(Diagnostic::error(
                "missing_field",
                "generatedBy",
                "is required",
            ));
        }
        Some(value) => value
            .as_object()
            .ok_or_else(|| Diagnostic::error("wrong_type", "generatedBy", "must be an object"))?,
    };
    let producer_name = generated_by
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .ok_or_else(|| Diagnostic::error("missing_field", "generatedBy.name", "is required"))?;
    let producer_version = generated_by
        .get("version")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 64)
        .ok_or_else(|| Diagnostic::error("missing_field", "generatedBy.version", "is required"))?;

    // Optional fields must have the documented JSON types.
    for key in [
        "hostMeasurements",
        "guestObserved",
        "virtualHardwareConfiguration",
        "nvramDiff",
        "staticObservations",
        "comparison",
        "staticRuntimeCorrelation",
        "integrity",
        "redaction",
    ] {
        if let Some(value) = object.get(key)
            && !value.is_object()
        {
            return Err(Diagnostic::error("wrong_type", key, "must be an object"));
        }
    }
    if let Some(events) = object.get("qmpEvents") {
        let Some(events) = events.as_array() else {
            return Err(Diagnostic::error(
                "wrong_type",
                "qmpEvents",
                "must be an array",
            ));
        };
        if events.len() > 1024 {
            return Err(Diagnostic::error(
                "collection_too_large",
                "qmpEvents",
                "too many events",
            ));
        }
        for event in events {
            let valid = match event {
                Value::String(text) => !text.is_empty() && text.len() <= 256,
                Value::Object(map) => map
                    .get("event")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty() && text.len() <= 256),
                _ => false,
            };
            if !valid {
                return Err(Diagnostic::error(
                    "invalid_value",
                    "qmpEvents",
                    "entries must be strings or objects with an event name",
                ));
            }
        }
    }
    for key in ["warnings", "limitations"] {
        if let Some(items) = object.get(key) {
            let Some(items) = items.as_array() else {
                return Err(Diagnostic::error("wrong_type", key, "must be an array"));
            };
            if items.len() > 256
                || items
                    .iter()
                    .any(|item| item.as_str().is_none_or(|text| text.len() > 1024))
            {
                return Err(Diagnostic::error(
                    "invalid_value",
                    key,
                    "invalid string list",
                ));
            }
        }
    }
    for (key, value) in [
        ("firmwareCodeSha256", provenance.get("firmwareCodeSha256")),
        ("applicationSha256", provenance.get("applicationSha256")),
    ] {
        if let Some(value) = value {
            let valid = value.as_str().is_some_and(|text| {
                text.len() == 64
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            });
            if !valid {
                return Err(Diagnostic::error(
                    "invalid_sha256",
                    format!("provenance.{key}"),
                    "must be lowercase 64-hex",
                ));
            }
        }
    }
    if let Some(measurements) = object.get("hostMeasurements").and_then(Value::as_object) {
        for (key, value) in measurements {
            if let Value::Number(number) = value {
                let Some(number) = number.as_f64() else {
                    return Err(Diagnostic::error(
                        "invalid_value",
                        key,
                        "must be a finite number",
                    ));
                };
                if !number.is_finite() || number.abs() > 1e15 {
                    return Err(Diagnostic::error(
                        "invalid_value",
                        format!("hostMeasurements.{key}"),
                        "must be finite and in range",
                    ));
                }
            }
        }
    }

    let document_id = format!(
        "legacy-{}",
        experiment_id.chars().take(121).collect::<String>()
    );
    let source_canonical = canonical_json(&value);
    let source_canonical_sha256 = crate::fleet::crypto::sha256_hex(&source_canonical);
    let source_raw_sha256 = crate::fleet::crypto::sha256_hex(bytes);

    let mut payload = Map::new();
    payload.insert("experimentId".into(), json!(experiment_id));
    payload.insert("state".into(), json!("not_recorded"));
    payload.insert("legacySource".into(), value.clone());
    for (target, source) in [
        ("firmwareCodeSha256", provenance.get("firmwareCodeSha256")),
        ("applicationSha256", provenance.get("applicationSha256")),
        ("qemuVersion", provenance.get("qemuVersion")),
    ] {
        if let Some(value) = source {
            payload.insert(target.into(), value.clone());
        }
    }
    let measurements = object.get("hostMeasurements").and_then(Value::as_object);
    for (target, source) in [
        ("durationMs", "experimentDurationMs"),
        ("preparationMs", "preparationMs"),
        ("qemuStartupMs", "qemuStartupMs"),
        ("timeToFirstMarkerMs", "timeToFirstMarkerMs"),
        ("serialBytes", "serialBytes"),
        ("qemuExitCode", "qemuExitCode"),
    ] {
        if let Some(value) = measurements.and_then(|map| map.get(source)) {
            payload.insert(target.into(), value.clone());
        }
    }
    let guest = object.get("guestObserved").and_then(Value::as_object);
    for (target, source) in [
        ("markersFound", "markersFound"),
        ("markersMissing", "markersMissing"),
        ("acpiTables", "acpiTables"),
        ("smbios", "smbios"),
        ("phases", "phases"),
    ] {
        if let Some(value) = object
            .get(source)
            .or_else(|| guest.and_then(|map| map.get(source)))
            .or_else(|| measurements.and_then(|map| map.get(source)))
        {
            payload.insert(target.into(), value.clone());
        }
    }
    if let Some(value) = object.get("virtualHardwareConfiguration") {
        payload.insert("effectiveConfig".into(), value.clone());
    }
    if let Some(value) = object.get("nvramDiff") {
        payload.insert("nvramDiff".into(), value.clone());
    }
    if let Some(events) = object.get("qmpEvents").and_then(Value::as_array) {
        let names: Vec<String> = events
            .iter()
            .filter_map(|event| match event {
                Value::String(text) => Some(text.clone()),
                Value::Object(map) => map.get("event").and_then(Value::as_str).map(str::to_string),
                _ => None,
            })
            .take(128)
            .collect();
        payload.insert("qmpEventNames".into(), json!(names));
    }
    for key in ["warnings", "limitations"] {
        if let Some(value) = object.get(key) {
            payload.insert(key.into(), value.clone());
        }
    }

    let mut document = json!({
        "schema": SCHEMA,
        "contractVersion": CONTRACT_VERSION,
        "contractMinor": CONTRACT_MINOR,
        "documentType": DocumentType::VirtualLaboratoryObservation.as_str(),
        "observationDomain": ObservationDomain::VirtualRuntimeObservation.as_str(),
        "documentId": document_id,
        "createdAt": exported_at,
        "producer": {"name": producer_name, "version": producer_version},
        "capabilities": {
            "required": ["exchange.core", DocumentType::VirtualLaboratoryObservation.feature()],
            "optional": []
        },
        "provenance": {
            "sourceId": experiment_id,
            "sourceKind": "legacy_virtual_observation",
            "collectionMethod": "legacy_virtual_observation_conversion",
            "collectedAt": exported_at,
            "synthetic": false,
            "notes": "Converted from firmwarescope.lab.hardware-scope-observation.v1; original source retained in payload.legacySource.",
            "legacySourceSchema": LEGACY_SCHEMA,
            "legacySourceCanonicalSha256": source_canonical_sha256,
            "legacySourceRawSha256": source_raw_sha256,
        },
        "payload": Value::Object(payload)
    });
    if let Some(map) = document.as_object_mut() {
        for key in ["integrity", "redaction"] {
            if let Some(value) = object.get(key) {
                map.insert(key.into(), value.clone());
            }
        }
    }
    // The converted envelope must itself satisfy the normal v1 validator.
    let converted = serde_json::to_vec(&document)
        .map_err(|error| Diagnostic::error("invalid_json", "$", error.to_string()))?;
    let outcome = validate_bytes(&converted);
    if let Some(error) = outcome.errors.into_iter().next() {
        return Err(error);
    }
    Ok(LegacyConversion {
        document,
        original_sha256: source_raw_sha256,
    })
}

/// SHA-256 identity digest of a document. This is not a signature.
pub fn document_digest(value: &Value) -> String {
    crate::fleet::crypto::sha256_hex(&canonical_json(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_strict() {
        assert!(valid_timestamp("2026-12-19T00:00:00Z"));
        assert!(valid_timestamp("2026-12-19T00:00:00.123456Z"));
        assert!(valid_timestamp("2024-02-29T23:59:59Z"));
        for bad in [
            "2026-12-19 00:00",
            "2026-13-19T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "2026-12-19T24:00:00Z",
            "2026-12-19T00:00:00.1234567Z",
            "2026-12-19T00:00:00+00:00",
            "2026-12-19T00:00:00.Z",
        ] {
            assert!(!valid_timestamp(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn tokens_are_ascii_and_bounded() {
        assert!(is_token("obs-1:a.b_c", 128));
        assert!(!is_token("has space", 128));
        assert!(!is_token("x".repeat(129).as_str(), 128));
        assert!(!is_token("", 128));
        assert!(!is_token("ș", 128));
    }

    #[test]
    fn legacy_conversion_is_strict_and_copies_host_markers() {
        let legacy = json!({
            "schema": LEGACY_SCHEMA,
            "exportedAt": "2026-12-19T00:00:00.000Z",
            "generatedBy": {"name": "FirmwareScope", "version": "1.0.0-rc.3"},
            "provenance": {
                "experimentId": "exp-live-test",
                "firmwareCodeSha256": "c".repeat(64),
                "qemuVersion": "10.2.1"
            },
            "hostMeasurements": {
                "experimentDurationMs": 1234,
                "markersFound": ["FSLAB:DONE:0"],
                "markersMissing": [],
                "serialBytes": 512
            },
            "guestObserved": {"acpiTables": [], "smbios": {"entryFound": false}},
            "virtualHardwareConfiguration": {"machine": "q35"},
            "qmpEvents": ["RESET", {"event": "SHUTDOWN"}],
            "warnings": [],
            "limitations": []
        });
        let bytes = serde_json::to_vec(&legacy).unwrap();
        let conversion = convert_legacy_bytes(&bytes).unwrap();
        let payload = &conversion.document["payload"];
        assert_eq!(payload["state"], "not_recorded");
        assert_eq!(payload["markersFound"], json!(["FSLAB:DONE:0"]));
        assert_eq!(payload["markersMissing"], json!([]));
        assert_eq!(payload["qmpEventNames"], json!(["RESET", "SHUTDOWN"]));
        assert_eq!(conversion.document["documentId"], "legacy-exp-live-test");
        assert_eq!(
            conversion.document["provenance"]["legacySourceRawSha256"],
            crate::fleet::crypto::sha256_hex(&bytes)
        );
        assert!(payload["legacySource"].is_object());
        assert!(validate_bytes(&serde_json::to_vec(&conversion.document).unwrap()).is_valid());

        // Missing required legacy fields are rejected, never defaulted.
        for broken in [
            json!({"schema": LEGACY_SCHEMA}),
            json!({"schema": LEGACY_SCHEMA, "exportedAt": "2026-12-19T00:00:00.000Z"}),
            json!({
                "schema": LEGACY_SCHEMA,
                "exportedAt": "2026-12-19T00:00:00.000Z",
                "generatedBy": "not-an-object",
                "provenance": {"experimentId": "x"}
            }),
        ] {
            assert!(convert_legacy_bytes(&serde_json::to_vec(&broken).unwrap()).is_err());
        }
    }

    #[test]
    fn bounds_reject_deep_and_large_documents() {
        let mut deep = Value::Null;
        for _ in 0..40 {
            deep = Value::Array(vec![deep]);
        }
        let outcome = validate_bytes(&serde_json::to_vec(&deep).unwrap());
        assert!(outcome.error_codes().contains(&"too_deep"));
        let large = Value::String("x".repeat(MAX_STRING + 1));
        let outcome = validate_bytes(&serde_json::to_vec(&large).unwrap());
        assert!(outcome.error_codes().contains(&"string_too_long"));
    }
}
