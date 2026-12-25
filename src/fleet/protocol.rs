//! Versioned agent/collector telemetry protocol.
//!
//! Frames are a 4-byte big-endian length followed by UTF-8 JSON. The length is
//! bounded before allocation, and every decoded message is validated field by
//! field because agents and imported data are untrusted.
//!
//! Version policy: the major protocol number is exchanged explicitly. This
//! collector supports exactly [`MIN_SUPPORTED`]..=[`PROTOCOL_VERSION`] and
//! rejects anything else with [`ErrorCode::UnsupportedVersion`]. Additive
//! optional fields are backward compatible; removing or reinterpreting a
//! field requires a new protocol version.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::availability::Availability;

/// Current protocol version.
pub const PROTOCOL_VERSION: u32 = 1;
/// Oldest protocol version this build accepts.
pub const MIN_SUPPORTED: u32 = 1;
/// Hard frame limit (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// Maximum samples in one telemetry batch.
pub const MAX_BATCH_SAMPLES: usize = 4096;
/// Maximum events in one telemetry batch.
pub const MAX_BATCH_EVENTS: usize = 256;
/// Maximum anomalies in one telemetry batch.
pub const MAX_BATCH_ANOMALIES: usize = 256;
/// Maximum collector-health rows in one telemetry batch.
pub const MAX_COLLECTOR_HEALTH: usize = 64;
/// Maximum labels on one metric sample.
pub const MAX_LABELS: usize = 8;
/// Maximum length of a free-form string field.
pub const MAX_STRING: usize = 256;
/// Maximum length of a description field.
pub const MAX_DESCRIPTION: usize = 1024;
/// Maximum capabilities in one registration.
pub const MAX_CAPABILITIES: usize = 256;
/// Maximum tags on one host.
pub const MAX_TAGS: usize = 32;
/// Largest accepted timestamp (fits a signed 64-bit SQLite integer).
pub const MAX_TIMESTAMP_MS: u64 = i64::MAX as u64;
/// Largest clock offset a heartbeat may report: one day.
pub const MAX_CLOCK_OFFSET_MS: u64 = 86_400_000;
/// Default allowed clock difference for request authentication.
pub const DEFAULT_CLOCK_SKEW_MS: u64 = 300_000;

/// Current wall-clock time in milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("frame is {0} bytes, above the {MAX_FRAME_BYTES} byte limit")]
    TooLarge(u64),
    #[error("frame length is zero")]
    Empty,
    #[error("frame is not valid UTF-8")]
    InvalidUtf8,
    #[error("frame JSON is malformed: {0}")]
    Malformed(String),
    #[error(
        "unsupported protocol version {found} (supported {MIN_SUPPORTED}..={PROTOCOL_VERSION})"
    )]
    UnsupportedVersion { found: u32 },
    #[error("invalid field {field}: {reason}")]
    InvalidField { field: String, reason: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Structured error codes returned to clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    Duplicate,
    PayloadTooLarge,
    UnsupportedVersion,
    RateLimited,
    Unavailable,
    Internal,
}

impl ErrorCode {
    /// Stable machine-readable string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::Duplicate => "duplicate",
            Self::PayloadTooLarge => "payload_too_large",
            Self::UnsupportedVersion => "unsupported_version",
            Self::RateLimited => "rate_limited",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }
}

/// Authentication envelope attached to every non-enrollment request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestAuth {
    pub host_id: String,
    pub key_generation: u32,
    /// Random single-use value, at most 64 hex characters.
    pub nonce: String,
    /// SHA-256 of the serialized request body.
    pub body_sha256: String,
    /// HMAC-SHA256 over [`super::crypto::signing_context`].
    pub mac: String,
}

/// One agent request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientFrame {
    pub protocol: u32,
    pub request_id: String,
    pub sent_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<RequestAuth>,
    pub message: ClientMessage,
}

/// Agent-to-collector messages. There is deliberately no command variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Enroll(EnrollRequest),
    Inventory(HostInventory),
    Telemetry(TelemetryBatch),
    Heartbeat(Heartbeat),
    Status(AgentStatus),
    /// Result of an explicitly authorized local benchmark.
    BenchmarkResult(BenchmarkReport),
}

/// Initial enrollment using a short-lived, single-use token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnrollRequest {
    pub token: String,
    /// Stable agent-generated identity. Never an IP address or hostname.
    pub host_id: String,
    pub host: HostRegistration,
}

/// Metadata an agent registers once (or on explicit change).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HostRegistration {
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub kernel: String,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub agent_version: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Static inventory report, deliberately bounded and non-identifying.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HostInventory {
    pub host_id: String,
    pub agent_instance_id: String,
    pub session_id: String,
    pub collected_at_ms: u64,
    pub cpu_model: Option<String>,
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    pub memory_total_bytes: u64,
    pub os: Option<String>,
    pub kernel: Option<String>,
    pub architecture: String,
    pub virtualization: Option<String>,
    pub gpu_names: Vec<String>,
    pub disk_names: Vec<String>,
    pub network_interfaces: Vec<String>,
    pub capabilities: Vec<CapabilityReport>,
}

/// Availability of one collection capability on a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub name: String,
    pub availability: Availability,
    #[serde(default)]
    pub detail: String,
}

/// One measurement. A missing value is an explicit availability state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub metric: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    pub availability: Availability,
    pub source: String,
    /// When the agent collected the value (not when the collector stored it).
    pub timestamp_ms: u64,
}

/// Hardware or infrastructure event observed by the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEvent {
    pub kind: String,
    pub severity: EventSeverity,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub device: Option<String>,
    pub message: String,
    #[serde(default)]
    pub details: BTreeMap<String, String>,
}

/// Severity of an event or alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSeverity {
    Info,
    Notice,
    Warning,
    Critical,
}

/// Statistical anomaly observed by the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnomalyObservation {
    pub metric: String,
    pub timestamp_ms: u64,
    pub value: f64,
    pub expected: f64,
    pub deviation: f64,
    pub method: String,
}

/// Health of one collector on the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorHealth {
    pub collector: String,
    pub availability: Availability,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub errors: u64,
}

/// One telemetry batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryBatch {
    /// Client-generated unique identifier used for duplicate suppression.
    pub batch_id: String,
    pub host_id: String,
    pub agent_instance_id: String,
    /// Boot/session identifier; changes on reboot or agent restart.
    pub session_id: String,
    /// Kernel boot identifier, used to distinguish a reboot from a restart
    /// and to detect two instances claiming the same boot.
    #[serde(default)]
    pub boot_id: String,
    /// Monotonic per-session sequence number.
    pub sequence: u64,
    pub collected_at_ms: u64,
    pub samples: Vec<MetricSample>,
    #[serde(default)]
    pub events: Vec<HostEvent>,
    #[serde(default)]
    pub anomalies: Vec<AnomalyObservation>,
    #[serde(default)]
    pub collector_health: Vec<CollectorHealth>,
    #[serde(default)]
    pub containers: Vec<ContainerObservation>,
    #[serde(default)]
    pub services: Vec<ServiceObservation>,
    #[serde(default)]
    pub service_checks: Vec<ServiceCheckObservation>,
}

/// Read-only Docker container observation. Never includes environment
/// variables, mounts, secrets or logs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContainerObservation {
    pub container_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    #[serde(default)]
    pub health: Option<String>,
    #[serde(default)]
    pub restart_count: Option<u64>,
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    #[serde(default)]
    pub network_rx_bytes: Option<u64>,
    #[serde(default)]
    pub network_tx_bytes: Option<u64>,
    #[serde(default)]
    pub block_read_bytes: Option<u64>,
    #[serde(default)]
    pub block_write_bytes: Option<u64>,
    pub observed_at_ms: u64,
}

/// Read-only systemd unit observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceObservation {
    pub unit: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    #[serde(default)]
    pub active_enter_ms: Option<u64>,
    #[serde(default)]
    pub inactive_enter_ms: Option<u64>,
    #[serde(default)]
    pub main_pid: Option<u32>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub cpu_nanoseconds: Option<u64>,
    #[serde(default)]
    pub n_restarts: Option<u64>,
    pub failed: bool,
    pub observed_at_ms: u64,
}

/// Result of one explicitly configured service health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCheckObservation {
    pub name: String,
    pub target: String,
    pub ok: bool,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub detail: String,
    pub checked_at_ms: u64,
}

/// Lightweight liveness message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub host_id: String,
    pub agent_instance_id: String,
    pub session_id: String,
    #[serde(default)]
    pub boot_id: String,
    pub sequence: u64,
    pub sent_at_ms: u64,
    pub expected_interval_ms: u64,
    pub spool_batches: u64,
    pub spool_bytes: u64,
    pub dropped_batches: u64,
    /// Agent clock discipline as reported by the local OS.
    #[serde(default)]
    pub clock_quality: AgentClockQuality,
    /// Observed difference between collector and agent wall clocks in
    /// milliseconds (positive means the agent is behind). Includes network
    /// delay, so it is an estimate, not an exact offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_offset_ms: Option<i64>,
}

/// Agent-side clock discipline state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentClockQuality {
    Synchronized,
    Unsynchronized,
    #[default]
    Unknown,
}

impl AgentClockQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Synchronized => "synchronized",
            Self::Unsynchronized => "unsynchronized",
            Self::Unknown => "unknown",
        }
    }
}

/// Agent self-observability report.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentStatus {
    pub host_id: String,
    pub agent_instance_id: String,
    pub session_id: String,
    pub agent_version: String,
    pub uptime_s: u64,
    pub cpu_percent: Option<f64>,
    pub rss_bytes: Option<u64>,
    pub spool_batches: u64,
    pub spool_bytes: u64,
    pub sent_batches: u64,
    pub retried_batches: u64,
    pub dropped_batches: u64,
    pub last_error: Option<String>,
}

/// Collector response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerFrame {
    pub protocol: u32,
    pub request_id: String,
    pub server_time_ms: u64,
    #[serde(flatten)]
    pub result: ServerResult,
}

/// Success or structured error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ServerResult {
    Ok { body: ResponseBody },
    Error { code: ErrorCode, message: String },
}

/// Successful response payloads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseBody {
    Enrolled(EnrollResponse),
    Ack(Ack),
    Pong {
        server_time_ms: u64,
        /// A queued benchmark the agent may run only with a local-owner grant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pending_benchmark: Option<BenchmarkJob>,
    },
    Accepted {
        kind: String,
    },
}

/// A benchmark request relayed by the collector. It is a bounded, typed job,
/// never a command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkJob {
    pub request_id: String,
    pub workload: String,
    pub duration_ms: u64,
    pub threads: u32,
    pub storage_file_bytes: u64,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub nonce: String,
}

impl BenchmarkJob {
    /// Canonical text signed by the local owner's authorization key.
    pub fn signing_text(&self) -> String {
        format!(
            "hardwarescope-benchmark-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.request_id,
            self.workload,
            self.duration_ms,
            self.threads,
            self.storage_file_bytes,
            self.issued_at_ms,
            self.expires_at_ms,
            self.nonce
        )
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_token("request_id", &self.request_id, 64)?;
        check_string("workload", &self.workload, 64)?;
        if self.workload.is_empty()
            || !self
                .workload
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(invalid(
                "workload",
                "must be a lower-case workload identifier",
            ));
        }
        if !(100..=300_000).contains(&self.duration_ms) {
            return Err(invalid("duration_ms", "must be 100 ms..=5 minutes"));
        }
        if !(1..=64).contains(&self.threads) {
            return Err(invalid("threads", "must be 1..=64"));
        }
        if self.storage_file_bytes > 1024 * 1024 * 1024 {
            return Err(invalid("storage_file_bytes", "must be at most 1 GiB"));
        }
        check_timestamp("issued_at_ms", self.issued_at_ms)?;
        check_timestamp("expires_at_ms", self.expires_at_ms)?;
        if self.expires_at_ms <= self.issued_at_ms {
            return Err(invalid("expires_at_ms", "must be after issuance"));
        }
        check_token("nonce", &self.nonce, 64)?;
        Ok(())
    }
}

/// Status of a benchmark attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkStatus {
    Running,
    Completed,
    Failed,
    Rejected,
    Cancelled,
    Interrupted,
}

impl BenchmarkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Bounded result sent back by the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkReport {
    pub request_id: String,
    pub host_id: String,
    pub workload: String,
    pub started_at_ms: u64,
    pub duration_ms: u64,
    pub status: BenchmarkStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of a successful enrollment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollResponse {
    pub host_id: String,
    pub display_name: String,
    pub key_generation: u32,
    /// Per-host key material, delivered only over the authenticated TLS
    /// channel during enrollment.
    pub host_key: String,
    pub server_time_ms: u64,
    pub collector_version: String,
    pub protocol: u32,
    pub expected_interval_ms: u64,
}

/// Acknowledgement of a stored (or already stored) batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    pub batch_id: String,
    pub accepted_samples: u64,
    pub duplicate: bool,
    pub server_time_ms: u64,
}

impl ClientFrame {
    /// Validate protocol version, identifiers, timestamps and payload bounds.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if !(MIN_SUPPORTED..=PROTOCOL_VERSION).contains(&self.protocol) {
            return Err(ProtocolError::UnsupportedVersion {
                found: self.protocol,
            });
        }
        check_token("request_id", &self.request_id, 64)?;
        check_timestamp("sent_at_ms", self.sent_at_ms)?;
        match &self.message {
            ClientMessage::Enroll(enroll) => {
                check_token("token", &enroll.token, 128)?;
                check_host_id("host_id", &enroll.host_id)?;
                enroll.host.validate()?;
            }
            ClientMessage::Inventory(inventory) => inventory.validate()?,
            ClientMessage::Telemetry(batch) => batch.validate()?,
            ClientMessage::Heartbeat(heartbeat) => heartbeat.validate()?,
            ClientMessage::Status(status) => {
                check_host_id("host_id", &status.host_id)?;
                check_token("agent_instance_id", &status.agent_instance_id, 64)?;
                check_token("session_id", &status.session_id, 64)?;
                check_string("agent_version", &status.agent_version, 64)?;
                if let Some(cpu) = status.cpu_percent
                    && (!cpu.is_finite() || !(0.0..=100.0).contains(&cpu))
                {
                    return Err(invalid("cpu_percent", "must be 0..=100"));
                }
                if let Some(error) = &status.last_error {
                    check_string("last_error", error, MAX_STRING)?;
                }
            }
            ClientMessage::BenchmarkResult(report) => report.validate()?,
        }
        Ok(())
    }
}

impl BenchmarkReport {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_token("request_id", &self.request_id, 64)?;
        check_host_id("host_id", &self.host_id)?;
        check_string("workload", &self.workload, 64)?;
        check_timestamp("started_at_ms", self.started_at_ms)?;
        if self.duration_ms > 300_000 {
            return Err(invalid("duration_ms", "must be at most 5 minutes"));
        }
        if let Some(json) = &self.result_json {
            if !matches!(
                self.status,
                BenchmarkStatus::Completed | BenchmarkStatus::Failed
            ) {
                return Err(invalid(
                    "result_json",
                    "is only accepted for completed or failed runs",
                ));
            }
            if json.len() > 64 * 1024 {
                return Err(invalid("result_json", "is larger than 64 KiB"));
            }
            let value: serde_json::Value = serde_json::from_str(json)
                .map_err(|_| invalid("result_json", "is not valid JSON"))?;
            if !value.is_object() {
                return Err(invalid("result_json", "must be a JSON object"));
            }
        }
        if let Some(error) = &self.error {
            check_string("error", error, MAX_STRING)?;
        }
        Ok(())
    }
}

impl HostRegistration {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_string("display_name", &self.display_name, MAX_STRING)?;
        if self.display_name.trim().is_empty() {
            return Err(invalid("display_name", "must not be empty"));
        }
        check_string("description", &self.description, MAX_DESCRIPTION)?;
        check_string("group", &self.group, MAX_STRING)?;
        check_string("environment", &self.environment, MAX_STRING)?;
        check_string("role", &self.role, MAX_STRING)?;
        check_string("os", &self.os, MAX_STRING)?;
        check_string("kernel", &self.kernel, MAX_STRING)?;
        check_string("architecture", &self.architecture, MAX_STRING)?;
        check_string("agent_version", &self.agent_version, 64)?;
        if self.tags.len() > MAX_TAGS {
            return Err(invalid("tags", "too many tags"));
        }
        for tag in &self.tags {
            check_string("tag", tag, 64)?;
        }
        if self.capabilities.len() > MAX_CAPABILITIES {
            return Err(invalid("capabilities", "too many entries"));
        }
        for capability in &self.capabilities {
            check_string("capability", capability, 96)?;
        }
        Ok(())
    }
}

impl HostInventory {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_host_id("host_id", &self.host_id)?;
        check_token("agent_instance_id", &self.agent_instance_id, 64)?;
        check_token("session_id", &self.session_id, 64)?;
        check_timestamp("collected_at_ms", self.collected_at_ms)?;
        if let Some(model) = &self.cpu_model {
            check_string("cpu_model", model, MAX_STRING)?;
        }
        if let Some(os) = &self.os {
            check_string("os", os, MAX_STRING)?;
        }
        if let Some(kernel) = &self.kernel {
            check_string("kernel", kernel, MAX_STRING)?;
        }
        check_string("architecture", &self.architecture, MAX_STRING)?;
        if let Some(virtualization) = &self.virtualization {
            check_string("virtualization", virtualization, MAX_STRING)?;
        }
        for list in [&self.gpu_names, &self.disk_names, &self.network_interfaces] {
            if list.len() > MAX_CAPABILITIES {
                return Err(invalid("inventory list", "too many entries"));
            }
            for item in list {
                check_string("inventory item", item, MAX_STRING)?;
            }
        }
        if self.capabilities.len() > MAX_CAPABILITIES {
            return Err(invalid("capabilities", "too many entries"));
        }
        for capability in &self.capabilities {
            check_string("capability", &capability.name, 96)?;
            check_string("capability detail", &capability.detail, MAX_STRING)?;
        }
        Ok(())
    }
}

impl TelemetryBatch {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_batch_id("batch_id", &self.batch_id)?;
        check_host_id("host_id", &self.host_id)?;
        check_token("agent_instance_id", &self.agent_instance_id, 64)?;
        check_token("session_id", &self.session_id, 64)?;
        if !self.boot_id.is_empty() {
            check_token("boot_id", &self.boot_id, 64)?;
        }
        check_timestamp("collected_at_ms", self.collected_at_ms)?;
        if self.samples.len() > MAX_BATCH_SAMPLES {
            return Err(invalid("samples", "too many samples"));
        }
        if self.events.len() > MAX_BATCH_EVENTS {
            return Err(invalid("events", "too many events"));
        }
        if self.anomalies.len() > MAX_BATCH_ANOMALIES {
            return Err(invalid("anomalies", "too many anomalies"));
        }
        if self.collector_health.len() > MAX_COLLECTOR_HEALTH {
            return Err(invalid("collector_health", "too many entries"));
        }
        if self.containers.len() > 256 {
            return Err(invalid("containers", "too many entries"));
        }
        if self.services.len() > 256 {
            return Err(invalid("services", "too many entries"));
        }
        if self.service_checks.len() > 64 {
            return Err(invalid("service_checks", "too many entries"));
        }
        for container in &self.containers {
            check_token("container_id", &container.container_id, 128)?;
            check_string("container name", &container.name, MAX_STRING)?;
            check_string("container image", &container.image, MAX_STRING)?;
            check_string("container state", &container.state, 64)?;
            if let Some(health) = &container.health {
                check_string("container health", health, 64)?;
            }
            check_timestamp("container observed_at_ms", container.observed_at_ms)?;
            for value in [
                container.cpu_percent,
                container.memory_bytes.map(|value| value as f64),
                container.memory_limit_bytes.map(|value| value as f64),
            ]
            .into_iter()
            .flatten()
            {
                if !value.is_finite() || value < 0.0 {
                    return Err(invalid(
                        "container value",
                        "must be finite and non-negative",
                    ));
                }
            }
        }
        for service in &self.services {
            check_string("service unit", &service.unit, 128)?;
            check_string("service load state", &service.load_state, 64)?;
            check_string("service active state", &service.active_state, 64)?;
            check_string("service sub state", &service.sub_state, 64)?;
            check_timestamp("service observed_at_ms", service.observed_at_ms)?;
        }
        for check in &self.service_checks {
            check_string("service check name", &check.name, 64)?;
            check_string("service check target", &check.target, MAX_STRING)?;
            check_string("service check detail", &check.detail, MAX_STRING)?;
            check_timestamp("service check checked_at_ms", check.checked_at_ms)?;
        }
        for sample in &self.samples {
            sample.validate()?;
        }
        for event in &self.events {
            check_string("event kind", &event.kind, 96)?;
            check_timestamp("event timestamp", event.timestamp_ms)?;
            check_string("event message", &event.message, MAX_DESCRIPTION)?;
            if let Some(device) = &event.device {
                check_string("event device", device, MAX_STRING)?;
            }
            if event.details.len() > MAX_LABELS {
                return Err(invalid("event details", "too many entries"));
            }
            for (key, value) in &event.details {
                check_string("event detail key", key, 64)?;
                check_string("event detail value", value, MAX_STRING)?;
            }
        }
        for anomaly in &self.anomalies {
            check_string("anomaly metric", &anomaly.metric, 96)?;
            check_timestamp("anomaly timestamp", anomaly.timestamp_ms)?;
            if !anomaly.value.is_finite()
                || !anomaly.expected.is_finite()
                || !anomaly.deviation.is_finite()
            {
                return Err(invalid("anomaly", "values must be finite"));
            }
            check_string("anomaly method", &anomaly.method, 64)?;
        }
        for health in &self.collector_health {
            check_string("collector", &health.collector, 96)?;
            check_string("collector detail", &health.detail, MAX_STRING)?;
        }
        Ok(())
    }
}

impl Heartbeat {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_host_id("host_id", &self.host_id)?;
        check_token("agent_instance_id", &self.agent_instance_id, 64)?;
        check_token("session_id", &self.session_id, 64)?;
        if !self.boot_id.is_empty() {
            check_token("boot_id", &self.boot_id, 64)?;
        }
        check_timestamp("sent_at_ms", self.sent_at_ms)?;
        if self.expected_interval_ms == 0 || self.expected_interval_ms > 86_400_000 {
            return Err(invalid(
                "expected_interval_ms",
                "must be between 1 ms and one day",
            ));
        }
        if let Some(offset) = self.clock_offset_ms
            && offset.unsigned_abs() > MAX_CLOCK_OFFSET_MS
        {
            return Err(invalid("clock_offset_ms", "must be within one day"));
        }
        Ok(())
    }
}

impl MetricSample {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_metric_name(&self.metric)?;
        if let Some(device) = &self.device {
            check_string("device", device, MAX_STRING)?;
        }
        check_string("unit", &self.unit, 32)?;
        check_string("source", &self.source, 96)?;
        check_timestamp("timestamp_ms", self.timestamp_ms)?;
        if self.labels.len() > MAX_LABELS {
            return Err(invalid("labels", "too many labels"));
        }
        for (key, value) in &self.labels {
            check_string("label key", key, 64)?;
            check_string("label value", value, MAX_STRING)?;
        }
        match (self.availability, self.value) {
            (Availability::Available, Some(value)) if value.is_finite() => Ok(()),
            (Availability::Available, Some(_)) => {
                Err(invalid("value", "must be finite when available"))
            }
            (Availability::Available, None) => {
                Err(invalid("value", "must be present when available"))
            }
            (_, Some(_)) => Err(invalid(
                "value",
                "must be absent unless availability is available",
            )),
            (_, None) => Ok(()),
        }
    }
}

fn invalid(field: &str, reason: &str) -> ProtocolError {
    ProtocolError::InvalidField {
        field: field.to_string(),
        reason: reason.to_string(),
    }
}

fn check_string(field: &str, value: &str, max: usize) -> Result<(), ProtocolError> {
    if value.len() > max {
        return Err(invalid(field, &format!("longer than {max} bytes")));
    }
    if value.chars().any(|character| character == '\0') {
        return Err(invalid(field, "contains a NUL character"));
    }
    Ok(())
}

fn check_token(field: &str, value: &str, max: usize) -> Result<(), ProtocolError> {
    check_string(field, value, max)?;
    if value.is_empty() {
        return Err(invalid(field, "must not be empty"));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return Err(invalid(field, "contains unsupported characters"));
    }
    Ok(())
}

fn check_host_id(field: &str, value: &str) -> Result<(), ProtocolError> {
    check_token(field, value, 64)?;
    if !super::identity::valid_host_id(value) {
        return Err(invalid(field, "not a HardwareScope host identifier"));
    }
    Ok(())
}

fn check_batch_id(field: &str, value: &str) -> Result<(), ProtocolError> {
    check_token(field, value, 64)
}

fn check_metric_name(value: &str) -> Result<(), ProtocolError> {
    check_string("metric", value, 96)?;
    if value.is_empty() {
        return Err(invalid("metric", "must not be empty"));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(invalid("metric", "contains unsupported characters"));
    }
    Ok(())
}

fn check_timestamp(field: &str, value: u64) -> Result<(), ProtocolError> {
    if value == 0 || value > MAX_TIMESTAMP_MS {
        return Err(invalid(field, "outside the supported timestamp range"));
    }
    Ok(())
}

/// Read one length-prefixed frame, rejecting oversized lengths before
/// allocating the body.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Vec<u8>, ProtocolError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 {
        return Err(ProtocolError::Empty);
    }
    if length > MAX_FRAME_BYTES {
        return Err(ProtocolError::TooLarge(length as u64));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(body)
}

/// Write one length-prefixed frame.
pub fn write_frame<W: Write>(writer: &mut W, body: &[u8]) -> Result<(), ProtocolError> {
    if body.is_empty() {
        return Err(ProtocolError::Empty);
    }
    if body.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::TooLarge(body.len() as u64));
    }
    writer.write_all(&(body.len() as u32).to_be_bytes())?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(())
}

/// Decode and validate a client frame.
pub fn decode_client(body: &[u8]) -> Result<ClientFrame, ProtocolError> {
    let text = std::str::from_utf8(body).map_err(|_| ProtocolError::InvalidUtf8)?;
    let frame: ClientFrame =
        serde_json::from_str(text).map_err(|error| ProtocolError::Malformed(error.to_string()))?;
    frame.validate()?;
    Ok(frame)
}

/// Decode a server frame.
pub fn decode_server(body: &[u8]) -> Result<ServerFrame, ProtocolError> {
    let text = std::str::from_utf8(body).map_err(|_| ProtocolError::InvalidUtf8)?;
    let frame: ServerFrame =
        serde_json::from_str(text).map_err(|error| ProtocolError::Malformed(error.to_string()))?;
    if frame.protocol != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion {
            found: frame.protocol,
        });
    }
    Ok(frame)
}

/// Encode a client frame.
pub fn encode_client(frame: &ClientFrame) -> Result<Vec<u8>, ProtocolError> {
    serde_json::to_vec(frame).map_err(|error| ProtocolError::Malformed(error.to_string()))
}

/// Encode a server frame.
pub fn encode_server(frame: &ServerFrame) -> Result<Vec<u8>, ProtocolError> {
    serde_json::to_vec(frame).map_err(|error| ProtocolError::Malformed(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MetricSample {
        MetricSample {
            metric: "cpu.utilization".into(),
            device: None,
            labels: BTreeMap::new(),
            unit: "percent".into(),
            value: Some(12.0),
            availability: Availability::Available,
            source: "proc.stat".into(),
            timestamp_ms: 1_000,
        }
    }

    fn batch() -> TelemetryBatch {
        TelemetryBatch {
            batch_id: "b_0001".into(),
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            agent_instance_id: "i_0001".into(),
            session_id: "s_0001".into(),
            boot_id: "boot-1".into(),
            sequence: 1,
            collected_at_ms: 1_000,
            samples: vec![sample()],
            events: Vec::new(),
            anomalies: Vec::new(),
            collector_health: Vec::new(),
            containers: Vec::new(),
            services: Vec::new(),
            service_checks: Vec::new(),
        }
    }

    fn frame(message: ClientMessage) -> ClientFrame {
        ClientFrame {
            protocol: PROTOCOL_VERSION,
            request_id: "r_1".into(),
            sent_at_ms: 1_000,
            auth: None,
            message,
        }
    }

    #[test]
    fn valid_telemetry_round_trips() {
        let frame = frame(ClientMessage::Telemetry(batch()));
        frame.validate().unwrap();
        let encoded = encode_client(&frame).unwrap();
        let decoded = decode_client(&encoded).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn unsupported_versions_are_rejected() {
        let mut frame = frame(ClientMessage::Telemetry(batch()));
        frame.protocol = PROTOCOL_VERSION + 1;
        assert!(matches!(
            frame.validate(),
            Err(ProtocolError::UnsupportedVersion { .. })
        ));
        frame.protocol = 0;
        assert!(frame.validate().is_err());
    }

    #[test]
    fn missing_sensor_cannot_be_a_zero_value() {
        let mut sample = sample();
        sample.availability = Availability::Unsupported;
        assert!(sample.validate().is_err());
        sample.value = None;
        sample.validate().unwrap();
        sample.availability = Availability::Available;
        assert!(sample.validate().is_err());
    }

    #[test]
    fn non_finite_values_are_rejected() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut sample = sample();
            sample.value = Some(value);
            assert!(sample.validate().is_err());
        }
    }

    #[test]
    fn oversized_batches_are_rejected() {
        let mut batch = batch();
        batch.samples = vec![sample(); MAX_BATCH_SAMPLES + 1];
        assert!(frame(ClientMessage::Telemetry(batch)).validate().is_err());
    }

    #[test]
    fn invalid_host_ids_and_metrics_are_rejected() {
        let mut batch = batch();
        batch.host_id = "../../etc/passwd".into();
        assert!(frame(ClientMessage::Telemetry(batch)).validate().is_err());

        let mut sample = sample();
        sample.metric = "cpu util; drop table".into();
        assert!(sample.validate().is_err());
    }

    #[test]
    fn frames_are_length_prefixed_and_bounded() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, b"hello").unwrap();
        assert_eq!(&buffer[..4], &5u32.to_be_bytes());
        let mut cursor = std::io::Cursor::new(buffer);
        assert_eq!(read_frame(&mut cursor).unwrap(), b"hello");

        let mut oversized =
            std::io::Cursor::new(((MAX_FRAME_BYTES + 1) as u32).to_be_bytes().to_vec());
        assert!(matches!(
            read_frame(&mut oversized),
            Err(ProtocolError::TooLarge(_))
        ));
        let mut empty = std::io::Cursor::new(0u32.to_be_bytes().to_vec());
        assert!(matches!(read_frame(&mut empty), Err(ProtocolError::Empty)));
    }

    #[test]
    fn malformed_json_is_rejected() {
        assert!(matches!(
            decode_client(b"{not json"),
            Err(ProtocolError::Malformed(_))
        ));
        assert!(matches!(
            decode_client(&[0xff, 0xfe]),
            Err(ProtocolError::InvalidUtf8)
        ));
    }

    #[test]
    fn heartbeat_intervals_are_bounded() {
        let heartbeat = Heartbeat {
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            agent_instance_id: "i_1".into(),
            session_id: "s_1".into(),
            boot_id: "boot-1".into(),
            sequence: 1,
            sent_at_ms: 10,
            expected_interval_ms: 0,
            spool_batches: 0,
            spool_bytes: 0,
            dropped_batches: 0,
            clock_quality: AgentClockQuality::Unknown,
            clock_offset_ms: None,
        };
        assert!(
            frame(ClientMessage::Heartbeat(heartbeat))
                .validate()
                .is_err()
        );
    }
}
