//! Configuration and credential files for the agent and collector.
//!
//! Configuration is JSON so operators can inspect and validate it with the
//! standard tooling. Secrets are never stored in configuration: the agent
//! keeps its host key in a separate 0600 credential file, and the collector
//! keeps its master key in a separate 0600 file.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::crypto::{CryptoError, KEY_LEN, hex_decode, hex_encode};
use super::identity::{IdentityError, write_private};
use crate::file_io::{PrivateFileError, read_private};

/// Default agent collection interval.
pub const DEFAULT_INTERVAL_MS: u64 = 1_000;
/// Default collector port.
pub const DEFAULT_PORT: u16 = 8787;
/// Default maximum batch size.
pub const DEFAULT_BATCH_SAMPLES: usize = 512;
/// Default spool batch limit.
pub const DEFAULT_SPOOL_BATCHES: usize = 2_000;
/// Default spool byte limit (64 MiB).
pub const DEFAULT_SPOOL_BYTES: u64 = 64 * 1024 * 1024;
/// Default spool retention (24 hours).
pub const DEFAULT_SPOOL_AGE_MS: u64 = 24 * 60 * 60 * 1000;
/// Hard upper bound for spool size to keep resource use predictable.
pub const MAX_SPOOL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("configuration file {0} could not be read: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("configuration file {0} could not be written: {1}")]
    Write(PathBuf, std::io::Error),
    #[error("configuration is malformed: {0}")]
    Malformed(String),
    #[error("invalid configuration: {0}")]
    Invalid(String),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

/// Collector endpoint configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorEndpoint {
    /// `host:port` of the collector.
    pub address: String,
    /// Name in the collector certificate; must match exactly.
    pub server_name: String,
    /// CA certificate the agent trusts.
    pub ca_certificate: PathBuf,
}

/// Agent retry policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryPolicy {
    #[serde(default = "default_retry_initial")]
    pub initial_ms: u64,
    #[serde(default = "default_retry_max")]
    pub max_ms: u64,
    /// 0 means retry forever (bounded by spool limits).
    #[serde(default)]
    pub max_retries: u32,
}

fn default_retry_initial() -> u64 {
    500
}
fn default_retry_max() -> u64 {
    60_000
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            initial_ms: default_retry_initial(),
            max_ms: default_retry_max(),
            max_retries: 0,
        }
    }
}

/// Which collectors an agent runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorSelection {
    #[serde(default = "yes")]
    pub cpu: bool,
    #[serde(default = "yes")]
    pub memory: bool,
    #[serde(default = "yes")]
    pub storage: bool,
    #[serde(default = "yes")]
    pub network: bool,
    #[serde(default = "yes")]
    pub filesystems: bool,
    #[serde(default = "yes")]
    pub sensors: bool,
    #[serde(default = "yes")]
    pub battery: bool,
    #[serde(default)]
    pub gpu: bool,
    #[serde(default)]
    pub processes: bool,
    #[serde(default)]
    pub docker: bool,
    #[serde(default)]
    pub systemd: bool,
    #[serde(default = "yes")]
    pub service_checks: bool,
}

fn yes() -> bool {
    true
}

impl Default for CollectorSelection {
    fn default() -> Self {
        Self {
            cpu: true,
            memory: true,
            storage: true,
            network: true,
            filesystems: true,
            sensors: true,
            battery: true,
            gpu: false,
            processes: false,
            docker: false,
            systemd: false,
            service_checks: true,
        }
    }
}

/// Docker access configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_docker_socket")]
    pub socket: PathBuf,
    #[serde(default = "default_docker_containers")]
    pub max_containers: usize,
}

fn default_docker_socket() -> PathBuf {
    PathBuf::from("/var/run/docker.sock")
}
fn default_docker_containers() -> usize {
    64
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            socket: default_docker_socket(),
            max_containers: default_docker_containers(),
        }
    }
}

/// systemd monitoring configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemdConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Explicit unit selection; monitoring every unit is never the default.
    #[serde(default)]
    pub units: Vec<String>,
}

/// One explicitly configured service health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCheckConfig {
    pub name: String,
    /// `http`, `https` or `tcp` URL/endpoint. Only explicit destinations are
    /// ever contacted; there is no discovery or scanning.
    pub target: String,
    /// Expected HTTP status (defaults to any 2xx/3xx).
    #[serde(default)]
    pub expect_status: Option<u16>,
    /// Optional substring that must appear in a bounded response body.
    #[serde(default)]
    pub expect_body_contains: Option<String>,
    #[serde(default = "default_check_timeout")]
    pub timeout_ms: u64,
}

fn default_check_timeout() -> u64 {
    5_000
}

/// Agent configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub collector: CollectorEndpoint,
    pub identity_file: PathBuf,
    pub credential_file: PathBuf,
    pub spool_dir: PathBuf,
    #[serde(default)]
    pub host_name: Option<String>,
    #[serde(default)]
    pub host_description: Option<String>,
    #[serde(default)]
    pub host_group: String,
    #[serde(default)]
    pub host_environment: String,
    #[serde(default)]
    pub host_role: String,
    #[serde(default)]
    pub host_tags: Vec<String>,
    #[serde(default = "default_interval")]
    pub interval_ms: u64,
    #[serde(default = "default_batch")]
    pub batch_max_samples: usize,
    #[serde(default = "default_spool_batches")]
    pub spool_max_batches: usize,
    #[serde(default = "default_spool_bytes")]
    pub spool_max_bytes: u64,
    #[serde(default = "default_spool_age")]
    pub spool_max_age_ms: u64,
    #[serde(default)]
    pub retry: RetryPolicy,
    #[serde(default)]
    pub collectors: CollectorSelection,
    #[serde(default)]
    pub docker: DockerConfig,
    #[serde(default)]
    pub systemd: SystemdConfig,
    #[serde(default)]
    pub service_checks: Vec<ServiceCheckConfig>,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_ms: u64,
    #[serde(default)]
    pub remote_benchmark: super::benchmark_auth::RemoteBenchmarkConfig,
}

fn default_interval() -> u64 {
    DEFAULT_INTERVAL_MS
}
fn default_batch() -> usize {
    DEFAULT_BATCH_SAMPLES
}
fn default_spool_batches() -> usize {
    DEFAULT_SPOOL_BATCHES
}
fn default_spool_bytes() -> u64 {
    DEFAULT_SPOOL_BYTES
}
fn default_spool_age() -> u64 {
    DEFAULT_SPOOL_AGE_MS
}
fn default_connect_timeout() -> u64 {
    10_000
}

impl AgentConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text =
            fs::read_to_string(path).map_err(|error| ConfigError::Read(path.into(), error))?;
        let config: Self = serde_json::from_str(&text)
            .map_err(|error| ConfigError::Malformed(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| ConfigError::Malformed(error.to_string()))?;
        write_private(path, text.as_bytes()).map_err(|error| match error {
            IdentityError::Write(_, io) => ConfigError::Write(path.into(), io),
            other => ConfigError::Identity(other),
        })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_address(&self.collector.address, false)?;
        if self.collector.server_name.trim().is_empty() || self.collector.server_name.len() > 253 {
            return Err(ConfigError::Invalid(
                "collector.server_name must be a non-empty DNS name".into(),
            ));
        }
        if !(100..=3_600_000).contains(&self.interval_ms) {
            return Err(ConfigError::Invalid(
                "interval_ms must be between 100 ms and one hour".into(),
            ));
        }
        if self.batch_max_samples == 0
            || self.batch_max_samples > super::protocol::MAX_BATCH_SAMPLES
        {
            return Err(ConfigError::Invalid(format!(
                "batch_max_samples must be 1..={}",
                super::protocol::MAX_BATCH_SAMPLES
            )));
        }
        if self.spool_max_batches == 0 {
            return Err(ConfigError::Invalid(
                "spool_max_batches must be greater than zero".into(),
            ));
        }
        if self.spool_max_bytes == 0 || self.spool_max_bytes > MAX_SPOOL_BYTES {
            return Err(ConfigError::Invalid(format!(
                "spool_max_bytes must be 1..={MAX_SPOOL_BYTES}"
            )));
        }
        if self.spool_max_age_ms == 0 {
            return Err(ConfigError::Invalid(
                "spool_max_age_ms must be greater than zero".into(),
            ));
        }
        if self.retry.initial_ms == 0
            || self.retry.max_ms < self.retry.initial_ms
            || self.retry.max_ms > 3_600_000
        {
            return Err(ConfigError::Invalid(
                "retry policy requires 0 < initial_ms <= max_ms <= 1 hour".into(),
            ));
        }
        if self.connect_timeout_ms < 100 || self.connect_timeout_ms > 120_000 {
            return Err(ConfigError::Invalid(
                "connect_timeout_ms must be between 100 ms and 2 minutes".into(),
            ));
        }
        self.remote_benchmark
            .validate()
            .map_err(ConfigError::Invalid)?;
        if self.docker.max_containers == 0 || self.docker.max_containers > 1_024 {
            return Err(ConfigError::Invalid(
                "docker.max_containers must be 1..=1024".into(),
            ));
        }
        if self.systemd.units.len() > 256 {
            return Err(ConfigError::Invalid(
                "systemd.units accepts at most 256 units".into(),
            ));
        }
        if self.service_checks.len() > 64 {
            return Err(ConfigError::Invalid(
                "at most 64 service checks are accepted".into(),
            ));
        }
        for unit in &self.systemd.units {
            if unit.is_empty()
                || unit.len() > 128
                || !unit.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@' | b':')
                })
            {
                return Err(ConfigError::Invalid(format!(
                    "invalid systemd unit {unit:?}"
                )));
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for check in &self.service_checks {
            if check.name.is_empty() || check.name.len() > 64 {
                return Err(ConfigError::Invalid(
                    "service check names must be 1..=64 characters".into(),
                ));
            }
            if !names.insert(check.name.clone()) {
                return Err(ConfigError::Invalid(format!(
                    "duplicate service check name {:?}",
                    check.name
                )));
            }
            super::service_health::validate_target(&check.target)
                .map_err(|error| ConfigError::Invalid(error.to_string()))?;
            if check.timeout_ms < 100 || check.timeout_ms > 60_000 {
                return Err(ConfigError::Invalid(
                    "service check timeout must be 100 ms..=60 s".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Collector configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorConfig {
    #[serde(default = "default_listen")]
    pub listen: String,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub server_name: Option<String>,
    #[serde(default = "default_interval")]
    pub expected_interval_ms: u64,
    #[serde(default = "default_max_connections")]
    pub max_connections: usize,
    #[serde(default = "default_rate_limit")]
    pub requests_per_minute: u32,
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    #[serde(default = "default_storage_limit")]
    pub max_storage_bytes: u64,
    #[serde(default = "default_availability_delayed")]
    pub availability_delayed_ms: u64,
    #[serde(default = "default_availability_offline")]
    pub availability_offline_ms: u64,
    /// Lifetime of new enrollment tokens unless the command line sets one.
    #[serde(default)]
    pub enrollment_token_ttl_ms: Option<u64>,
    #[serde(default)]
    pub notifications: super::notify::NotificationConfig,
    /// Optional active/passive high availability settings.
    #[serde(default)]
    pub ha: Option<HaSettings>,
    /// Optional authenticated benchmark-management endpoint.
    #[serde(default)]
    pub management: super::management::ManagementConfig,
}

/// Shared-storage high availability settings.
///
/// Two collector processes point at the same data directory and the same
/// lease file. The lease is an exclusive `flock`, which the kernel releases
/// when the leader exits. Metadata in the file is informational; the lock is
/// authoritative, so an expired-looking timestamp never causes a takeover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaSettings {
    pub lease_path: PathBuf,
    #[serde(default = "default_ha_instance")]
    pub instance_name: String,
    #[serde(default = "default_ha_ttl")]
    pub lease_ttl_ms: u64,
    #[serde(default = "default_ha_poll")]
    pub poll_ms: u64,
}

fn default_ha_instance() -> String {
    "collector".to_string()
}
fn default_ha_ttl() -> u64 {
    30_000
}
fn default_ha_poll() -> u64 {
    500
}

impl HaSettings {
    fn validate(&self) -> Result<(), ConfigError> {
        if self.lease_path.as_os_str().is_empty() {
            return Err(ConfigError::Invalid(
                "ha.lease_path must not be empty".into(),
            ));
        }
        if self.instance_name.is_empty()
            || self.instance_name.len() > 64
            || !self
                .instance_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(ConfigError::Invalid(
                "ha.instance_name must be 1..=64 safe characters".into(),
            ));
        }
        if !(1_000..=300_000).contains(&self.lease_ttl_ms) {
            return Err(ConfigError::Invalid(
                "ha.lease_ttl_ms must be 1..=300 seconds".into(),
            ));
        }
        if !(50..=10_000).contains(&self.poll_ms) || self.poll_ms >= self.lease_ttl_ms {
            return Err(ConfigError::Invalid(
                "ha.poll_ms must be 50 ms..=10 s and shorter than the lease".into(),
            ));
        }
        Ok(())
    }
}

fn default_listen() -> String {
    format!("127.0.0.1:{DEFAULT_PORT}")
}
fn default_max_connections() -> usize {
    64
}
fn default_rate_limit() -> u32 {
    600
}
fn default_retention_days() -> u32 {
    30
}
fn default_storage_limit() -> u64 {
    10 * 1024 * 1024 * 1024
}
fn default_availability_delayed() -> u64 {
    15_000
}
fn default_availability_offline() -> u64 {
    60_000
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            data_dir: PathBuf::from("collector-data"),
            server_name: None,
            expected_interval_ms: DEFAULT_INTERVAL_MS,
            max_connections: default_max_connections(),
            requests_per_minute: default_rate_limit(),
            retention_days: default_retention_days(),
            max_storage_bytes: default_storage_limit(),
            availability_delayed_ms: default_availability_delayed(),
            availability_offline_ms: default_availability_offline(),
            enrollment_token_ttl_ms: None,
            notifications: super::notify::NotificationConfig::default(),
            ha: None,
            management: super::management::ManagementConfig::default(),
        }
    }
}

impl CollectorConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text =
            fs::read_to_string(path).map_err(|error| ConfigError::Read(path.into(), error))?;
        let config: Self = serde_json::from_str(&text)
            .map_err(|error| ConfigError::Malformed(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| ConfigError::Malformed(error.to_string()))?;
        write_private(path, text.as_bytes()).map_err(|error| match error {
            IdentityError::Write(_, io) => ConfigError::Write(path.into(), io),
            other => ConfigError::Identity(other),
        })
    }

    pub fn database_path(&self) -> PathBuf {
        self.data_dir.join("fleet.db")
    }

    pub fn master_key_path(&self) -> PathBuf {
        self.data_dir.join("master.key")
    }

    pub fn pki_paths(&self) -> super::transport::PkiPaths {
        super::transport::PkiPaths::under(&self.data_dir)
    }

    pub fn effective_server_name(&self) -> String {
        self.server_name
            .clone()
            .unwrap_or_else(|| "localhost".to_string())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_address(&self.listen, false)?;
        if self.max_connections == 0 || self.max_connections > 4_096 {
            return Err(ConfigError::Invalid(
                "max_connections must be 1..=4096".into(),
            ));
        }
        if self.requests_per_minute == 0 {
            return Err(ConfigError::Invalid(
                "requests_per_minute must be greater than zero".into(),
            ));
        }
        if self.retention_days > 3_650 {
            return Err(ConfigError::Invalid(
                "retention_days must be at most 10 years".into(),
            ));
        }
        if self.max_storage_bytes < 1024 * 1024 {
            return Err(ConfigError::Invalid(
                "max_storage_bytes must be at least 1 MiB".into(),
            ));
        }
        if self.availability_offline_ms <= self.availability_delayed_ms {
            return Err(ConfigError::Invalid(
                "availability_offline_ms must be greater than availability_delayed_ms".into(),
            ));
        }
        if let Some(name) = &self.server_name
            && (name.trim().is_empty() || name.len() > 253)
        {
            return Err(ConfigError::Invalid(
                "server_name must be a non-empty DNS name".into(),
            ));
        }
        if let Some(ttl) = self.enrollment_token_ttl_ms
            && !(1_000..=24 * 60 * 60 * 1000).contains(&ttl)
        {
            return Err(ConfigError::Invalid(
                "enrollment_token_ttl_ms must be 1 second..=24 hours".into(),
            ));
        }
        self.notifications
            .validate()
            .map_err(ConfigError::Invalid)?;
        if let Some(ha) = &self.ha {
            ha.validate()?;
        }
        self.management.validate()?;
        Ok(())
    }
}

/// Validate a `host:port` endpoint.
pub fn validate_address(address: &str, allow_unspecified: bool) -> Result<(), ConfigError> {
    let (host, port) = address
        .rsplit_once(':')
        .ok_or_else(|| ConfigError::Invalid(format!("{address:?} is not host:port")))?;
    if host.is_empty() || host.len() > 253 {
        return Err(ConfigError::Invalid(
            "address host is empty or too long".into(),
        ));
    }
    if host
        .bytes()
        .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')))
    {
        return Err(ConfigError::Invalid(
            "address host contains unsupported characters".into(),
        ));
    }
    let port: u16 = port
        .parse()
        .map_err(|_| ConfigError::Invalid(format!("{address:?} has an invalid port")))?;
    if port == 0 {
        return Err(ConfigError::Invalid("port must not be zero".into()));
    }
    if !allow_unspecified && (host == "0.0.0.0" || host == "::" || host == "[::]") {
        // Binding to every interface is an explicit deployment decision, not
        // the default; still accepted when the operator wrote it.
        return Ok(());
    }
    Ok(())
}

/// Per-host credential delivered during enrollment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCredential {
    pub format: String,
    pub host_id: String,
    pub generation: u32,
    pub host_key: String,
    pub collector: String,
}

impl AgentCredential {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = read_secret(path)?;
        let credential: Self = serde_json::from_str(&text)
            .map_err(|error| ConfigError::Malformed(error.to_string()))?;
        credential.validate()?;
        Ok(credential)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| ConfigError::Malformed(error.to_string()))?;
        write_private(path, text.as_bytes()).map_err(|error| match error {
            IdentityError::Write(_, io) => ConfigError::Write(path.into(), io),
            other => ConfigError::Identity(other),
        })
    }

    pub fn key_bytes(&self) -> Result<Vec<u8>, ConfigError> {
        let bytes = hex_decode(&self.host_key)?;
        if bytes.len() != KEY_LEN {
            return Err(ConfigError::Invalid(format!(
                "host key must be {KEY_LEN} bytes"
            )));
        }
        Ok(bytes)
    }

    pub fn from_key(
        host_id: String,
        generation: u32,
        key: &[u8],
        collector: String,
    ) -> Result<Self, ConfigError> {
        if key.len() != KEY_LEN {
            return Err(ConfigError::Invalid("host key has the wrong length".into()));
        }
        Ok(Self {
            format: "hardwarescope.agent-credential".into(),
            host_id,
            generation,
            host_key: hex_encode(key),
            collector,
        })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.format != "hardwarescope.agent-credential" {
            return Err(ConfigError::Invalid(format!(
                "unexpected credential format {:?}",
                self.format
            )));
        }
        if !super::identity::valid_host_id(&self.host_id) {
            return Err(ConfigError::Invalid("invalid host id".into()));
        }
        if self.generation == 0 {
            return Err(ConfigError::Invalid(
                "credential generation must be positive".into(),
            ));
        }
        self.key_bytes()?;
        Ok(())
    }
}

/// Read a small file holding key material; it must not be shared.
fn read_secret(path: &Path) -> Result<String, ConfigError> {
    read_private(path, 64 * 1024).map_err(|error| match error {
        PrivateFileError::Io(error) => ConfigError::Read(path.into(), error),
        PrivateFileError::Permissions(mode) => {
            IdentityError::InsecurePermissions(path.into(), mode).into()
        }
    })
}

/// Load or create the collector master key (0600).
pub fn load_or_create_master_key(path: &Path) -> Result<[u8; KEY_LEN], ConfigError> {
    if path.exists() {
        let text = read_secret(path)?;
        let bytes = hex_decode(text.trim())?;
        if bytes.len() != KEY_LEN {
            return Err(ConfigError::Invalid(
                "master key must be exactly 32 bytes of hex".into(),
            ));
        }
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(&bytes);
        return Ok(key);
    }
    let mut key = [0u8; KEY_LEN];
    super::crypto::fill_random(&mut key)?;
    write_private(path, hex_encode(&key).as_bytes())?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn agent() -> AgentConfig {
        AgentConfig {
            collector: CollectorEndpoint {
                address: "127.0.0.1:8787".into(),
                server_name: "localhost".into(),
                ca_certificate: "/tmp/ca.pem".into(),
            },
            identity_file: "/tmp/identity.json".into(),
            credential_file: "/tmp/credential.json".into(),
            spool_dir: "/tmp/spool".into(),
            host_name: None,
            host_description: None,
            host_group: "homelab".into(),
            host_environment: "test".into(),
            host_role: "server".into(),
            host_tags: vec!["edge".into()],
            interval_ms: 1_000,
            batch_max_samples: 512,
            spool_max_batches: 100,
            spool_max_bytes: 1024 * 1024,
            spool_max_age_ms: 60_000,
            retry: RetryPolicy::default(),
            collectors: CollectorSelection::default(),
            docker: DockerConfig::default(),
            systemd: SystemdConfig::default(),
            service_checks: Vec::new(),
            connect_timeout_ms: 5_000,
            remote_benchmark: Default::default(),
        }
    }

    #[test]
    fn agent_config_round_trips() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("agent.json");
        let config = agent();
        config.save(&path).unwrap();
        assert_eq!(AgentConfig::load(&path).unwrap(), config);
    }

    #[test]
    fn agent_config_rejects_unbounded_or_insecure_values() {
        let mut config = agent();
        config.spool_max_bytes = 0;
        assert!(config.validate().is_err());
        config.spool_max_bytes = MAX_SPOOL_BYTES + 1;
        assert!(config.validate().is_err());
        config.spool_max_bytes = 1024;
        config.interval_ms = 1;
        assert!(config.validate().is_err());
        config.interval_ms = 1_000;
        config.retry.initial_ms = 10;
        config.retry.max_ms = 5;
        assert!(config.validate().is_err());
        config.retry.max_ms = 60_000;
        config.service_checks.push(ServiceCheckConfig {
            name: "web".into(),
            target: "ftp://example.com".into(),
            expect_status: None,
            expect_body_contains: None,
            timeout_ms: 1_000,
        });
        assert!(config.validate().is_err());
    }

    #[test]
    fn collector_config_round_trips() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("collector.json");
        let config = CollectorConfig {
            data_dir: directory.path().join("data"),
            ..Default::default()
        };
        config.save(&path).unwrap();
        assert_eq!(CollectorConfig::load(&path).unwrap(), config);
    }

    #[test]
    fn collector_default_binds_loopback() {
        assert!(CollectorConfig::default().listen.starts_with("127.0.0.1:"));
    }

    #[test]
    fn master_key_is_created_once_with_restricted_permissions() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("master.key");
        let first = load_or_create_master_key(&path).unwrap();
        let second = load_or_create_master_key(&path).unwrap();
        assert_eq!(first, second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn credential_round_trips_and_rejects_short_keys() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("credential.json");
        let credential = AgentCredential::from_key(
            "h_0123456789abcdef0123456789abcdef".into(),
            1,
            &[9u8; 32],
            "127.0.0.1:8787".into(),
        )
        .unwrap();
        credential.save(&path).unwrap();
        assert_eq!(AgentCredential::load(&path).unwrap(), credential);
        assert!(
            AgentCredential::from_key(
                "h_0123456789abcdef0123456789abcdef".into(),
                1,
                &[9u8; 3],
                "x".into()
            )
            .is_err()
        );
    }
}
