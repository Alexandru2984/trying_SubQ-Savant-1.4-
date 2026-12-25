//! Local-owner authorization for remote benchmark requests.
//!
//! The collector can *queue* a bounded benchmark request, but it cannot
//! authorize it: the owner on the monitored host signs the exact request with
//! an Ed25519 private key that never leaves that host. The agent only has the
//! public key. A request without a matching signature is rejected, and used
//! grants are recorded so one authorization cannot be replayed.
//!
//! The executor maps a validated workload name to the existing bounded
//! `benchmark::run_benchmark` API. It never builds a shell command.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::time::Duration;

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use super::crypto::{hex_decode, hex_encode};
use super::identity::write_private;
use super::protocol::{BenchmarkJob, BenchmarkReport, BenchmarkStatus, now_ms};
use crate::benchmark::{BenchmarkConfig, BenchmarkLimits, Workload, run_benchmark};
use crate::file_io::{PrivateFileError, read_private, read_regular};

/// Maximum grant file size.
pub const MAX_GRANT_FILE_BYTES: u64 = 64 * 1024;
/// Maximum grants in one file.
pub const MAX_GRANTS: usize = 64;
/// Maximum remembered used nonces.
pub const MAX_USED_NONCES: usize = 256;
/// Allowed clock skew for issued/expiry checks.
pub const CLOCK_SKEW_MS: u64 = 60_000;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationError {
    #[error("remote benchmarks are disabled in the agent configuration")]
    Disabled,
    #[error("no owner public key is configured")]
    MissingPublicKey,
    #[error("owner public key is invalid")]
    InvalidPublicKey,
    #[error("benchmark request is expired")]
    Expired,
    #[error("benchmark request was issued in the future")]
    NotYetValid,
    #[error("workload {0:?} is not allowed by the local policy")]
    WorkloadNotAllowed(String),
    #[error("benchmark request exceeds the local limit for {0}")]
    ExceedsLimit(&'static str),
    #[error("storage benchmarks require a configured storage directory")]
    StorageDirectory,
    #[error("no authorization grant matches this request")]
    MissingGrant,
    #[error("authorization grant does not match the request")]
    GrantMismatch,
    #[error("authorization grant signature is invalid")]
    InvalidSignature,
    #[error("authorization grant was already used")]
    Replay,
    #[error("authorization file could not be read: {0}")]
    Read(String),
    #[error("authorization file is malformed: {0}")]
    Malformed(String),
    #[error("authorization file has insecure permissions: {0:o}")]
    InsecurePermissions(u32),
    #[error("key file could not be read: {0}")]
    KeyFile(String),
}

/// Local policy controlling what a remote request may run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBenchmarkConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Hex-encoded Ed25519 public key of the local owner.
    #[serde(default)]
    pub owner_public_key: Option<String>,
    #[serde(default = "default_grants_path")]
    pub authorization_file: PathBuf,
    #[serde(default = "default_used_path")]
    pub used_grants_file: PathBuf,
    #[serde(default = "default_max_duration")]
    pub max_duration_ms: u64,
    #[serde(default = "default_max_threads")]
    pub max_threads: u32,
    #[serde(default = "default_max_storage")]
    pub max_storage_bytes: u64,
    /// Explicit workload allow-list. Empty allows only CPU and memory
    /// workloads; storage and GPU workloads always need an explicit entry.
    #[serde(default)]
    pub allowed_workloads: Vec<String>,
    /// Directory for storage benchmark files (never a raw device).
    #[serde(default)]
    pub storage_dir: Option<PathBuf>,
}

fn default_grants_path() -> PathBuf {
    PathBuf::from("/var/lib/hardwarescope-agent/benchmark-grants.json")
}
fn default_used_path() -> PathBuf {
    PathBuf::from("/var/lib/hardwarescope-agent/benchmark-used.json")
}
fn default_max_duration() -> u64 {
    30_000
}
fn default_max_threads() -> u32 {
    4
}
fn default_max_storage() -> u64 {
    64 * 1024 * 1024
}

impl Default for RemoteBenchmarkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            owner_public_key: None,
            authorization_file: default_grants_path(),
            used_grants_file: default_used_path(),
            max_duration_ms: default_max_duration(),
            max_threads: default_max_threads(),
            max_storage_bytes: default_max_storage(),
            allowed_workloads: Vec::new(),
            storage_dir: None,
        }
    }
}

impl RemoteBenchmarkConfig {
    /// Validate before starting the agent.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        let key = self
            .owner_public_key
            .as_deref()
            .ok_or_else(|| "remote_benchmark.owner_public_key is required".to_string())?;
        parse_public_key(key).map_err(|error| error.to_string())?;
        if self.max_duration_ms == 0 || self.max_duration_ms > 300_000 {
            return Err("remote_benchmark.max_duration_ms must be 1..=300000".into());
        }
        if self.max_threads == 0 || self.max_threads > 64 {
            return Err("remote_benchmark.max_threads must be 1..=64".into());
        }
        if self.max_storage_bytes > 1024 * 1024 * 1024 {
            return Err("remote_benchmark.max_storage_bytes must be at most 1 GiB".into());
        }
        if self.allowed_workloads.len() > 32 {
            return Err("remote_benchmark.allowed_workloads accepts at most 32 entries".into());
        }
        for workload in &self.allowed_workloads {
            if map_workload(workload).is_none() {
                return Err(format!("unknown workload {workload:?}"));
            }
        }
        Ok(())
    }
}

/// One owner-signed authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkGrant {
    pub request_id: String,
    pub workload: String,
    pub duration_ms: u64,
    pub threads: u32,
    pub storage_file_bytes: u64,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub nonce: String,
    /// Hex-encoded Ed25519 signature over `BenchmarkJob::signing_text`.
    pub signature: String,
}

impl BenchmarkGrant {
    /// Sign one exact job with the owner's private key.
    pub fn sign(job: &BenchmarkJob, key: &SigningKey) -> Self {
        let signature = key.sign(job.signing_text().as_bytes());
        Self {
            request_id: job.request_id.clone(),
            workload: job.workload.clone(),
            duration_ms: job.duration_ms,
            threads: job.threads,
            storage_file_bytes: job.storage_file_bytes,
            issued_at_ms: job.issued_at_ms,
            expires_at_ms: job.expires_at_ms,
            nonce: job.nonce.clone(),
            signature: hex_encode(&signature.to_bytes()),
        }
    }

    fn matches(&self, job: &BenchmarkJob) -> bool {
        self.request_id == job.request_id
            && self.workload == job.workload
            && self.duration_ms == job.duration_ms
            && self.threads == job.threads
            && self.storage_file_bytes == job.storage_file_bytes
            && self.issued_at_ms == job.issued_at_ms
            && self.expires_at_ms == job.expires_at_ms
            && self.nonce == job.nonce
    }

    fn verify(&self, job: &BenchmarkJob, key: &VerifyingKey) -> Result<(), AuthorizationError> {
        if !self.matches(job) {
            return Err(AuthorizationError::GrantMismatch);
        }
        let bytes =
            hex_decode(&self.signature).map_err(|_| AuthorizationError::InvalidSignature)?;
        let signature =
            Signature::from_slice(&bytes).map_err(|_| AuthorizationError::InvalidSignature)?;
        key.verify(job.signing_text().as_bytes(), &signature)
            .map_err(|_| AuthorizationError::InvalidSignature)
    }
}

/// Parse a hex Ed25519 public key.
pub fn parse_public_key(text: &str) -> Result<VerifyingKey, AuthorizationError> {
    let bytes = hex_decode(text.trim()).map_err(|_| AuthorizationError::InvalidPublicKey)?;
    VerifyingKey::from_bytes(
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| AuthorizationError::InvalidPublicKey)?,
    )
    .map_err(|_| AuthorizationError::InvalidPublicKey)
}

/// Generate an owner key pair. The private key is written 0600 and the public
/// key is returned as hex.
///
/// An existing key is never replaced: every grant it can still sign for an
/// already configured public key would be lost.
pub fn generate_owner_key(private_path: &Path) -> Result<String, AuthorizationError> {
    if private_path.symlink_metadata().is_ok() {
        return Err(AuthorizationError::KeyFile(format!(
            "{} already exists; refusing to overwrite",
            private_path.display()
        )));
    }
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|error| AuthorizationError::KeyFile(error.to_string()))?;
    let key = SigningKey::from_bytes(&seed);
    write_private(private_path, hex_encode(&seed).as_bytes())
        .map_err(|error| AuthorizationError::KeyFile(error.to_string()))?;
    Ok(hex_encode(key.verifying_key().as_bytes()))
}

/// Load the owner's private key from a 0600 file.
pub fn load_signing_key(path: &Path) -> Result<SigningKey, AuthorizationError> {
    let text = read_private(path, 1024).map_err(|error| match error {
        PrivateFileError::Io(error) => AuthorizationError::KeyFile(error.to_string()),
        PrivateFileError::Permissions(mode) => AuthorizationError::InsecurePermissions(mode),
    })?;
    let bytes =
        hex_decode(text.trim()).map_err(|_| AuthorizationError::KeyFile("invalid hex".into()))?;
    let seed: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| AuthorizationError::KeyFile("key must be 32 bytes".into()))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Read a 0600 JSON list, treating a missing file as empty.
fn load_list<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>, AuthorizationError> {
    let text = match read_private(path, MAX_GRANT_FILE_BYTES) {
        Ok(text) => text,
        Err(PrivateFileError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(PrivateFileError::Io(error)) => {
            return Err(AuthorizationError::Read(error.to_string()));
        }
        Err(PrivateFileError::Permissions(mode)) => {
            return Err(AuthorizationError::InsecurePermissions(mode));
        }
    };
    serde_json::from_str(&text).map_err(|error| AuthorizationError::Malformed(error.to_string()))
}

/// Load bounded grants from a 0600 JSON file.
pub fn load_grants(path: &Path) -> Result<Vec<BenchmarkGrant>, AuthorizationError> {
    let grants: Vec<BenchmarkGrant> = load_list(path)?;
    if grants.len() > MAX_GRANTS {
        return Err(AuthorizationError::Malformed("too many grants".into()));
    }
    Ok(grants)
}

/// Append one grant to the owner's grant file (0600).
pub fn append_grant(path: &Path, grant: BenchmarkGrant) -> Result<(), AuthorizationError> {
    let mut grants = load_grants(path)?;
    if grants.len() >= MAX_GRANTS {
        grants.remove(0);
    }
    grants.push(grant);
    let text = serde_json::to_vec_pretty(&grants)
        .map_err(|error| AuthorizationError::Malformed(error.to_string()))?;
    write_private(path, &text).map_err(|error| AuthorizationError::Read(error.to_string()))?;
    Ok(())
}

/// Record a nonce as spent. The list is in order of use, so the bound drops
/// the oldest entries, whose grants have long expired.
fn mark_used(path: &Path, nonce: &str) -> Result<(), AuthorizationError> {
    let mut used: Vec<String> = load_list(path)?;
    used.push(nonce.to_string());
    if used.len() > MAX_USED_NONCES {
        used.drain(..used.len() - MAX_USED_NONCES);
    }
    let text = serde_json::to_vec(&used)
        .map_err(|error| AuthorizationError::Malformed(error.to_string()))?;
    write_private(path, &text).map_err(|error| AuthorizationError::Read(error.to_string()))
}

/// Map a protocol workload name to the existing benchmark enum.
pub fn map_workload(name: &str) -> Option<Workload> {
    Workload::all()
        .into_iter()
        .find(|workload| workload.as_str() == name)
}

fn allowed(policy: &RemoteBenchmarkConfig, workload: Workload) -> bool {
    if policy
        .allowed_workloads
        .iter()
        .any(|name| name == workload.as_str())
    {
        return true;
    }
    policy.allowed_workloads.is_empty() && !workload.is_storage() && !workload.is_gpu()
}

/// Verify a job against the local policy and the owner's grants.
pub fn verify_job(
    job: &BenchmarkJob,
    policy: &RemoteBenchmarkConfig,
    now: u64,
) -> Result<(), AuthorizationError> {
    if !policy.enabled {
        return Err(AuthorizationError::Disabled);
    }
    let public_key = parse_public_key(
        policy
            .owner_public_key
            .as_deref()
            .ok_or(AuthorizationError::MissingPublicKey)?,
    )?;
    if job.expires_at_ms <= now {
        return Err(AuthorizationError::Expired);
    }
    if job.issued_at_ms > now.saturating_add(CLOCK_SKEW_MS) {
        return Err(AuthorizationError::NotYetValid);
    }
    let workload = map_workload(&job.workload)
        .ok_or_else(|| AuthorizationError::WorkloadNotAllowed(job.workload.clone()))?;
    if !allowed(policy, workload) {
        return Err(AuthorizationError::WorkloadNotAllowed(job.workload.clone()));
    }
    if job.duration_ms > policy.max_duration_ms {
        return Err(AuthorizationError::ExceedsLimit("duration"));
    }
    if job.threads > policy.max_threads {
        return Err(AuthorizationError::ExceedsLimit("threads"));
    }
    if job.storage_file_bytes > policy.max_storage_bytes {
        return Err(AuthorizationError::ExceedsLimit("storage bytes"));
    }
    if workload.is_storage() && policy.storage_dir.is_none() {
        return Err(AuthorizationError::StorageDirectory);
    }
    let grants = load_grants(&policy.authorization_file)?;
    // An unreadable list is an error, never an empty one: replay protection
    // must not fail open.
    let used: Vec<String> = load_list(&policy.used_grants_file)?;
    if used.contains(&job.nonce) {
        return Err(AuthorizationError::Replay);
    }
    let grant = grants
        .iter()
        .find(|grant| grant.request_id == job.request_id)
        .ok_or(AuthorizationError::MissingGrant)?;
    grant.verify(job, &public_key)
}

/// Verify and run one queued benchmark, returning a bounded report.
pub fn execute_job(
    job: &BenchmarkJob,
    policy: &RemoteBenchmarkConfig,
    cancel: Arc<AtomicBool>,
) -> BenchmarkReport {
    let started_at_ms = now_ms();
    let workload_name = job.workload.clone();
    let request_id = job.request_id.clone();
    // The nonce is spent before the run starts, so a cancelled, failed or
    // crashed benchmark cannot be started again with the same grant.
    if let Err(error) = verify_job(job, policy, started_at_ms)
        .and_then(|()| mark_used(&policy.used_grants_file, &job.nonce))
    {
        return BenchmarkReport {
            request_id,
            host_id: String::new(),
            workload: workload_name,
            started_at_ms,
            duration_ms: 0,
            status: BenchmarkStatus::Rejected,
            result_json: None,
            error: Some(error.to_string()),
        };
    }
    let Some(workload) = map_workload(&job.workload) else {
        return BenchmarkReport {
            request_id,
            host_id: String::new(),
            workload: workload_name,
            started_at_ms,
            duration_ms: 0,
            status: BenchmarkStatus::Rejected,
            result_json: None,
            error: Some("unknown workload".into()),
        };
    };
    let config = BenchmarkConfig {
        workload,
        duration: Duration::from_millis(job.duration_ms.clamp(100, policy.max_duration_ms)),
        threads: (job.threads as usize).clamp(1, policy.max_threads as usize),
        storage_dir: policy.storage_dir.clone(),
        storage_file_bytes: job.storage_file_bytes.min(policy.max_storage_bytes),
        ..BenchmarkConfig::default()
    };
    let limits = BenchmarkLimits {
        max_duration: Duration::from_millis(policy.max_duration_ms),
        max_threads: policy.max_threads as usize,
        max_memory_bytes: 64 * 1024 * 1024,
        max_storage_file_bytes: policy.max_storage_bytes,
    };
    let result = run_benchmark(&config, &limits, cancel, Arc::new(AtomicU8::new(0)));
    let status = if result.cancelled {
        BenchmarkStatus::Cancelled
    } else if result.error.is_some() {
        BenchmarkStatus::Failed
    } else {
        BenchmarkStatus::Completed
    };
    let result_json = serde_json::to_string(&result)
        .ok()
        .filter(|json| json.len() <= 60 * 1024);
    let error = result.error.clone().or_else(|| {
        if result_json.is_none() {
            Some("result exceeded the 60 KiB report limit".into())
        } else {
            None
        }
    });
    BenchmarkReport {
        request_id,
        host_id: String::new(),
        workload: workload_name,
        started_at_ms,
        duration_ms: result.duration_ms,
        status,
        result_json,
        error,
    }
}

/// Marker written before a benchmark starts and removed after it finishes.
/// A leftover marker on startup means the agent was interrupted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlightBenchmark {
    pub request_id: String,
    pub workload: String,
    pub started_at_ms: u64,
}

/// Path of the in-flight marker inside the agent spool directory.
pub fn in_flight_path(spool_dir: &Path) -> PathBuf {
    spool_dir.join("benchmark-inflight.json")
}

/// Persist the in-flight marker (0600, atomic rename).
pub fn write_in_flight(path: &Path, marker: &InFlightBenchmark) -> Result<(), AuthorizationError> {
    let text = serde_json::to_vec(marker)
        .map_err(|error| AuthorizationError::Malformed(error.to_string()))?;
    write_private(path, &text).map_err(|error| AuthorizationError::Read(error.to_string()))
}

/// Read a leftover marker, if valid.
pub fn read_in_flight(path: &Path) -> Option<InFlightBenchmark> {
    let text = read_regular(path, MAX_GRANT_FILE_BYTES).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Remove the marker after a terminal report.
pub fn clear_in_flight(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Visible status of an owner grant for one request. The collector can only
/// report lifecycle; this check reads the owner's grant file when the desktop
/// is explicitly configured with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantStatus {
    NotConfigured,
    NoGrant,
    Valid,
    InvalidSignature,
    FileError,
}

impl GrantStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::NoGrant => "no_grant",
            Self::Valid => "valid",
            Self::InvalidSignature => "invalid_signature",
            Self::FileError => "file_error",
        }
    }
}

/// Check whether the owner's grant file contains a valid signature for a
/// request. This never creates or modifies a grant.
pub fn grant_status(
    request_id: &str,
    authorization_file: Option<&Path>,
    owner_public_key: Option<&str>,
) -> GrantStatus {
    let (Some(path), Some(public)) = (authorization_file, owner_public_key) else {
        return GrantStatus::NotConfigured;
    };
    let Ok(key) = parse_public_key(public) else {
        return GrantStatus::FileError;
    };
    let grants = match load_grants(path) {
        Ok(grants) => grants,
        Err(_) => return GrantStatus::FileError,
    };
    let Some(grant) = grants.iter().find(|grant| grant.request_id == request_id) else {
        return GrantStatus::NoGrant;
    };
    let job = BenchmarkJob {
        request_id: grant.request_id.clone(),
        workload: grant.workload.clone(),
        duration_ms: grant.duration_ms,
        threads: grant.threads,
        storage_file_bytes: grant.storage_file_bytes,
        issued_at_ms: grant.issued_at_ms,
        expires_at_ms: grant.expires_at_ms,
        nonce: grant.nonce.clone(),
    };
    match grant.verify(&job, &key) {
        Ok(()) => GrantStatus::Valid,
        Err(_) => GrantStatus::InvalidSignature,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn policy(directory: &TempDir, public: &str) -> RemoteBenchmarkConfig {
        RemoteBenchmarkConfig {
            enabled: true,
            owner_public_key: Some(public.into()),
            authorization_file: directory.path().join("grants.json"),
            used_grants_file: directory.path().join("used.json"),
            max_duration_ms: 1_000,
            max_threads: 2,
            max_storage_bytes: 1024 * 1024,
            allowed_workloads: vec!["cpu_integer".into()],
            storage_dir: None,
        }
    }

    fn job(nonce: &str) -> BenchmarkJob {
        let now = now_ms();
        BenchmarkJob {
            request_id: "req_1".into(),
            workload: "cpu_integer".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            issued_at_ms: now,
            expires_at_ms: now + 60_000,
            nonce: nonce.into(),
        }
    }

    fn key(directory: &TempDir) -> (SigningKey, String) {
        let path = directory.path().join("owner.key");
        let public = generate_owner_key(&path).unwrap();
        (load_signing_key(&path).unwrap(), public)
    }

    #[test]
    fn owner_signature_is_required_and_exact() {
        let directory = TempDir::new().unwrap();
        let (key, public) = key(&directory);
        let policy = policy(&directory, &public);
        let job = job("n_1");
        assert_eq!(
            verify_job(&job, &policy, now_ms()),
            Err(AuthorizationError::MissingGrant)
        );
        append_grant(&policy.authorization_file, BenchmarkGrant::sign(&job, &key)).unwrap();
        verify_job(&job, &policy, now_ms()).unwrap();

        // Any changed field invalidates the grant.
        let mut changed = job.clone();
        changed.duration_ms = 500;
        assert_eq!(
            verify_job(&changed, &policy, now_ms()),
            Err(AuthorizationError::GrantMismatch)
        );
        // A signature from another key is rejected.
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let mut other_job = job.clone();
        other_job.request_id = "req_2".into();
        other_job.nonce = "n_2".into();
        append_grant(
            &policy.authorization_file,
            BenchmarkGrant::sign(&other_job, &other),
        )
        .unwrap();
        assert_eq!(
            verify_job(&other_job, &policy, now_ms()),
            Err(AuthorizationError::InvalidSignature)
        );
    }

    #[test]
    fn policy_limits_workloads_expiry_and_disabled_state() {
        let directory = TempDir::new().unwrap();
        let (key, public) = key(&directory);
        let policy = policy(&directory, &public);
        let job = job("n_1");
        append_grant(&policy.authorization_file, BenchmarkGrant::sign(&job, &key)).unwrap();
        assert_eq!(
            verify_job(&job, &policy, job.expires_at_ms),
            Err(AuthorizationError::Expired)
        );
        let future = BenchmarkJob {
            issued_at_ms: now_ms() + 10_000_000,
            ..job.clone()
        };
        append_grant(
            &policy.authorization_file,
            BenchmarkGrant::sign(&future, &key),
        )
        .unwrap();
        assert_eq!(
            verify_job(&future, &policy, now_ms()),
            Err(AuthorizationError::NotYetValid)
        );
        let too_long = BenchmarkJob {
            duration_ms: 5_000,
            ..job.clone()
        };
        append_grant(
            &policy.authorization_file,
            BenchmarkGrant::sign(&too_long, &key),
        )
        .unwrap();
        assert_eq!(
            verify_job(&too_long, &policy, now_ms()),
            Err(AuthorizationError::ExceedsLimit("duration"))
        );
        let disallowed = BenchmarkJob {
            workload: "memory_copy".into(),
            ..job.clone()
        };
        append_grant(
            &policy.authorization_file,
            BenchmarkGrant::sign(&disallowed, &key),
        )
        .unwrap();
        assert!(matches!(
            verify_job(&disallowed, &policy, now_ms()),
            Err(AuthorizationError::WorkloadNotAllowed(_))
        ));
        let mut disabled = policy.clone();
        disabled.enabled = false;
        assert_eq!(
            verify_job(&job, &disabled, now_ms()),
            Err(AuthorizationError::Disabled)
        );
    }

    #[test]
    fn authorized_benchmark_runs_and_nonce_cannot_replay() {
        let directory = TempDir::new().unwrap();
        let (key, public) = key(&directory);
        let policy = RemoteBenchmarkConfig {
            max_duration_ms: 500,
            ..policy(&directory, &public)
        };
        let job = job("n_replay");
        append_grant(&policy.authorization_file, BenchmarkGrant::sign(&job, &key)).unwrap();
        let report = execute_job(&job, &policy, Arc::new(AtomicBool::new(false)));
        assert_eq!(report.status, BenchmarkStatus::Completed, "{report:?}");
        assert!(report.result_json.is_some());
        assert_eq!(
            verify_job(&job, &policy, now_ms()),
            Err(AuthorizationError::Replay)
        );
    }

    #[test]
    fn a_cancelled_run_still_spends_its_grant() {
        let directory = TempDir::new().unwrap();
        let (key, public) = key(&directory);
        let policy = policy(&directory, &public);
        let job = job("n_cancelled");
        append_grant(&policy.authorization_file, BenchmarkGrant::sign(&job, &key)).unwrap();
        let report = execute_job(&job, &policy, Arc::new(AtomicBool::new(true)));
        assert_eq!(report.status, BenchmarkStatus::Cancelled, "{report:?}");
        assert_eq!(
            verify_job(&job, &policy, now_ms()),
            Err(AuthorizationError::Replay)
        );
    }

    #[test]
    fn replay_protection_fails_closed() {
        let directory = TempDir::new().unwrap();
        let (key, public) = key(&directory);
        let policy = policy(&directory, &public);
        let job = job("n_1");
        append_grant(&policy.authorization_file, BenchmarkGrant::sign(&job, &key)).unwrap();
        write_private(&policy.used_grants_file, b"{broken").unwrap();
        assert!(matches!(
            verify_job(&job, &policy, now_ms()),
            Err(AuthorizationError::Malformed(_))
        ));
        let report = execute_job(&job, &policy, Arc::new(AtomicBool::new(false)));
        assert_eq!(report.status, BenchmarkStatus::Rejected);
    }

    #[test]
    fn used_nonces_are_forgotten_oldest_first() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("used.json");
        // Descending names: ordering must follow use, not the alphabet.
        for index in (0..=MAX_USED_NONCES).rev() {
            mark_used(&path, &format!("n_{index:04}")).unwrap();
        }
        let used: Vec<String> = load_list(&path).unwrap();
        assert_eq!(used.len(), MAX_USED_NONCES);
        assert!(used.contains(&"n_0000".to_string()), "latest is kept");
        assert!(!used.contains(&format!("n_{MAX_USED_NONCES:04}")));
    }

    #[test]
    fn an_existing_owner_key_is_not_overwritten() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("owner.key");
        generate_owner_key(&path).unwrap();
        let original = std::fs::read(&path).unwrap();
        assert!(matches!(
            generate_owner_key(&path),
            Err(AuthorizationError::KeyFile(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    #[test]
    fn unauthorized_job_is_rejected_without_running() {
        let directory = TempDir::new().unwrap();
        let (_key, public) = key(&directory);
        let policy = policy(&directory, &public);
        let report = execute_job(&job("n_none"), &policy, Arc::new(AtomicBool::new(false)));
        assert_eq!(report.status, BenchmarkStatus::Rejected);
        assert!(report.result_json.is_none());
    }

    #[test]
    fn grant_files_are_bounded_and_private() {
        let directory = TempDir::new().unwrap();
        let (key, _public) = key(&directory);
        let path = directory.path().join("grants.json");
        append_grant(&path, BenchmarkGrant::sign(&job("n_1"), &key)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        for index in 0..(MAX_GRANTS + 10) {
            append_grant(
                &path,
                BenchmarkGrant::sign(&job(&format!("n_{index}")), &key),
            )
            .unwrap();
        }
        assert!(load_grants(&path).unwrap().len() <= MAX_GRANTS);
    }

    #[test]
    fn grant_status_is_checked_not_assumed() {
        let directory = TempDir::new().unwrap();
        let (key, public) = key(&directory);
        let policy = policy(&directory, &public);
        let job = job("n_status");
        assert_eq!(
            grant_status(
                &job.request_id,
                Some(&policy.authorization_file),
                Some(&public)
            ),
            GrantStatus::NoGrant
        );
        append_grant(&policy.authorization_file, BenchmarkGrant::sign(&job, &key)).unwrap();
        assert_eq!(
            grant_status(
                &job.request_id,
                Some(&policy.authorization_file),
                Some(&public)
            ),
            GrantStatus::Valid
        );
        assert_eq!(
            grant_status("other", Some(&policy.authorization_file), Some(&public)),
            GrantStatus::NoGrant
        );
        assert_eq!(
            grant_status(&job.request_id, None, Some(&public)),
            GrantStatus::NotConfigured
        );
        // A modified grant no longer verifies.
        let mut grants = load_grants(&policy.authorization_file).unwrap();
        grants[0].duration_ms += 1;
        std::fs::write(
            &policy.authorization_file,
            serde_json::to_vec(&grants).unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                &policy.authorization_file,
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        assert_eq!(
            grant_status(
                &job.request_id,
                Some(&policy.authorization_file),
                Some(&public)
            ),
            GrantStatus::InvalidSignature
        );
    }

    #[test]
    fn workload_names_map_to_the_existing_benchmark_api() {
        for workload in Workload::all() {
            assert_eq!(map_workload(workload.as_str()), Some(workload));
        }
        assert_eq!(map_workload("; rm -rf /"), None);
    }
}
