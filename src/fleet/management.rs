//! Authenticated collector management API for benchmark requests.
//!
//! This is a separate, loopback-by-default TLS endpoint with its own bearer
//! token. It is *not* the agent protocol: an agent credential cannot submit
//! or cancel another host's benchmark. Submission only queues a typed,
//! bounded request; the agent still requires the local owner's Ed25519 grant
//! before executing anything. Cancellation only affects requests that have
//! not started; there is no remote process-control capability.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::config::{ConfigError, validate_address};
use super::crypto::{constant_time_eq, hex_encode, random_bytes};
use super::identity::write_private;
use super::protocol::{BenchmarkJob, now_ms, read_frame, write_frame};
use super::storage::FleetStorage;
use super::transport;

/// Maximum management request JSON size.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Maximum management response JSON size.
pub const MAX_RESPONSE_BYTES: usize = 512 * 1024;
/// Maximum requests per connection.
pub const MAX_REQUESTS_PER_CONNECTION: u32 = 16;
/// Maximum token length.
pub const MAX_TOKEN: usize = 512;

#[derive(Debug, thiserror::Error)]
pub enum ManagementError {
    #[error("management is disabled")]
    Disabled,
    #[error("management token file {0} could not be read: {1}")]
    TokenRead(String, std::io::Error),
    #[error("management token file {0} has insecure permissions {1:o}; expected 0600")]
    TokenPermissions(String, u32),
    #[error("management token is invalid or empty")]
    TokenInvalid,
    #[error("management request failed: {0}")]
    Request(String),
    #[error("management server returned an error: {0}")]
    Rejected(String),
    #[error(transparent)]
    Transport(#[from] transport::TransportError),
    #[error(transparent)]
    Protocol(#[from] super::protocol::ProtocolError),
}

/// Management endpoint configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagementConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Bearer token file (0600), shared with authorized management clients.
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    #[serde(default = "default_rate")]
    pub requests_per_minute: u32,
}

fn default_listen() -> String {
    "127.0.0.1:8788".into()
}
fn default_rate() -> u32 {
    120
}

impl Default for ManagementConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: default_listen(),
            token_file: None,
            requests_per_minute: default_rate(),
        }
    }
}

impl ManagementConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.enabled {
            return Ok(());
        }
        validate_address(&self.listen, false)?;
        if self.token_file.is_none() {
            return Err(ConfigError::Invalid(
                "management.token_file is required when management is enabled".into(),
            ));
        }
        if self.requests_per_minute == 0 {
            return Err(ConfigError::Invalid(
                "management.requests_per_minute must be positive".into(),
            ));
        }
        Ok(())
    }
}

/// Typed management operations. There is no shell or arbitrary job variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ManagementRequest {
    /// Queue a bounded benchmark for one enrolled host.
    SubmitBenchmark {
        host_id: String,
        workload: String,
        duration_ms: u64,
        threads: u32,
        #[serde(default)]
        storage_file_bytes: u64,
        #[serde(default = "default_ttl")]
        ttl_ms: u64,
    },
    /// Cancel a queued request that has not started.
    CancelBenchmark { request_id: String },
    /// List requests for one host (or all).
    ListBenchmarks {
        #[serde(default)]
        host_id: Option<String>,
        #[serde(default = "default_limit")]
        limit: u32,
    },
    /// List enrolled hosts.
    ListHosts {
        #[serde(default = "default_limit")]
        limit: u32,
    },
    /// Report server capability/health without internal details.
    Status,
}

fn default_ttl() -> u64 {
    900_000
}
fn default_limit() -> u32 {
    100
}

impl ManagementRequest {
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::SubmitBenchmark {
                host_id,
                workload,
                duration_ms,
                threads,
                storage_file_bytes,
                ttl_ms,
            } => {
                if !super::identity::valid_host_id(host_id) {
                    return Err("invalid host id".into());
                }
                let Some(workload) = super::benchmark_auth::map_workload(workload) else {
                    return Err("unknown workload".into());
                };
                if workload.is_gpu() {
                    return Err("remote GPU workloads are not supported".into());
                }
                if !(100..=300_000).contains(duration_ms) {
                    return Err("duration_ms must be 100..=300000".into());
                }
                if !(1..=64).contains(threads) {
                    return Err("threads must be 1..=64".into());
                }
                if *storage_file_bytes > 1024 * 1024 * 1024 {
                    return Err("storage_file_bytes must be at most 1 GiB".into());
                }
                if !(1_000..=86_400_000).contains(ttl_ms) {
                    return Err("ttl_ms must be 1 s..=24 h".into());
                }
                Ok(())
            }
            Self::CancelBenchmark { request_id } => {
                if request_id.is_empty() || request_id.len() > 64 {
                    return Err("invalid request id".into());
                }
                Ok(())
            }
            Self::ListBenchmarks { host_id, limit } => {
                if let Some(host_id) = host_id
                    && !super::identity::valid_host_id(host_id)
                {
                    return Err("invalid host id".into());
                }
                if *limit == 0 || *limit > 10_000 {
                    return Err("limit must be 1..=10000".into());
                }
                Ok(())
            }
            Self::ListHosts { limit } => {
                if *limit == 0 || *limit > 10_000 {
                    return Err("limit must be 1..=10000".into());
                }
                Ok(())
            }
            Self::Status => Ok(()),
        }
    }
}

/// Wire frame for one management call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagementFrame {
    pub protocol: u32,
    pub request_id: String,
    pub token: String,
    pub request: ManagementRequest,
}

/// Server response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManagementResponse {
    pub protocol: u32,
    pub request_id: String,
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

impl ManagementResponse {
    fn ok(request_id: &str, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            protocol: super::protocol::PROTOCOL_VERSION,
            request_id: request_id.into(),
            ok: true,
            message: message.into(),
            data,
        }
    }

    fn error(request_id: &str, message: impl Into<String>) -> Self {
        Self {
            protocol: super::protocol::PROTOCOL_VERSION,
            request_id: request_id.into(),
            ok: false,
            message: message.into(),
            data: None,
        }
    }
}

/// Read a management token from a 0600 file.
pub fn read_token(path: &Path) -> Result<String, ManagementError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::metadata(path)
            .map_err(|error| ManagementError::TokenRead(path.display().to_string(), error))?;
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(ManagementError::TokenPermissions(
                path.display().to_string(),
                mode,
            ));
        }
    }
    let token = std::fs::read_to_string(path)
        .map_err(|error| ManagementError::TokenRead(path.display().to_string(), error))?;
    let token = token.trim().to_string();
    if token.is_empty() || token.len() > MAX_TOKEN || token.contains('\n') || token.contains('\r') {
        return Err(ManagementError::TokenInvalid);
    }
    Ok(token)
}

/// Create a management token file if it does not exist. Prints nothing about
/// the token itself except its location.
pub fn ensure_token_file(path: &Path) -> Result<bool, ManagementError> {
    if path.exists() {
        read_token(path)?;
        return Ok(false);
    }
    let bytes = random_bytes(32).map_err(|error| {
        ManagementError::TokenRead(
            path.display().to_string(),
            std::io::Error::other(error.to_string()),
        )
    })?;
    let token = format!("hsm_{}", hex_encode(&bytes));
    write_private(path, token.as_bytes()).map_err(|error| {
        ManagementError::TokenRead(
            path.display().to_string(),
            std::io::Error::other(error.to_string()),
        )
    })?;
    Ok(true)
}

/// Bounded management server loop.
pub fn serve(
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    storage: Arc<FleetStorage>,
    token: String,
    requests_per_minute: u32,
    stop: Arc<AtomicBool>,
) {
    let _ = listener.set_nonblocking(true);
    let mut rate = RateLimit::new(requests_per_minute.max(1));
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                let _ = stream.set_nodelay(true);
                if let Ok(tls_stream) = transport::accept(stream, Arc::clone(&tls)) {
                    handle_connection(tls_stream, &storage, &token, &mut rate, peer);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn handle_connection(
    mut stream: rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    storage: &FleetStorage,
    token: &str,
    rate: &mut RateLimit,
    _peer: SocketAddr,
) {
    for _ in 0..MAX_REQUESTS_PER_CONNECTION {
        let body = match read_frame(&mut stream) {
            Ok(body) => body,
            Err(_) => return,
        };
        if body.len() > MAX_REQUEST_BYTES {
            let response = ManagementResponse::error("unknown", "request is too large");
            let _ = send_response(&mut stream, &response);
            return;
        }
        let frame: ManagementFrame = match serde_json::from_slice(&body) {
            Ok(frame) => frame,
            Err(error) => {
                let response =
                    ManagementResponse::error("unknown", format!("malformed request: {error}"));
                let _ = send_response(&mut stream, &response);
                return;
            }
        };
        let request_id = sanitize_request_id(&frame.request_id);
        if !constant_time_eq(frame.token.as_bytes(), token.as_bytes()) {
            let response = ManagementResponse::error(&request_id, "unauthorized");
            let _ = send_response(&mut stream, &response);
            return;
        }
        if !rate.allow(now_ms()) {
            let response = ManagementResponse::error(&request_id, "rate limited");
            let _ = send_response(&mut stream, &response);
            return;
        }
        let response = match frame.request.validate() {
            Ok(()) => handle_request(storage, &frame.request, &request_id),
            Err(error) => ManagementResponse::error(&request_id, error),
        };
        if send_response(&mut stream, &response).is_err() {
            return;
        }
    }
}

fn sanitize_request_id(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | ':' | '-')
        })
        .take(64)
        .collect();
    if filtered.is_empty() {
        "unknown".into()
    } else {
        filtered
    }
}

fn send_response(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    response: &ManagementResponse,
) -> Result<(), ManagementError> {
    let body = serde_json::to_vec(response)
        .map_err(|error| ManagementError::Request(error.to_string()))?;
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(ManagementError::Request("response is too large".into()));
    }
    write_frame(stream, &body).map_err(ManagementError::from)
}

fn handle_request(
    storage: &FleetStorage,
    request: &ManagementRequest,
    request_id: &str,
) -> ManagementResponse {
    match request {
        ManagementRequest::SubmitBenchmark {
            host_id,
            workload,
            duration_ms,
            threads,
            storage_file_bytes,
            ttl_ms,
        } => {
            let now = now_ms();
            if storage.host(host_id).ok().flatten().is_none() {
                return ManagementResponse::error(request_id, "host is not enrolled");
            }
            let random = random_bytes(8)
                .map(|bytes| hex_encode(&bytes))
                .unwrap_or_default();
            let job = BenchmarkJob {
                request_id: format!("req_{now}_{random}"),
                workload: workload.clone(),
                duration_ms: *duration_ms,
                threads: *threads,
                storage_file_bytes: *storage_file_bytes,
                issued_at_ms: now,
                expires_at_ms: now.saturating_add(*ttl_ms),
                nonce: format!("n_{random}"),
            };
            if job.validate().is_err() {
                return ManagementResponse::error(request_id, "invalid benchmark request");
            }
            match storage.enqueue_benchmark_request(host_id, &job) {
                Ok(true) => ManagementResponse::ok(
                    request_id,
                    "queued; the agent still requires a local-owner grant",
                    Some(serde_json::json!({
                        "request_id": job.request_id,
                        "host_id": host_id,
                        "status": "pending_authorization",
                        "expires_at_ms": job.expires_at_ms,
                    })),
                ),
                Ok(false) => ManagementResponse::error(request_id, "request already exists"),
                Err(error) => ManagementResponse::error(request_id, error.to_string()),
            }
        }
        ManagementRequest::CancelBenchmark { request_id: id } => {
            match storage.cancel_benchmark_request(id, now_ms()) {
                Ok(true) => ManagementResponse::ok(request_id, "cancelled", None),
                Ok(false) => ManagementResponse::error(
                    request_id,
                    "request is unknown or already started/terminal",
                ),
                Err(error) => ManagementResponse::error(request_id, error.to_string()),
            }
        }
        ManagementRequest::ListBenchmarks { host_id, limit } => {
            match storage.benchmark_requests(host_id.as_deref(), *limit) {
                Ok(rows) => ManagementResponse::ok(
                    request_id,
                    format!("{} request(s)", rows.len()),
                    Some(serde_json::json!(
                        rows.iter()
                            .map(|row| serde_json::json!({
                                "request_id": row.request_id,
                                "host_id": row.host_id,
                                "workload": row.workload,
                                "duration_ms": row.duration_ms,
                                "threads": row.threads,
                                "status": row.status,
                                "issued_at_ms": row.issued_at_ms,
                                "expires_at_ms": row.expires_at_ms,
                                "completed_at_ms": row.completed_at_ms,
                                "error": row.error,
                            }))
                            .collect::<Vec<_>>()
                    )),
                ),
                Err(error) => ManagementResponse::error(request_id, error.to_string()),
            }
        }
        ManagementRequest::ListHosts { limit } => match storage.hosts(*limit, None) {
            Ok(rows) => ManagementResponse::ok(
                request_id,
                format!("{} host(s)", rows.len()),
                Some(serde_json::json!(
                    rows.iter()
                        .map(|host| serde_json::json!({
                            "host_id": host.host_id,
                            "display_name": host.display_name,
                            "group": host.group,
                            "status": host.status.as_str(),
                            "agent_version": host.agent_version,
                            "last_seen_ms": host.last_seen_ms,
                        }))
                        .collect::<Vec<_>>()
                )),
            ),
            Err(error) => ManagementResponse::error(request_id, error.to_string()),
        },
        ManagementRequest::Status => ManagementResponse::ok(
            request_id,
            "management endpoint",
            Some(serde_json::json!({
                "protocol": super::protocol::PROTOCOL_VERSION,
                "collector_version": crate::VERSION,
                "capabilities": ["submit_benchmark", "cancel_benchmark", "list_benchmarks", "list_hosts"],
                "remote_gpu_benchmarks": false,
                "local_owner_authorization_required": true,
            })),
        ),
    }
}

struct RateLimit {
    limit: u32,
    window_start: u64,
    count: u32,
}

impl RateLimit {
    fn new(limit: u32) -> Self {
        Self {
            limit,
            window_start: 0,
            count: 0,
        }
    }

    fn allow(&mut self, now: u64) -> bool {
        if now.saturating_sub(self.window_start) >= 60_000 {
            self.window_start = now;
            self.count = 0;
        }
        self.count = self.count.saturating_add(1);
        self.count <= self.limit
    }
}

/// Synchronous management client used by the desktop (on a worker thread).
#[derive(Debug, Clone)]
pub struct ManagementClient {
    pub address: String,
    pub server_name: String,
    pub ca_certificate: PathBuf,
    pub token_file: PathBuf,
    pub timeout: Duration,
}

impl ManagementClient {
    /// Execute one request over TLS.
    pub fn call(&self, request: &ManagementRequest) -> Result<ManagementResponse, ManagementError> {
        request.validate().map_err(ManagementError::Rejected)?;
        let token = read_token(&self.token_file)?;
        let config = transport::client_config(&self.ca_certificate)?;
        let mut stream =
            transport::connect(&self.address, config, &self.server_name, self.timeout)?;
        let frame = ManagementFrame {
            protocol: super::protocol::PROTOCOL_VERSION,
            request_id: format!("m_{}", now_ms()),
            token,
            request: request.clone(),
        };
        let body = serde_json::to_vec(&frame)
            .map_err(|error| ManagementError::Request(error.to_string()))?;
        if body.len() > MAX_REQUEST_BYTES {
            return Err(ManagementError::Request("request is too large".into()));
        }
        write_frame(&mut stream, &body)?;
        let response = read_frame(&mut stream)?;
        if response.len() > MAX_RESPONSE_BYTES {
            return Err(ManagementError::Request("response is too large".into()));
        }
        let response: ManagementResponse = serde_json::from_slice(&response)
            .map_err(|error| ManagementError::Request(error.to_string()))?;
        if !response.ok {
            return Err(ManagementError::Rejected(response.message));
        }
        Ok(response)
    }
}

/// Bind the management listener, if enabled.
pub fn bind(config: &ManagementConfig) -> Result<Option<(TcpListener, String)>, ManagementError> {
    if !config.enabled {
        return Ok(None);
    }
    let path = config
        .token_file
        .as_deref()
        .ok_or(ManagementError::TokenInvalid)?;
    let token = read_token(path)?;
    let listener = TcpListener::bind(&config.listen).map_err(|error| {
        ManagementError::Request(format!("could not bind {}: {error}", config.listen))
    })?;
    Ok(Some((listener, token)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn requests_are_typed_and_bounded() {
        let valid = ManagementRequest::SubmitBenchmark {
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            workload: "cpu_integer".into(),
            duration_ms: 1_000,
            threads: 1,
            storage_file_bytes: 0,
            ttl_ms: 60_000,
        };
        assert_eq!(valid.validate(), Ok(()));
        let gpu = ManagementRequest::SubmitBenchmark {
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            workload: "gpu_vector_add".into(),
            duration_ms: 1_000,
            threads: 1,
            storage_file_bytes: 0,
            ttl_ms: 60_000,
        };
        assert!(gpu.validate().is_err());
        let too_long = ManagementRequest::SubmitBenchmark {
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            workload: "cpu_integer".into(),
            duration_ms: 400_000,
            threads: 1,
            storage_file_bytes: 0,
            ttl_ms: 60_000,
        };
        assert!(too_long.validate().is_err());
        assert!(
            ManagementRequest::CancelBenchmark {
                request_id: String::new()
            }
            .validate()
            .is_err()
        );
        assert!(
            ManagementRequest::ListBenchmarks {
                host_id: Some("../../etc".into()),
                limit: 10
            }
            .validate()
            .is_err()
        );
        assert!(
            ManagementRequest::ListHosts { limit: 0 }
                .validate()
                .is_err()
        );
    }

    #[test]
    fn token_file_is_private_and_not_printed() {
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path().join("management.token");
        assert!(ensure_token_file(&path).unwrap());
        assert!(!ensure_token_file(&path).unwrap());
        let token = read_token(&path).unwrap();
        assert!(token.starts_with("hsm_"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(matches!(
                read_token(&path),
                Err(ManagementError::TokenPermissions(..))
            ));
        }
    }

    #[test]
    fn rate_limit_is_bounded() {
        let mut rate = RateLimit::new(2);
        assert!(rate.allow(1_000));
        assert!(rate.allow(1_001));
        assert!(!rate.allow(1_002));
        assert!(rate.allow(61_000));
    }

    #[test]
    fn disabled_configuration_binds_nothing() {
        let config = ManagementConfig::default();
        config.validate().unwrap();
        let mut stop = AtomicBool::new(true);
        let _ = &mut stop;
        assert!(bind(&config).unwrap().is_none());
    }
}
