//! Portable multi-host infrastructure evidence bundles.
//!
//! Bundles preserve the 0.8.0 principle that integrity is not authentication:
//! each section is hashed with SHA-256 and the manifest is hashed in turn. A
//! valid hash proves the bytes were not altered, not who produced them.
//!
//! Imported bundles are pure data. They are size-limited, schema-validated and
//! can never execute commands or change infrastructure.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::correlate::ClockQuality;
use super::storage::{FleetStorage, FleetStorageError, SampleQuery};

/// Bundle format identifier.
pub const FORMAT: &str = "hardwarescope.infrastructure-evidence";
/// Bundle format version.
pub const VERSION: u32 = 1;
/// Maximum imported bundle size.
pub const MAX_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum hosts in one bundle.
pub const MAX_HOSTS: usize = 1_000;
/// Maximum samples per host in one bundle.
pub const MAX_SAMPLES_PER_HOST: usize = 100_000;
/// Maximum string length in imported data.
pub const MAX_STRING: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum EvidenceError {
    #[error("bundle file {0} could not be read: {1}")]
    Read(String, std::io::Error),
    #[error("bundle file {0} could not be written: {1}")]
    Write(String, std::io::Error),
    #[error("bundle is {0} bytes, above the {MAX_BUNDLE_BYTES} byte limit")]
    TooLarge(u64),
    #[error("bundle is malformed: {0}")]
    Malformed(String),
    #[error("unsupported bundle format {0:?}")]
    UnsupportedFormat(String),
    #[error("unsupported bundle version {0}")]
    UnsupportedVersion(u32),
    #[error("bundle integrity check failed for section {0:?}")]
    Integrity(String),
    #[error("bundle manifest digest does not match")]
    Manifest,
    #[error(transparent)]
    Storage(#[from] FleetStorageError),
}

/// What to include in an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    pub hosts: Vec<String>,
    pub from_ms: u64,
    pub to_ms: u64,
    pub max_samples_per_host: usize,
}

/// One exported sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceSample {
    pub metric: String,
    pub device: Option<String>,
    pub unit: String,
    pub value: Option<f64>,
    pub availability: String,
    pub source: String,
    pub timestamp_ms: u64,
}

/// Sanitized host section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceHost {
    pub host_id: String,
    pub display_name: String,
    pub description: String,
    pub group: String,
    pub environment: String,
    pub role: String,
    pub tags: Vec<String>,
    pub os: String,
    pub kernel: String,
    pub architecture: String,
    pub agent_version: String,
    pub capabilities: Vec<String>,
    pub clock_quality: ClockQuality,
    pub samples: Vec<EvidenceSample>,
    pub events: Vec<EvidenceEvent>,
    pub alerts: Vec<EvidenceAlert>,
    pub containers: Vec<EvidenceContainer>,
    pub services: Vec<EvidenceService>,
    pub service_checks: Vec<EvidenceCheck>,
    /// Gaps longer than three expected intervals.
    pub missing_intervals: Vec<MissingInterval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceEvent {
    pub kind: String,
    pub severity: String,
    pub timestamp_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceAlert {
    pub rule_id: String,
    pub severity: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub value: Option<f64>,
    pub threshold: Option<f64>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceContainer {
    pub name: String,
    pub image: String,
    pub state: String,
    pub health: Option<String>,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceService {
    pub unit: String,
    pub active_state: String,
    pub sub_state: String,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceCheck {
    pub name: String,
    pub target: String,
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub checked_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingInterval {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Integrity metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Integrity {
    pub algorithm: String,
    pub sections: BTreeMap<String, String>,
    pub manifest_sha256: String,
}

/// Provenance of the export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub collector_version: String,
    pub schema_version: u32,
    pub exported_at_ms: u64,
    pub from_ms: u64,
    pub to_ms: u64,
    pub host_count: usize,
    pub note: String,
}

/// A complete infrastructure evidence bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfrastructureEvidence {
    pub format: String,
    pub version: u32,
    pub provenance: Provenance,
    pub hosts: Vec<EvidenceHost>,
    pub integrity: Integrity,
}

impl InfrastructureEvidence {
    /// Export selected hosts and ranges from a collector database.
    pub fn export(
        storage: &FleetStorage,
        options: &ExportOptions,
        exported_at_ms: u64,
    ) -> Result<Self, EvidenceError> {
        if options.to_ms <= options.from_ms {
            return Err(EvidenceError::Malformed(
                "time range must have a positive span".into(),
            ));
        }
        if options.hosts.len() > MAX_HOSTS {
            return Err(EvidenceError::Malformed("too many hosts requested".into()));
        }
        let limit = options.max_samples_per_host.clamp(1, MAX_SAMPLES_PER_HOST);
        let mut hosts = Vec::new();
        for host_id in &options.hosts {
            let Some(host) = storage.host(host_id)? else {
                continue;
            };
            let samples = storage.query_samples(&SampleQuery {
                host_id: host_id.clone(),
                metric: None,
                from_ms: Some(options.from_ms),
                to_ms: Some(options.to_ms),
                limit: limit as u32,
            })?;
            let events = storage
                .events(host_id, Some(options.from_ms), limit as u32)?
                .into_iter()
                .filter(|event| event.timestamp_ms <= options.to_ms)
                .map(|event| EvidenceEvent {
                    kind: event.kind,
                    severity: event.severity,
                    timestamp_ms: event.timestamp_ms,
                    message: event.message,
                })
                .collect();
            let alerts = storage
                .alert_history(host_id, 10_000)?
                .into_iter()
                .filter(|alert| alert.started_at_ms <= options.to_ms)
                .map(|alert| EvidenceAlert {
                    rule_id: alert.rule_id,
                    severity: alert.severity,
                    started_at_ms: alert.started_at_ms,
                    ended_at_ms: alert.ended_at_ms,
                    value: alert.value,
                    threshold: alert.threshold,
                    message: alert.message,
                })
                .collect();
            let containers = storage
                .containers(host_id)?
                .into_iter()
                .map(|container| EvidenceContainer {
                    name: container.name,
                    image: container.image,
                    state: container.state,
                    health: container.health,
                    cpu_percent: container.cpu_percent,
                    memory_bytes: container.memory_bytes,
                })
                .collect();
            let services = storage
                .services(host_id)?
                .into_iter()
                .map(|service| EvidenceService {
                    unit: service.unit,
                    active_state: service.active_state,
                    sub_state: service.sub_state,
                    failed: service.failed,
                })
                .collect();
            let service_checks = storage
                .service_checks(host_id)?
                .into_iter()
                .filter(|check| {
                    check.checked_at_ms >= options.from_ms && check.checked_at_ms <= options.to_ms
                })
                .map(|check| EvidenceCheck {
                    name: check.name,
                    target: check.target,
                    ok: check.ok,
                    latency_ms: check.latency_ms,
                    checked_at_ms: check.checked_at_ms,
                })
                .collect();
            let missing_intervals = missing_intervals(&samples, host.expected_interval_ms);
            hosts.push(EvidenceHost {
                host_id: host.host_id,
                display_name: host.display_name,
                description: host.description,
                group: host.group,
                environment: host.environment,
                role: host.role,
                tags: host.tags,
                os: host.os,
                kernel: host.kernel,
                architecture: host.architecture,
                agent_version: host.agent_version,
                capabilities: host.capabilities,
                clock_quality: ClockQuality::Unknown,
                samples: samples
                    .into_iter()
                    .map(|sample| EvidenceSample {
                        metric: sample.metric,
                        device: sample.device,
                        unit: sample.unit,
                        value: sample.value,
                        availability: sample.availability,
                        source: sample.source,
                        timestamp_ms: sample.timestamp_ms,
                    })
                    .collect(),
                events,
                alerts,
                containers,
                services,
                service_checks,
                missing_intervals,
            });
        }
        hosts.sort_by(|left, right| left.host_id.cmp(&right.host_id));
        let provenance = Provenance {
            collector_version: crate::VERSION.to_string(),
            schema_version: super::FLEET_SCHEMA_VERSION,
            exported_at_ms,
            from_ms: options.from_ms,
            to_ms: options.to_ms,
            host_count: hosts.len(),
            note: "Integrity hashes prove the bundle was not altered; they do not authenticate the author."
                .into(),
        };
        let mut bundle = Self {
            format: FORMAT.into(),
            version: VERSION,
            provenance,
            hosts,
            integrity: Integrity {
                algorithm: "sha256".into(),
                sections: BTreeMap::new(),
                manifest_sha256: String::new(),
            },
        };
        bundle.seal();
        Ok(bundle)
    }

    /// Compute section and manifest hashes.
    pub fn seal(&mut self) {
        let mut sections = BTreeMap::new();
        for (name, bytes) in self.section_bytes() {
            sections.insert(name, super::crypto::sha256_hex(&bytes));
        }
        self.integrity.sections = sections;
        self.integrity.manifest_sha256 = super::crypto::sha256_hex(&self.manifest_bytes());
    }

    fn section_bytes(&self) -> Vec<(String, Vec<u8>)> {
        let mut sections = Vec::new();
        sections.push((
            "provenance".to_string(),
            serde_json::to_vec(&self.provenance).unwrap_or_default(),
        ));
        for host in &self.hosts {
            sections.push((
                format!("host:{}", host.host_id),
                serde_json::to_vec(host).unwrap_or_default(),
            ));
        }
        sections
    }

    fn manifest_bytes(&self) -> Vec<u8> {
        let manifest = serde_json::json!({
            "format": self.format,
            "version": self.version,
            "sections": self.integrity.sections,
        });
        serde_json::to_vec(&manifest).unwrap_or_default()
    }

    /// Verify section and manifest hashes.
    pub fn verify(&self) -> Result<(), EvidenceError> {
        if self.format != FORMAT {
            return Err(EvidenceError::UnsupportedFormat(self.format.clone()));
        }
        if self.version != VERSION {
            return Err(EvidenceError::UnsupportedVersion(self.version));
        }
        for (name, bytes) in self.section_bytes() {
            let expected = self
                .integrity
                .sections
                .get(&name)
                .ok_or_else(|| EvidenceError::Integrity(name.clone()))?;
            if &super::crypto::sha256_hex(&bytes) != expected {
                return Err(EvidenceError::Integrity(name));
            }
        }
        if self.integrity.sections.len() != self.hosts.len() + 1 {
            return Err(EvidenceError::Integrity("manifest".into()));
        }
        if super::crypto::sha256_hex(&self.manifest_bytes()) != self.integrity.manifest_sha256 {
            return Err(EvidenceError::Manifest);
        }
        Ok(())
    }

    /// Serialize to pretty JSON.
    pub fn to_json(&self) -> Result<String, EvidenceError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| EvidenceError::Malformed(error.to_string()))
    }

    /// Write to a file.
    pub fn save(&self, path: &Path) -> Result<(), EvidenceError> {
        let text = self.to_json()?;
        std::fs::write(path, text)
            .map_err(|error| EvidenceError::Write(path.display().to_string(), error))
    }

    /// Import an untrusted bundle and validate it.
    pub fn import(bytes: &[u8]) -> Result<Self, EvidenceError> {
        if bytes.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(bytes.len() as u64));
        }
        let bundle: Self = serde_json::from_slice(bytes)
            .map_err(|error| EvidenceError::Malformed(error.to_string()))?;
        bundle.validate()?;
        bundle.verify()?;
        Ok(bundle)
    }

    /// Load from a path with a size limit.
    pub fn load(path: &Path) -> Result<Self, EvidenceError> {
        let metadata = std::fs::metadata(path)
            .map_err(|error| EvidenceError::Read(path.display().to_string(), error))?;
        if metadata.len() > MAX_BUNDLE_BYTES {
            return Err(EvidenceError::TooLarge(metadata.len()));
        }
        let bytes = std::fs::read(path)
            .map_err(|error| EvidenceError::Read(path.display().to_string(), error))?;
        Self::import(&bytes)
    }

    /// Structural validation of untrusted fields.
    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self.format != FORMAT {
            return Err(EvidenceError::UnsupportedFormat(self.format.clone()));
        }
        if self.version != VERSION {
            return Err(EvidenceError::UnsupportedVersion(self.version));
        }
        if self.hosts.len() > MAX_HOSTS {
            return Err(EvidenceError::Malformed("too many hosts".into()));
        }
        if self.integrity.algorithm != "sha256" {
            return Err(EvidenceError::Malformed(
                "only sha256 integrity is supported".into(),
            ));
        }
        if self.provenance.host_count != self.hosts.len() {
            return Err(EvidenceError::Malformed(
                "provenance host count does not match".into(),
            ));
        }
        for host in &self.hosts {
            check(&host.host_id)?;
            check(&host.display_name)?;
            check(&host.group)?;
            if host.samples.len() > MAX_SAMPLES_PER_HOST {
                return Err(EvidenceError::Malformed("too many samples".into()));
            }
            for sample in &host.samples {
                check(&sample.metric)?;
                check(&sample.unit)?;
                check(&sample.source)?;
                if let Some(value) = sample.value
                    && !value.is_finite()
                {
                    return Err(EvidenceError::Malformed("non-finite sample".into()));
                }
            }
            for event in &host.events {
                check(&event.kind)?;
                check(&event.message)?;
            }
        }
        Ok(())
    }
}

fn missing_intervals(
    samples: &[super::storage::StoredSample],
    expected_interval_ms: u64,
) -> Vec<MissingInterval> {
    let expected = expected_interval_ms.max(1);
    let mut timestamps: Vec<u64> = samples.iter().map(|sample| sample.timestamp_ms).collect();
    timestamps.sort_unstable();
    timestamps.dedup();
    let mut intervals = Vec::new();
    for pair in timestamps.windows(2) {
        let gap = pair[1].saturating_sub(pair[0]);
        if gap > expected.saturating_mul(3) {
            intervals.push(MissingInterval {
                start_ms: pair[0].saturating_add(expected),
                end_ms: pair[1],
            });
        }
        if intervals.len() >= 1_000 {
            break;
        }
    }
    intervals
}

fn check(value: &str) -> Result<(), EvidenceError> {
    if value.len() > MAX_STRING || value.contains('\0') {
        return Err(EvidenceError::Malformed("string field is invalid".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::protocol::{HostRegistration, MetricSample, TelemetryBatch};
    use crate::model::availability::Availability;
    use std::collections::BTreeMap;

    const HOST: &str = "h_eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

    fn storage() -> FleetStorage {
        let storage = FleetStorage::in_memory().unwrap();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "edge".into(),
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

    fn batch(timestamp: u64) -> TelemetryBatch {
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
                value: Some(10.0),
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

    fn options() -> ExportOptions {
        ExportOptions {
            hosts: vec![HOST.into()],
            from_ms: 0,
            to_ms: 100_000,
            max_samples_per_host: 1_000,
        }
    }

    #[test]
    fn export_import_round_trip() {
        let storage = storage();
        storage.ingest_batch(&batch(1_000), "h", 1_100).unwrap();
        storage.ingest_batch(&batch(20_000), "h", 20_100).unwrap();
        let bundle = InfrastructureEvidence::export(&storage, &options(), 30_000).unwrap();
        bundle.verify().unwrap();
        let json = bundle.to_json().unwrap();
        let imported = InfrastructureEvidence::import(json.as_bytes()).unwrap();
        assert_eq!(imported, bundle);
        assert_eq!(imported.hosts[0].samples.len(), 2);
        assert_eq!(imported.hosts[0].missing_intervals.len(), 1);
    }

    #[test]
    fn tampering_is_detected() {
        let storage = storage();
        storage.ingest_batch(&batch(1_000), "h", 1_100).unwrap();
        let bundle = InfrastructureEvidence::export(&storage, &options(), 30_000).unwrap();
        let mut value: serde_json::Value = serde_json::to_value(&bundle).unwrap();
        value["hosts"][0]["display_name"] = serde_json::json!("tampered");
        let bytes = serde_json::to_vec(&value).unwrap();
        assert!(matches!(
            InfrastructureEvidence::import(&bytes),
            Err(EvidenceError::Integrity(_))
        ));
    }

    #[test]
    fn oversized_and_malformed_bundles_are_rejected() {
        assert!(matches!(
            InfrastructureEvidence::import(b"{not json"),
            Err(EvidenceError::Malformed(_))
        ));
        let mut bundle = InfrastructureEvidence::export(&storage(), &options(), 1).unwrap();
        bundle.version = 99;
        let bytes = serde_json::to_vec(&bundle).unwrap();
        assert!(matches!(
            InfrastructureEvidence::import(&bytes),
            Err(EvidenceError::UnsupportedVersion(99))
        ));
    }

    #[test]
    fn bundles_never_contain_credentials_or_keys() {
        let storage = storage();
        storage.ingest_batch(&batch(1_000), "h", 1_100).unwrap();
        let bundle = InfrastructureEvidence::export(&storage, &options(), 30_000).unwrap();
        let json = bundle.to_json().unwrap();
        for forbidden in ["host_key", "token", "private", "password", "secret"] {
            assert!(
                !json.to_lowercase().contains(forbidden),
                "bundle contains {forbidden}"
            );
        }
    }

    #[test]
    fn missing_intervals_are_not_silently_completed() {
        let samples = vec![
            super::super::storage::StoredSample {
                metric: "m".into(),
                device: None,
                unit: "u".into(),
                value: Some(1.0),
                availability: "available".into(),
                source: "s".into(),
                timestamp_ms: 1_000,
            },
            super::super::storage::StoredSample {
                metric: "m".into(),
                device: None,
                unit: "u".into(),
                value: Some(1.0),
                availability: "available".into(),
                source: "s".into(),
                timestamp_ms: 10_000,
            },
        ];
        let intervals = missing_intervals(&samples, 1_000);
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].start_ms, 2_000);
        assert_eq!(intervals[0].end_ms, 10_000);
    }

    #[test]
    fn unknown_hosts_are_skipped() {
        let mut options = options();
        options.hosts = vec!["h_ffffffffffffffffffffffffffffffff".into()];
        let bundle = InfrastructureEvidence::export(&storage(), &options, 1).unwrap();
        assert!(bundle.hosts.is_empty());
    }
}
