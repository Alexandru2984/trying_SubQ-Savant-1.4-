//! Build exchange documents from actual HardwareScope observations.
//!
//! Only values the existing read-only collectors actually produced are
//! exported. Missing ACPI/SMBIOS tables, firmware artifact digests and other
//! unavailable data are listed as missing rather than guessed.

use serde_json::{Value, json};

use super::{CONTRACT_MINOR, CONTRACT_VERSION, DocumentType, SCHEMA};
use crate::benchmark::BenchmarkResult;
use crate::model::snapshot::{Inventory, Snapshot};

/// Options for a platform observation export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformExportOptions {
    /// Stable document identifier.
    pub document_id: String,
    /// Export hostname (already redacted by the collectors, but kept
    /// explicitly redacted in the payload).
    pub redact_hostname: bool,
    /// Include PCI inventory (bounded).
    pub include_pci: bool,
    /// Export domain override. `None` selects physical hardware unless the
    /// inventory reports virtualization/container execution.
    pub domain: Option<super::ObservationDomain>,
}

impl Default for PlatformExportOptions {
    fn default() -> Self {
        Self {
            document_id: "hardwarescope-platform-observation".into(),
            redact_hostname: true,
            include_pci: true,
            domain: None,
        }
    }
}

/// Format Unix milliseconds as strict UTC ISO-8601 with millisecond fraction.
pub fn timestamp(ms: u64) -> String {
    let seconds = ms / 1000;
    let millis = ms % 1000;
    let days = (seconds / 86_400) as i64;
    let remainder = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = remainder / 3_600;
    let minute = (remainder % 3_600) / 60;
    let second = remainder % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn producer() -> Value {
    json!({"name": "HardwareScope", "version": crate::VERSION})
}

#[allow(clippy::too_many_arguments)] // One argument per envelope field keeps call sites explicit.
fn envelope(
    document_type: DocumentType,
    domain: super::ObservationDomain,
    document_id: &str,
    created_at_ms: u64,
    source_id: &str,
    source_kind: &str,
    collection_method: &str,
    payload: Value,
) -> Value {
    json!({
        "schema": SCHEMA,
        "contractVersion": CONTRACT_VERSION,
        "contractMinor": CONTRACT_MINOR,
        "documentType": document_type.as_str(),
        "observationDomain": domain.as_str(),
        "documentId": document_id,
        "createdAt": timestamp(created_at_ms),
        "producer": producer(),
        "capabilities": {
            "required": ["exchange.core", document_type.feature()],
            "optional": []
        },
        "provenance": {
            "sourceId": source_id,
            "sourceKind": source_kind,
            "collectionMethod": collection_method,
            "collectedAt": timestamp(created_at_ms),
            "synthetic": false,
            "notes": "Generated locally by HardwareScope from read-only observations."
        },
        "payload": payload
    })
}

/// Build a `platform_inventory` exchange document from real inventory.
pub fn platform_observation(
    inventory: &Inventory,
    snapshot: Option<&Snapshot>,
    options: &PlatformExportOptions,
) -> Result<Value, String> {
    platform_observation_with_metadata(
        inventory,
        snapshot,
        options,
        &super::firmware_metadata::collect(),
    )
}

/// Same as [`platform_observation`] with injected ACPI/SMBIOS metadata (used
/// by tests and callers that already collected it).
pub fn platform_observation_with_metadata(
    inventory: &Inventory,
    snapshot: Option<&Snapshot>,
    options: &PlatformExportOptions,
    metadata: &super::firmware_metadata::FirmwareMetadata,
) -> Result<Value, String> {
    let domain = options.domain.unwrap_or_else(|| {
        if inventory.os.virtualization.is_some() || inventory.os.container.is_some() {
            super::ObservationDomain::VirtualMachineConfiguration
        } else {
            super::ObservationDomain::PhysicalHardwareObservation
        }
    });
    let dmi = &inventory.dmi;
    let mut identity = serde_json::Map::new();
    for (key, value) in [
        ("manufacturer", dmi.system_vendor.clone()),
        ("productName", dmi.system_model.clone()),
        ("boardManufacturer", dmi.board_vendor.clone()),
        ("boardProduct", dmi.board_name.clone()),
        ("boardVersion", dmi.board_version.clone()),
        ("firmwareVendor", dmi.bios_vendor.clone()),
        ("firmwareVersion", dmi.bios_version.clone()),
        ("firmwareRevision", dmi.bios_date.clone()),
    ] {
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            identity.insert(key.into(), Value::String(bounded(value, 512)));
        }
    }
    if options.redact_hostname {
        // Hostnames are never collected into this field.
        identity.insert("hostname".into(), json!("[REDACTED:hostname]"));
    }
    if !identity.contains_key("manufacturer") && !identity.contains_key("productName") {
        return Err(
            "platform identity is unavailable: the system exposes no manufacturer or product name"
                .into(),
        );
    }

    let mut pci = Vec::new();
    if options.include_pci {
        for device in inventory.pci_devices.iter().take(2048) {
            pci.push(json!({
                "id": format!("pci-{}", device.address),
                "vendorId": format!("{:04x}", device.vendor_id),
                "deviceId": format!("{:04x}", device.device_id),
                "classCode": format!("{:06x}", device.class_id),
                "description": bounded(device.class_name.clone(), 512),
            }));
        }
    }

    let memory_modules = inventory.memory_devices.devices.len();
    let mut missing = Vec::new();
    if inventory.pci_devices.is_empty() {
        missing.push("pciDevices");
    }
    if !metadata.acpi_available() {
        missing.push("acpiTables");
    }
    if !metadata.smbios_available() {
        missing.push("smbiosStructures");
    }
    // Reading firmware artifact bytes is not part of the nonprivileged
    // read-only collectors, so the digest stays explicitly missing.
    missing.push("firmwareSha256");

    let mut cpu = json!({
        "architecture": bounded(inventory.cpu.architecture.clone(), 64),
        "logicalCount": inventory.cpu.logical_processors,
    });
    if let Some(model) = inventory.cpu.model_name.clone() {
        cpu["model"] = Value::String(bounded(model, 512));
    }
    let mut payload = json!({
        "observedAt": timestamp(inventory.collected_at_ms.max(1)),
        "identity": Value::Object(identity),
        "cpu": cpu,
        "memory": {
            "totalMiB": inventory.total_memory_bytes / (1024 * 1024),
            "modules": memory_modules,
        },
        "pciDevices": pci,
        "missingFields": missing,
        "inferredFields": [],
        "conflictingFields": [],
        "redactedFields": if options.redact_hostname { vec!["hostname", "smbiosStrings"] } else { vec!["smbiosStrings"] },
        "redaction": {
            "applied": true,
            "note": "Hostnames, serial/UUID fields and SMBIOS string values are not collected into this export."
        }
    });
    if let Some(object) = payload.as_object_mut() {
        if metadata.acpi_available() {
            object.insert("acpiTables".into(), json!(metadata.acpi_tables));
        }
        if metadata.smbios_available() {
            object.insert("smbiosStructures".into(), json!(metadata.smbios_structures));
        }
    }
    if let Some(snapshot) = snapshot
        && let Some(object) = payload.as_object_mut()
    {
        let thermal = snapshot
            .sensors
            .iter()
            .filter(|sensor| {
                matches!(
                    sensor.category,
                    crate::model::snapshot::SensorCategory::Temperature
                )
            })
            .count();
        object.insert(
            "telemetryContext".into(),
            json!({
                "collector": "hardwarescope-local",
                "windowSeconds": 0,
                "temperatureSensors": thermal,
                "sampledAt": timestamp(snapshot.sampled_at_ms.max(1)),
            }),
        );
        object.insert(
                "powerThermal".into(),
                json!({
                    "powerSources": if snapshot.batteries.is_empty() { vec!["ac"] } else { vec!["battery", "ac"] },
                    "thermalZones": thermal,
                    "capabilitiesOnly": true
                }),
            );
    }
    Ok(envelope(
        DocumentType::PlatformInventory,
        domain,
        &options.document_id,
        inventory.collected_at_ms.max(1),
        "hardwarescope-local",
        "local_read_only_collection",
        "proc_sysfs_dmi_hwmon",
        payload,
    ))
}

/// Payload field carrying bounded diagnostic metadata.
pub const DIAGNOSTIC_CONTEXT_FIELD: &str = "diagnosticContext";
/// Optional capability advertised when diagnostic metadata is attached.
pub const DIAGNOSTIC_CAPABILITY: &str = "hardwarescope.diagnostics.metadata.v1";
/// Maximum findings carried by an exchange document.
pub const MAX_EXCHANGE_FINDINGS: usize = 16;
/// Maximum abstentions carried by an exchange document.
pub const MAX_EXCHANGE_ABSTENTIONS: usize = 16;

/// Attach bounded diagnostic metadata to an already built exchange document.
///
/// This uses the contract's existing optional-extension behavior: the envelope
/// and payload allow additional properties, and the feature is advertised in
/// `capabilities.optional` (validators preserve but do not require it). No
/// mandatory field or schema change is introduced. The metadata is a summary:
/// no raw telemetry, command lines or host identifiers.
pub fn attach_diagnostic_context(
    document: &mut Value,
    report: &crate::diagnosis::DiagnosticReport,
) -> Result<(), String> {
    let object = document
        .as_object_mut()
        .ok_or("exchange document must be an object")?;
    {
        let payload = object
            .get_mut("payload")
            .and_then(Value::as_object_mut)
            .ok_or("exchange payload object is required")?;
        let findings: Vec<Value> = report
            .findings
            .iter()
            .take(MAX_EXCHANGE_FINDINGS)
            .map(|finding| {
                json!({
                    "ruleId": bounded(finding.rule_id.clone(), 128),
                    "ruleVersion": finding.rule_version,
                    "component": bounded(finding.component.clone(), 256),
                    "intervalStart": timestamp(finding.interval_start_ms.max(1)),
                    "intervalEnd": timestamp(finding.interval_end_ms.max(1)),
                    "category": finding.category.slug(),
                    "severity": format!("{:?}", finding.severity).to_ascii_lowercase(),
                    "confidence": finding.confidence.level.slug(),
                    "candidateSummary": bounded(finding.candidate.summary.clone(), 512),
                    "supporting": finding.supporting.len(),
                    "contradicting": finding.contradicting.len(),
                    "missing": finding.missing.len(),
                    "limitations": finding.limitations.iter().take(4).map(|line| bounded(line.clone(), 256)).collect::<Vec<_>>(),
                })
            })
            .collect();
        let abstentions: Vec<Value> = report
            .abstentions
            .iter()
            .take(MAX_EXCHANGE_ABSTENTIONS)
            .map(|abstention| {
                json!({
                    "ruleId": bounded(abstention.rule_id.clone(), 128),
                    "rationale": bounded(abstention.rationale.clone(), 512),
                    "missing": abstention.missing.len(),
                })
            })
            .collect();
        payload.insert(
            DIAGNOSTIC_CONTEXT_FIELD.into(),
            json!({
                "engineVersion": report.engine_version,
                "findings": findings,
                "abstentions": abstentions,
                "note": "Candidate explanations only; not confirmed hardware defects."
            }),
        );
    }
    if let Some(capabilities) = object
        .get_mut("capabilities")
        .and_then(Value::as_object_mut)
    {
        let optional = capabilities
            .entry("optional")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(array) = optional.as_array_mut()
            && !array.iter().any(|value| value == DIAGNOSTIC_CAPABILITY)
        {
            array.push(json!(DIAGNOSTIC_CAPABILITY));
        }
    }
    Ok(())
}

/// Optional capability advertised when energy metadata is attached.
pub const ENERGY_CAPABILITY: &str = "hardwarescope.energy.metadata.v1";

/// Attach bounded energy-domain metadata through the same optional-extension
/// mechanism as diagnostic metadata. No mandatory field is added.
pub fn attach_energy_context(
    document: &mut Value,
    profiles: &crate::energy_profile::EnergyProfileSet,
) -> Result<(), String> {
    use crate::energy::AggregationVerdict;

    let object = document
        .as_object_mut()
        .ok_or("exchange document must be an object")?;
    {
        let payload = object
            .get_mut("payload")
            .and_then(Value::as_object_mut)
            .ok_or("exchange payload object is required")?;
        let domains: Vec<Value> = profiles
            .domains
            .iter()
            .take(16)
            .map(|profile| {
                json!({
                    "domain": profile.domain.slug(),
                    "sources": profile.sources.iter().take(4).cloned().collect::<Vec<_>>(),
                    "coveragePercent": profile.coverage_percent,
                    "integratedEnergyJoules": profile.integrated_energy_joules,
                    "averagePowerWatts": profile.average_power_watts,
                    "qualities": profile.qualities.iter().map(|quality| quality.slug()).collect::<Vec<_>>(),
                })
            })
            .collect();
        let aggregation = match profiles.aggregation {
            AggregationVerdict::AllowedPartial => "allowed_partial",
            AggregationVerdict::Empty => "empty",
            AggregationVerdict::Overlapping { .. } => "overlapping",
            AggregationVerdict::PlatformMixed { .. } => "platform_mixed",
        };
        payload.insert(
            "energyContext".into(),
            json!({
                "aggregation": aggregation,
                "partialEnergyJoules": profiles.partial_energy_joules,
                "domainCount": profiles.domains.len(),
                "domains": domains,
                "note": "Component measurements may be partial; they are not whole-system consumption."
            }),
        );
    }
    if let Some(capabilities) = object
        .get_mut("capabilities")
        .and_then(Value::as_object_mut)
    {
        let optional = capabilities
            .entry("optional")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(array) = optional.as_array_mut()
            && !array.iter().any(|value| value == ENERGY_CAPABILITY)
        {
            array.push(json!(ENERGY_CAPABILITY));
        }
    }
    Ok(())
}

/// Exact aggregate of a telemetry series for an exchange window.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryAggregate {
    pub metric: String,
    pub unit: String,
    pub sample_count: u64,
    pub missing_samples: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
}

impl TelemetryAggregate {
    /// Compute exact statistics from observed points. `None` values are
    /// counted as missing, never as zero.
    pub fn from_points(metric: &str, unit: &str, points: &[(u64, Option<f64>)]) -> Self {
        let mut count = 0u64;
        let mut missing = 0u64;
        let mut sum = 0.0;
        let mut min: Option<f64> = None;
        let mut max: Option<f64> = None;
        for (_, value) in points {
            match value.filter(|value| value.is_finite()) {
                Some(value) => {
                    count += 1;
                    sum += value;
                    min = Some(min.map_or(value, |current| current.min(value)));
                    max = Some(max.map_or(value, |current| current.max(value)));
                }
                None => missing += 1,
            }
        }
        Self {
            metric: metric.into(),
            unit: unit.into(),
            sample_count: count,
            missing_samples: missing,
            min,
            max,
            mean: (count > 0).then(|| sum / count as f64),
        }
    }
}

/// Contract-safe metric identifier. Valid v1 tokens are preserved; anything
/// else is normalized to `[A-Za-z0-9._:-]` with a short content hash so two
/// distinct source names cannot silently collapse into one.
pub fn exchange_metric_name(name: &str) -> String {
    if super::is_token(name, 128) {
        return name.to_string();
    }
    let mut normalized = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | ':' | '-') {
            normalized.push(character);
        } else if !normalized.ends_with('-') {
            normalized.push('-');
        }
    }
    let normalized = normalized.trim_matches('-');
    let digest = crate::fleet::crypto::sha256_hex(name.as_bytes());
    let suffix = &digest[..8];
    let prefix: String = normalized.chars().take(128 - suffix.len() - 1).collect();
    if prefix.is_empty() {
        format!("metric-{suffix}")
    } else {
        format!("{prefix}-{suffix}")
    }
}

/// Contract-safe, non-empty ASCII unit token for an exchange document.
///
/// Display symbols are not contract units: `Count`, `LoadAverage` and `Text`
/// render as empty strings in the UI, which is invalid in an exchange
/// document (units are 1..32 characters).
pub fn exchange_unit(unit: crate::model::Unit) -> &'static str {
    use crate::model::Unit;
    match unit {
        Unit::Percent => "percent",
        Unit::Celsius => "celsius",
        Unit::Hertz => "hertz",
        Unit::Watts => "watt",
        Unit::Volts => "volt",
        Unit::Amperes => "ampere",
        Unit::Rpm => "rpm",
        Unit::Bytes => "byte",
        Unit::BytesPerSecond => "byte_per_second",
        Unit::Joules => "joule",
        Unit::Seconds => "second",
        Unit::Count => "count",
        Unit::LoadAverage => "load",
        Unit::Text => "text",
    }
}

/// Build a `telemetry_window` document from exact aggregates. Percentiles are
/// omitted because the inputs do not carry exact percentile data.
pub fn telemetry_window(
    document_id: &str,
    started_at_ms: u64,
    ended_at_ms: u64,
    aggregates: &[TelemetryAggregate],
) -> Value {
    telemetry_window_with_aggregation(
        document_id,
        started_at_ms,
        ended_at_ms,
        aggregates,
        "exact_min_max_mean_from_observed_samples",
    )
}

/// Telemetry window with an explicit aggregation/selection description. The
/// description is an existing optional contract field, not a new one.
pub fn telemetry_window_with_aggregation(
    document_id: &str,
    started_at_ms: u64,
    ended_at_ms: u64,
    aggregates: &[TelemetryAggregate],
    aggregation: &str,
) -> Value {
    let duration = ended_at_ms.saturating_sub(started_at_ms);
    let sample_count: u64 = aggregates
        .iter()
        .map(|aggregate| aggregate.sample_count)
        .sum();
    let missing_samples: u64 = aggregates
        .iter()
        .map(|aggregate| aggregate.missing_samples)
        .sum();
    let units: std::collections::BTreeSet<&str> = aggregates
        .iter()
        .map(|aggregate| aggregate.unit.as_str())
        .collect();
    let metrics: Vec<Value> = aggregates
        .iter()
        .map(|aggregate| {
            let mut value = json!({
                "name": aggregate.metric,
                "unit": aggregate.unit,
                "sampleCount": aggregate.sample_count,
            });
            if let Some(object) = value.as_object_mut() {
                for (key, number) in [
                    ("min", aggregate.min),
                    ("max", aggregate.max),
                    ("mean", aggregate.mean),
                ] {
                    if let Some(number) = number {
                        object.insert(key.into(), json!(number));
                    }
                }
            }
            value
        })
        .collect();
    let coverage = if sample_count + missing_samples > 0 {
        sample_count as f64 / (sample_count + missing_samples) as f64 * 100.0
    } else {
        0.0
    };
    envelope(
        DocumentType::TelemetryWindow,
        super::ObservationDomain::PhysicalHardwareObservation,
        document_id,
        ended_at_ms,
        "hardwarescope-local",
        "local_read_only_collection",
        "bounded_metric_aggregation",
        json!({
            "id": document_id,
            "startedAt": timestamp(started_at_ms),
            "endedAt": timestamp(ended_at_ms),
            "durationMs": duration,
            "sampleCount": sample_count,
            "missingSamples": missing_samples,
            "coveragePercent": coverage,
            "aggregation": aggregation.chars().take(128).collect::<String>(),
            "units": units,
            "metrics": metrics,
        }),
    )
}

/// Build an `acpi_observations` document from real metadata. An empty list is
/// an explicit error, not an empty valid document.
pub fn acpi_observation(
    document_id: &str,
    metadata: &super::firmware_metadata::FirmwareMetadata,
    created_at_ms: u64,
) -> Result<Value, String> {
    if !metadata.acpi_available() {
        return Err(metadata
            .acpi_note
            .clone()
            .unwrap_or_else(|| "ACPI tables are unavailable.".into()));
    }
    Ok(envelope(
        DocumentType::AcpiObservations,
        super::ObservationDomain::PhysicalHardwareObservation,
        document_id,
        created_at_ms,
        "hardwarescope-local",
        "local_read_only_collection",
        "sysfs_acpi_tables_metadata",
        json!({"tables": metadata.acpi_tables}),
    ))
}

/// Build a `smbios_observations` document with redacted structure metadata.
pub fn smbios_observation(
    document_id: &str,
    metadata: &super::firmware_metadata::FirmwareMetadata,
    created_at_ms: u64,
) -> Result<Value, String> {
    if !metadata.smbios_available() {
        return Err(metadata
            .smbios_note
            .clone()
            .unwrap_or_else(|| "SMBIOS structures are unavailable.".into()));
    }
    Ok(envelope(
        DocumentType::SmbiosObservations,
        super::ObservationDomain::PhysicalHardwareObservation,
        document_id,
        created_at_ms,
        "hardwarescope-local",
        "local_read_only_collection",
        "sysfs_smbios_structures_metadata_redacted",
        json!({"structures": metadata.smbios_structures}),
    ))
}

/// Build a `benchmark_metadata` document from an actual benchmark result.
pub fn benchmark_metadata(document_id: &str, result: &BenchmarkResult) -> Value {
    let mut metric = json!({
        "name": result.workload.as_str(),
        "unit": result.operation_unit,
    });
    if let Some(object) = metric.as_object_mut() {
        for (key, number) in [
            (
                "value",
                result
                    .throughput_ops_per_sec
                    .or(result.throughput_bytes_per_sec),
            ),
            ("latencyNs", result.latency_ns),
            ("p50LatencyNs", result.latency_p50_ns),
            ("p95LatencyNs", result.latency_p95_ns),
            ("p99LatencyNs", result.latency_p99_ns),
        ] {
            if let Some(number) = number.filter(|value| value.is_finite()) {
                object.insert(key.into(), json!(number));
            }
        }
    }
    let ended = result.run_ended_at_ms.max(result.started_at_ms);
    envelope(
        DocumentType::BenchmarkMetadata,
        super::ObservationDomain::PhysicalHardwareObservation,
        document_id,
        ended,
        "hardwarescope-local",
        "local_read_only_collection",
        "bounded_benchmark_workload",
        json!({
            "id": document_id,
            "name": format!("HardwareScope {} benchmark", result.workload.as_str()),
            "startedAt": timestamp(result.started_at_ms.max(1)),
            "endedAt": timestamp(ended),
            "tool": {"name": "HardwareScope", "version": crate::VERSION},
            "windows": [{
                "startedAt": timestamp(result.started_at_ms.max(1)),
                "endedAt": timestamp(ended),
                "durationMs": result.duration_ms,
                "sampleCount": result.repeat_count.unwrap_or(1),
            }],
            "metrics": [metric],
        }),
    )
}

fn bounded(mut value: String, max: usize) -> String {
    if value.len() > max {
        let mut end = max;
        while end > 0 && !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::validate_bytes;

    #[test]
    fn timestamps_match_the_contract_shape() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert!(crate::exchange::valid_timestamp(&timestamp(
            1_700_000_000_123
        )));
    }

    #[test]
    fn platform_observation_validates_and_contains_no_serials() {
        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("TestVendor".into());
        inventory.dmi.system_model = Some("TestModel".into());
        inventory.dmi.bios_vendor = Some("TestFirmware".into());
        inventory.dmi.bios_version = Some("1.2.3".into());
        inventory.cpu.architecture = "x86_64".into();
        inventory.cpu.logical_processors = 4;
        let document = platform_observation_with_metadata(
            &inventory,
            None,
            &PlatformExportOptions::default(),
            &super::super::firmware_metadata::FirmwareMetadata::default(),
        )
        .unwrap();
        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let text = document.to_string();
        assert!(!text.contains("systemSerial"));
        assert!(!text.contains("systemUuid"));
        assert!(!text.contains("/home/"));
        assert_eq!(
            document["observationDomain"],
            "physical_hardware_observation"
        );
        assert_eq!(
            document["payload"]["identity"]["manufacturer"],
            "TestVendor"
        );
        assert_eq!(document["payload"]["identity"]["firmwareVersion"], "1.2.3");
        assert_eq!(document["payload"]["cpu"]["logicalCount"], 4);
        // Raw ACPI/SMBIOS structures and firmware digests are explicitly
        // missing, never invented.
        let missing = document["payload"]["missingFields"].to_string();
        assert!(missing.contains("acpiTables"));
        assert!(missing.contains("firmwareSha256"));
    }

    #[test]
    fn diagnostic_context_is_an_optional_preserved_extension() {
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
        assert!(!report.findings.is_empty());

        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("TestVendor".into());
        inventory.dmi.system_model = Some("TestModel".into());
        inventory.cpu.architecture = "x86_64".into();
        let mut document = platform_observation_with_metadata(
            &inventory,
            None,
            &PlatformExportOptions::default(),
            &super::super::firmware_metadata::FirmwareMetadata::default(),
        )
        .unwrap();
        attach_diagnostic_context(&mut document, &report).unwrap();

        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let validated = outcome.document.unwrap();
        assert_eq!(
            validated.payload[DIAGNOSTIC_CONTEXT_FIELD]["engineVersion"],
            report.engine_version
        );
        assert!(
            validated.payload[DIAGNOSTIC_CONTEXT_FIELD]["findings"]
                .as_array()
                .unwrap()
                .len()
                <= MAX_EXCHANGE_FINDINGS
        );
        // The complete original document, including the extension, is kept.
        assert!(validated.raw["payload"][DIAGNOSTIC_CONTEXT_FIELD].is_object());
        let capability_count = |document: &Value| {
            document["capabilities"]["optional"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|value| *value == DIAGNOSTIC_CAPABILITY)
                .count()
        };
        assert_eq!(capability_count(&document), 1);
        // Attaching twice neither duplicates the capability nor fails.
        attach_diagnostic_context(&mut document, &report).unwrap();
        assert_eq!(capability_count(&document), 1);
        // No private paths or raw telemetry leak into the extension.
        let text = document.to_string();
        assert!(!text.contains("/home/"));
        assert!(!text.contains("commandLine"));
    }

    #[test]
    fn energy_context_is_an_optional_preserved_extension() {
        use crate::energy::MeasurementDomain;
        use crate::energy::{Measurement, MeasurementProvenance};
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
        let profiles = build_energy_profiles(&measurements, 5_000);
        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("TestVendor".into());
        inventory.dmi.system_model = Some("TestModel".into());
        inventory.cpu.architecture = "x86_64".into();
        let mut document = platform_observation_with_metadata(
            &inventory,
            None,
            &PlatformExportOptions::default(),
            &super::super::firmware_metadata::FirmwareMetadata::default(),
        )
        .unwrap();
        attach_energy_context(&mut document, &profiles).unwrap();
        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let validated = outcome.document.unwrap();
        assert_eq!(validated.payload["energyContext"]["domainCount"], 1);
        assert_eq!(
            validated.payload["energyContext"]["aggregation"],
            "allowed_partial"
        );
        assert_eq!(
            validated.payload["energyContext"]["domains"][0]["integratedEnergyJoules"],
            10.0
        );
        assert!(validated.raw["payload"]["energyContext"].is_object());
        let capability_count = |document: &Value| {
            document["capabilities"]["optional"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|value| *value == ENERGY_CAPABILITY)
                .count()
        };
        assert_eq!(capability_count(&document), 1);
        attach_energy_context(&mut document, &profiles).unwrap();
        assert_eq!(capability_count(&document), 1);
        assert!(!document.to_string().contains("/home/"));
    }
    #[test]
    fn acpi_and_smbios_metadata_are_exported_without_raw_values() {
        use super::super::firmware_metadata::{
            AcpiTableObservation, FirmwareMetadata, SmbiosStructureObservation,
        };
        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("TestVendor".into());
        inventory.collected_at_ms = 1_000;
        let metadata = FirmwareMetadata {
            acpi_tables: vec![AcpiTableObservation {
                signature: "FACP".into(),
                length: 244,
                checksum_valid: true,
                source: "sysfs.acpi.tables".into(),
            }],
            acpi_note: None,
            smbios_structures: vec![SmbiosStructureObservation {
                structure_type: 1,
                type_name: "System Information".into(),
                length: 27,
                string_count: 3,
                strings: Vec::new(),
            }],
            smbios_note: None,
        };
        let document = platform_observation_with_metadata(
            &inventory,
            None,
            &PlatformExportOptions::default(),
            &metadata,
        )
        .unwrap();
        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(document["payload"]["acpiTables"][0]["signature"], "FACP");
        assert_eq!(
            document["payload"]["smbiosStructures"][0]["typeName"],
            "System Information"
        );
        let missing = document["payload"]["missingFields"].to_string();
        assert!(!missing.contains("acpiTables"));
        assert!(!missing.contains("smbiosStructures"));

        let acpi = acpi_observation("acpi-1", &metadata, 2_000).unwrap();
        assert!(validate_bytes(&serde_json::to_vec(&acpi).unwrap()).is_valid());
        let smbios = smbios_observation("smbios-1", &metadata, 2_000).unwrap();
        assert!(validate_bytes(&serde_json::to_vec(&smbios).unwrap()).is_valid());
        // Empty metadata is an explicit error, not an empty valid document.
        assert!(acpi_observation("acpi-2", &FirmwareMetadata::default(), 2_000).is_err());
        assert!(smbios_observation("smbios-2", &FirmwareMetadata::default(), 2_000).is_err());
    }

    #[test]
    fn absent_platform_identity_is_an_explicit_error() {
        let inventory = Inventory::default();
        let error =
            platform_observation(&inventory, None, &PlatformExportOptions::default()).unwrap_err();
        assert!(error.contains("identity is unavailable"));
        let outcome = validate_bytes(b"{}");
        assert!(!outcome.is_valid());
    }

    #[test]
    fn virtual_inventory_is_labelled_as_virtual() {
        let mut inventory = Inventory::default();
        inventory.os.virtualization = Some("kvm".into());
        inventory.dmi.system_vendor = Some("QEMU".into());
        let document =
            platform_observation(&inventory, None, &PlatformExportOptions::default()).unwrap();
        assert_eq!(
            document["observationDomain"],
            "virtual_machine_configuration"
        );
    }

    #[test]
    fn exchange_metric_names_are_tokens_and_do_not_collide() {
        assert_eq!(exchange_metric_name("cpu.utilization"), "cpu.utilization");
        let sensor = exchange_metric_name("acpi_fan@38c2b9fd:sensor.category.fan:Fan 1");
        assert!(super::super::is_token(&sensor, 128), "{sensor}");
        assert!(sensor.starts_with("acpi_fan-38c2b9fd"));
        let other = exchange_metric_name("acpi_fan@38c2b9fd:sensor.category.fan:Fan-1");
        assert_ne!(sensor, other);
        let long = exchange_metric_name(&"x".repeat(300));
        assert!(long.len() <= 128);
        assert!(super::super::is_token(&long, 128));
    }

    #[test]
    fn exchange_units_are_never_empty() {
        use crate::model::Unit;
        for unit in [
            Unit::Percent,
            Unit::Celsius,
            Unit::Hertz,
            Unit::Watts,
            Unit::Volts,
            Unit::Amperes,
            Unit::Rpm,
            Unit::Bytes,
            Unit::BytesPerSecond,
            Unit::Joules,
            Unit::Seconds,
            Unit::Count,
            Unit::LoadAverage,
            Unit::Text,
        ] {
            let token = exchange_unit(unit);
            assert!(!token.is_empty(), "{unit:?}");
            assert!(token.len() <= 32, "{unit:?}");
            assert!(token.is_ascii(), "{unit:?}");
        }
    }

    #[test]
    fn aggregates_are_exact_and_missing_is_not_zero() {
        let aggregate = TelemetryAggregate::from_points(
            "cpu.utilization",
            "percent",
            &[(0, Some(10.0)), (1, None), (2, Some(30.0))],
        );
        assert_eq!(aggregate.sample_count, 2);
        assert_eq!(aggregate.missing_samples, 1);
        assert_eq!(aggregate.min, Some(10.0));
        assert_eq!(aggregate.max, Some(30.0));
        assert_eq!(aggregate.mean, Some(20.0));
        let document = telemetry_window("window-1", 1_000, 3_000, &[aggregate]);
        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(document["payload"]["metrics"][0]["sampleCount"], 2);
        // No percentile is fabricated from min/max/mean.
        assert!(document["payload"]["metrics"][0].get("p95").is_none());
    }

    #[test]
    fn telemetry_aggregation_note_is_bounded() {
        let document = telemetry_window_with_aggregation(
            "window-note",
            1_000,
            2_000,
            &[TelemetryAggregate::from_points(
                "cpu.utilization",
                "percent",
                &[(1_000, Some(1.0))],
            )],
            &"x".repeat(300),
        );
        let note = document["payload"]["aggregation"].as_str().unwrap();
        assert_eq!(note.len(), 128);
        assert!(validate_bytes(&serde_json::to_vec(&document).unwrap()).is_valid());
    }

    #[test]
    fn benchmark_metadata_omits_unavailable_values() {
        let result = BenchmarkResult::empty(crate::benchmark::Workload::CpuInteger, 1);
        let document = benchmark_metadata("bench-1", &result);
        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(document["payload"]["metrics"][0]["name"], "cpu_integer");
    }
}
