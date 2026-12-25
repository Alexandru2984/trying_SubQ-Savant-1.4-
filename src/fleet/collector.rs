//! Optional self-hosted collector service.
//!
//! A single process with a bounded worker pool, one SQLite database and a
//! loopback default. Agents connect outbound over TLS; the collector never
//! initiates connections to monitored hosts and never sends them commands.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustls::ServerConfig;

use super::alerts::{AlertEngine, AlertOutcome};
use super::config::{CollectorConfig, HaSettings, load_or_create_master_key};
use super::crypto::{
    constant_time_eq, derive_host_key, hmac_sha256_hex, sha256_hex, signing_context,
};
use super::net::DeadlineStream;
use super::protocol::{
    Ack, ClientFrame, ClientMessage, ErrorCode, ResponseBody, ServerFrame, ServerResult,
    decode_client, encode_server, now_ms, read_frame, write_frame,
};
use super::storage::{
    AgentAvailability, FleetStorage, FleetStorageError, HostStatus, IngestOutcome,
};
use super::transport::{self, PkiPaths};

/// How often an idle accept loop checks the stop flag.
const ACCEPT_POLL: Duration = Duration::from_millis(10);
/// Longest wait for a silent peer.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum requests served on one connection.
const MAX_REQUESTS_PER_CONNECTION: u32 = 64;
/// Maximum remembered nonces for replay protection, across all hosts.
const MAX_NONCES: usize = 65_536;
/// Maximum keys tracked by one rate limiter.
const MAX_RATE_KEYS: usize = 4096;
/// Fixed rate-limit window.
const RATE_WINDOW_MS: u64 = 60_000;
/// How often lifecycle bookkeeping runs.
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(60);
/// Retention runs on the first pass and then once per this many passes.
const RETENTION_EVERY: u64 = 60;
/// A running benchmark without an update for this long is interrupted. Local
/// policy caps one benchmark at five minutes.
const BENCHMARK_STALE_MS: u64 = 15 * 60 * 1000;

#[derive(Debug, thiserror::Error)]
pub enum CollectorError {
    #[error("collector could not bind {0}: {1}")]
    Bind(String, std::io::Error),
    #[error(transparent)]
    Transport(#[from] transport::TransportError),
    #[error(transparent)]
    Config(#[from] super::config::ConfigError),
    #[error(transparent)]
    Storage(#[from] super::storage::FleetStorageError),
    #[error("collector worker panicked")]
    Worker,
    #[error("high-availability lease failed: {0}")]
    Lease(String),
    #[error(transparent)]
    Management(#[from] super::management::ManagementError),
}

/// Counters exposed for self-observability.
#[derive(Debug, Default)]
pub struct CollectorCounters {
    pub connections_total: AtomicU64,
    pub connections_active: AtomicU64,
    pub requests_total: AtomicU64,
    pub batches_ingested: AtomicU64,
    pub batches_duplicate: AtomicU64,
    pub samples_ingested: AtomicU64,
    pub auth_failures: AtomicU64,
    pub rejected_requests: AtomicU64,
    pub enrollments: AtomicU64,
    pub rate_limited: AtomicU64,
    pub alerts_fired: AtomicU64,
    pub alerts_recovered: AtomicU64,
    pub maintenance_failures: AtomicU64,
    pub started_at_ms: AtomicU64,
}

/// Frozen counter snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectorMetrics {
    pub connections_total: u64,
    pub connections_active: u64,
    pub requests_total: u64,
    pub batches_ingested: u64,
    pub batches_duplicate: u64,
    pub samples_ingested: u64,
    pub auth_failures: u64,
    pub rejected_requests: u64,
    pub enrollments: u64,
    pub rate_limited: u64,
    pub alerts_fired: u64,
    pub alerts_recovered: u64,
    pub maintenance_failures: u64,
    pub uptime_s: u64,
    pub hosts: u64,
}

struct ReplayCache {
    seen: HashMap<String, Instant>,
    window: Duration,
    capacity: usize,
}

impl ReplayCache {
    fn new(window: Duration) -> Self {
        Self {
            seen: HashMap::new(),
            window,
            capacity: MAX_NONCES,
        }
    }

    /// Returns false when the nonce was already used inside the window.
    fn check_and_insert(&mut self, host_id: &str, nonce: &str) -> bool {
        let now = Instant::now();
        self.seen
            .retain(|_, at| now.duration_since(*at) <= self.window);
        let key = format!("{host_id}\n{nonce}");
        if self.seen.contains_key(&key) {
            return false;
        }
        // Bounded even under a flood from many authenticated hosts.
        if self.seen.len() >= self.capacity
            && let Some(oldest) = self
                .seen
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(key, _)| key.clone())
        {
            self.seen.remove(&oldest);
        }
        self.seen.insert(key, now);
        true
    }
}

#[derive(Default)]
struct RateState {
    window_start: u64,
    count: u32,
}

/// Fixed-window request budgets, bounded to `MAX_RATE_KEYS` keys.
#[derive(Default)]
struct RateLimiter {
    windows: HashMap<String, RateState>,
}

impl RateLimiter {
    fn allow(&mut self, key: &str, limit: u32, now: u64) -> bool {
        if self.windows.len() >= MAX_RATE_KEYS && !self.windows.contains_key(key) {
            // Finished windows carry no information; dropping them keeps a
            // burst of one-off keys from locking out new ones forever.
            self.windows
                .retain(|_, state| now.saturating_sub(state.window_start) < RATE_WINDOW_MS);
            if self.windows.len() >= MAX_RATE_KEYS {
                return false;
            }
        }
        let entry = self.windows.entry(key.to_string()).or_default();
        if now.saturating_sub(entry.window_start) >= RATE_WINDOW_MS {
            entry.window_start = now;
            entry.count = 0;
        }
        entry.count = entry.count.saturating_add(1);
        entry.count <= limit
    }
}

struct CollectorState {
    config: CollectorConfig,
    master_key: [u8; 32],
    storage: Arc<FleetStorage>,
    replay: Mutex<ReplayCache>,
    /// Unauthenticated enrollment attempts, keyed by peer address. Kept apart
    /// from `host_rates` so strangers cannot crowd out enrolled hosts.
    peer_rates: Mutex<RateLimiter>,
    host_rates: Mutex<RateLimiter>,
    alerts: Mutex<AlertEngine>,
    counters: CollectorCounters,
}

impl CollectorState {
    /// Charge one request, counting it when the budget is exhausted.
    fn allow(&self, rates: &Mutex<RateLimiter>, key: &str, now: u64) -> bool {
        let allowed = rates.lock().unwrap_or_else(|p| p.into_inner()).allow(
            key,
            self.config.requests_per_minute,
            now,
        );
        if !allowed {
            self.counters.rate_limited.fetch_add(1, Ordering::Relaxed);
        }
        allowed
    }
}

/// Running collector.
pub struct CollectorHandle {
    address: SocketAddr,
    management_address: Option<SocketAddr>,
    stop: Arc<AtomicBool>,
    state: Arc<CollectorState>,
    accept_thread: Option<JoinHandle<()>>,
    workers: Vec<JoinHandle<()>>,
}

impl CollectorHandle {
    /// Bound loopback address actually used (supports ephemeral test ports).
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Management endpoint address when enabled.
    pub fn management_address(&self) -> Option<SocketAddr> {
        self.management_address
    }

    pub fn metrics(&self) -> CollectorMetrics {
        metrics_of(&self.state)
    }

    pub fn storage(&self) -> Arc<FleetStorage> {
        Arc::clone(&self.state.storage)
    }

    /// Ask the collector to stop and wait for a clean shutdown.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.accept_thread.take() {
            let _ = thread.join();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for CollectorHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Bind and start a collector. `listen` may use port 0 in tests.
pub fn start(
    config: CollectorConfig,
    storage: Arc<FleetStorage>,
    master_key: [u8; 32],
) -> Result<CollectorHandle, CollectorError> {
    config.validate()?;
    let server_name = config.effective_server_name();
    let pki = PkiPaths::under(&config.data_dir);
    transport::ensure_pki(&pki, &server_name)?;
    let tls = transport::server_config(&pki)?;
    start_with_listener(config, storage, master_key, tls, None)
}

/// Start using an explicitly bound listener (used after binding ephemeral port).
fn start_with_listener(
    config: CollectorConfig,
    storage: Arc<FleetStorage>,
    master_key: [u8; 32],
    tls: Arc<ServerConfig>,
    listener: Option<TcpListener>,
) -> Result<CollectorHandle, CollectorError> {
    let listener = match listener {
        Some(listener) => listener,
        None => TcpListener::bind(&config.listen)
            .map_err(|error| CollectorError::Bind(config.listen.clone(), error))?,
    };
    listener
        .set_nonblocking(true)
        .map_err(|error| CollectorError::Bind(config.listen.clone(), error))?;
    let address = listener
        .local_addr()
        .map_err(|error| CollectorError::Bind(config.listen.clone(), error))?;

    let alerts = AlertEngine::load(&storage)?;
    let state = Arc::new(CollectorState {
        config: config.clone(),
        master_key,
        storage,
        replay: Mutex::new(ReplayCache::new(Duration::from_millis(
            super::protocol::DEFAULT_CLOCK_SKEW_MS * 2,
        ))),
        peer_rates: Mutex::new(RateLimiter::default()),
        host_rates: Mutex::new(RateLimiter::default()),
        alerts: Mutex::new(alerts),
        counters: CollectorCounters::default(),
    });
    state
        .counters
        .started_at_ms
        .store(now_ms(), Ordering::Relaxed);

    let stop = Arc::new(AtomicBool::new(false));
    let worker_count = config.max_connections.clamp(2, 16).min(8);
    let (sender, receiver) = sync_channel::<(TcpStream, SocketAddr)>(config.max_connections);
    let receiver = Arc::new(Mutex::new(receiver));

    let mut workers = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let receiver = Arc::clone(&receiver);
        let state = Arc::clone(&state);
        let tls = Arc::clone(&tls);
        workers.push(std::thread::spawn(move || {
            loop {
                let item = {
                    let receiver = receiver.lock().unwrap_or_else(|poison| poison.into_inner());
                    receiver.recv()
                };
                let Ok((stream, peer)) = item else {
                    return;
                };
                state
                    .counters
                    .connections_active
                    .fetch_add(1, Ordering::Relaxed);
                serve_connection(&state, &tls, stream, peer);
                state
                    .counters
                    .connections_active
                    .fetch_sub(1, Ordering::Relaxed);
            }
        }));
    }

    let accept_stop = Arc::clone(&stop);
    let accept_state = Arc::clone(&state);
    let accept_thread = std::thread::spawn(move || {
        accept_loop(listener, sender, accept_stop, accept_state);
    });

    if config.notifications.enabled {
        let storage = Arc::clone(&state.storage);
        let notifications = config.notifications.clone();
        let notification_stop = Arc::clone(&stop);
        workers.push(std::thread::spawn(move || {
            super::notify::notification_loop(storage, notifications, notification_stop);
        }));
    }

    {
        let state = Arc::clone(&state);
        let maintenance_stop = Arc::clone(&stop);
        workers.push(std::thread::spawn(move || {
            maintenance_loop(&state, &maintenance_stop);
        }));
    }

    let management = super::management::bind(&config.management)?;
    let management_address = management
        .as_ref()
        .and_then(|(listener, _)| listener.local_addr().ok());
    if let Some((listener, token)) = management {
        let storage = Arc::clone(&state.storage);
        let tls = Arc::clone(&tls);
        let management_stop = Arc::clone(&stop);
        let requests_per_minute = config.management.requests_per_minute;
        workers.push(std::thread::spawn(move || {
            super::management::serve(
                listener,
                tls,
                storage,
                token,
                requests_per_minute,
                management_stop,
            );
        }));
    }

    Ok(CollectorHandle {
        address,
        management_address,
        stop,
        state,
        accept_thread: Some(accept_thread),
        workers,
    })
}

fn maintenance_loop(state: &CollectorState, stop: &AtomicBool) {
    let mut pass = 0u64;
    while !stop.load(Ordering::SeqCst) {
        if maintain(state, now_ms(), pass.is_multiple_of(RETENTION_EVERY)).is_err() {
            state
                .counters
                .maintenance_failures
                .fetch_add(1, Ordering::Relaxed);
        }
        pass = pass.wrapping_add(1);
        let next = Instant::now() + MAINTENANCE_INTERVAL;
        while Instant::now() < next && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// One bookkeeping pass: expire what can no longer happen and, when
/// `retention` is due, apply the configured history and storage limits.
fn maintain(state: &CollectorState, now: u64, retention: bool) -> Result<(), FleetStorageError> {
    let storage = &state.storage;
    storage.expire_benchmark_requests(now)?;
    storage.interrupt_stale_running(now, BENCHMARK_STALE_MS)?;
    storage.prune_enrollment_tokens(now)?;
    storage.close_orphaned_alerts(now)?;
    if retention {
        let days = state.config.retention_days;
        storage.apply_retention(days, now)?;
        storage.enforce_storage_limit(state.config.max_storage_bytes, days, now)?;
    }
    Ok(())
}

fn accept_loop(
    listener: TcpListener,
    sender: SyncSender<(TcpStream, SocketAddr)>,
    stop: Arc<AtomicBool>,
    state: Arc<CollectorState>,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                state
                    .counters
                    .connections_total
                    .fetch_add(1, Ordering::Relaxed);
                if let Err(std::sync::mpsc::TrySendError::Full((stream, _))) =
                    sender.try_send((stream, peer))
                {
                    // Saturated: close immediately instead of growing a queue.
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL);
            }
            Err(_) => std::thread::sleep(ACCEPT_POLL),
        }
    }
}

fn serve_connection(
    state: &Arc<CollectorState>,
    tls: &Arc<ServerConfig>,
    stream: TcpStream,
    peer: SocketAddr,
) {
    let _ = stream.set_nodelay(true);
    let stream = DeadlineStream::new(stream, IDLE_TIMEOUT, transport::EXCHANGE_TIMEOUT);
    let mut tls = match transport::accept(stream, Arc::clone(tls)) {
        Ok(tls) => tls,
        Err(_) => return,
    };
    for _ in 0..MAX_REQUESTS_PER_CONNECTION {
        let body = match read_frame(&mut tls) {
            Ok(body) => body,
            Err(_) => return,
        };
        let response = match decode_client(&body) {
            Ok(frame) => handle_frame(state, frame, peer),
            Err(error) => {
                state
                    .counters
                    .rejected_requests
                    .fetch_add(1, Ordering::Relaxed);
                let code = match error {
                    super::protocol::ProtocolError::TooLarge(_) => ErrorCode::PayloadTooLarge,
                    super::protocol::ProtocolError::UnsupportedVersion { .. } => {
                        ErrorCode::UnsupportedVersion
                    }
                    _ => ErrorCode::BadRequest,
                };
                error_frame("unknown", code, error.to_string())
            }
        };
        let encoded = match encode_server(&response) {
            Ok(encoded) => encoded,
            Err(_) => return,
        };
        if write_frame(&mut tls, &encoded).is_err() {
            return;
        }
    }
}

fn error_frame(request_id: &str, code: ErrorCode, message: impl Into<String>) -> ServerFrame {
    ServerFrame {
        protocol: super::protocol::PROTOCOL_VERSION,
        request_id: request_id.to_string(),
        server_time_ms: now_ms(),
        result: ServerResult::Error {
            code,
            message: message.into(),
        },
    }
}

fn ok_frame(request_id: &str, body: ResponseBody) -> ServerFrame {
    ServerFrame {
        protocol: super::protocol::PROTOCOL_VERSION,
        request_id: request_id.to_string(),
        server_time_ms: now_ms(),
        result: ServerResult::Ok { body },
    }
}

fn handle_frame(state: &Arc<CollectorState>, frame: ClientFrame, peer: SocketAddr) -> ServerFrame {
    state
        .counters
        .requests_total
        .fetch_add(1, Ordering::Relaxed);
    let request_id = frame.request_id.clone();
    let now = now_ms();

    if let ClientMessage::Enroll(_) = frame.message {
        // Enrollment is unauthenticated by design (it carries a single-use
        // token) but is rate limited per peer address. The ephemeral port is
        // not part of the key: reconnecting must not reset the budget.
        if !state.allow(&state.peer_rates, &peer.ip().to_string(), now) {
            return error_frame(&request_id, ErrorCode::RateLimited, "too many requests");
        }
        return handle_enrollment(state, frame, &request_id);
    }

    let auth = match &frame.auth {
        Some(auth) => auth.clone(),
        None => {
            state.counters.auth_failures.fetch_add(1, Ordering::Relaxed);
            return error_frame(
                &request_id,
                ErrorCode::Unauthorized,
                "authentication required",
            );
        }
    };
    // Only authenticated requests spend a host's budget; otherwise anyone who
    // knows a host identifier could exhaust it and silence that host.
    if let Err(frame) = authenticate(state, &frame, &auth, now) {
        state.counters.auth_failures.fetch_add(1, Ordering::Relaxed);
        return frame;
    }
    if !state.allow(&state.host_rates, &auth.host_id, now) {
        return error_frame(&request_id, ErrorCode::RateLimited, "too many requests");
    }
    state
        .storage
        .mark_seen(&auth.host_id, now)
        .unwrap_or_default();

    let host_id = auth.host_id.clone();
    match frame.message {
        ClientMessage::Inventory(inventory) => {
            if inventory.host_id != host_id {
                return error_frame(&request_id, ErrorCode::Forbidden, "host mismatch");
            }
            match state.storage.record_inventory(&inventory, now) {
                Ok(()) => ok_frame(
                    &request_id,
                    ResponseBody::Accepted {
                        kind: "inventory".into(),
                    },
                ),
                Err(_) => error_frame(
                    &request_id,
                    ErrorCode::Internal,
                    "inventory could not be stored",
                ),
            }
        }
        ClientMessage::Telemetry(batch) => {
            if batch.host_id != host_id {
                return error_frame(&request_id, ErrorCode::Forbidden, "host mismatch");
            }
            let payload_hash = sha256_hex(&serde_json::to_vec(&batch).unwrap_or_default());
            match state.storage.ingest_batch(&batch, &payload_hash, now) {
                Ok(IngestOutcome::Accepted { samples }) => {
                    state
                        .counters
                        .batches_ingested
                        .fetch_add(1, Ordering::Relaxed);
                    state
                        .counters
                        .samples_ingested
                        .fetch_add(samples, Ordering::Relaxed);
                    let outcomes = {
                        let mut engine = state.alerts.lock().unwrap_or_else(|p| p.into_inner());
                        engine
                            .evaluate_batch(&state.storage, &batch, now)
                            .unwrap_or_default()
                    };
                    for outcome in outcomes {
                        match outcome {
                            AlertOutcome::Fired => {
                                state.counters.alerts_fired.fetch_add(1, Ordering::Relaxed);
                            }
                            AlertOutcome::Recovered => {
                                state
                                    .counters
                                    .alerts_recovered
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            AlertOutcome::Pending => {}
                        }
                    }
                    ok_frame(
                        &request_id,
                        ResponseBody::Ack(Ack {
                            batch_id: batch.batch_id,
                            accepted_samples: samples,
                            duplicate: false,
                            server_time_ms: now,
                        }),
                    )
                }
                Ok(IngestOutcome::Duplicate) => {
                    state
                        .counters
                        .batches_duplicate
                        .fetch_add(1, Ordering::Relaxed);
                    ok_frame(
                        &request_id,
                        ResponseBody::Ack(Ack {
                            batch_id: batch.batch_id,
                            accepted_samples: 0,
                            duplicate: true,
                            server_time_ms: now,
                        }),
                    )
                }
                Err(error) => {
                    // The agent sets a bad batch aside and retries the rest,
                    // so a storage problem here must not look like bad data.
                    let code = match &error {
                        FleetStorageError::HostNotFound(_) => ErrorCode::Forbidden,
                        error if error.is_constraint_violation() => ErrorCode::BadRequest,
                        _ => ErrorCode::Internal,
                    };
                    error_frame(&request_id, code, "batch was not accepted")
                }
            }
        }
        ClientMessage::Heartbeat(heartbeat) => {
            if heartbeat.host_id != host_id {
                return error_frame(&request_id, ErrorCode::Forbidden, "host mismatch");
            }
            let stored = if heartbeat.boot_id.is_empty() {
                Ok(())
            } else {
                state
                    .storage
                    .note_agent_instance(&host_id, &heartbeat.agent_instance_id, &heartbeat.boot_id)
                    .map(|_| ())
            }
            .and_then(|()| {
                state
                    .storage
                    .record_heartbeat(
                        &host_id,
                        &heartbeat.agent_instance_id,
                        &heartbeat.session_id,
                        heartbeat.sent_at_ms,
                        now,
                        heartbeat.spool_batches,
                        heartbeat.spool_bytes,
                        heartbeat.dropped_batches,
                    )
                    .map(|_| ())
            })
            .and_then(|()| {
                state
                    .storage
                    .record_clock_quality(
                        &host_id,
                        heartbeat.clock_quality,
                        heartbeat.clock_offset_ms,
                        now,
                    )
                    .map(|_| ())
            });
            if stored.is_err() {
                return error_frame(
                    &request_id,
                    ErrorCode::Internal,
                    "heartbeat could not be stored",
                );
            }
            ok_frame(
                &request_id,
                ResponseBody::Pong {
                    server_time_ms: now,
                    pending_benchmark: state
                        .storage
                        .pending_benchmark(&host_id, now)
                        .unwrap_or(None),
                },
            )
        }
        ClientMessage::Status(status) => {
            if status.host_id != host_id {
                return error_frame(&request_id, ErrorCode::Forbidden, "host mismatch");
            }
            if state.storage.record_agent_status(&status, now).is_err() {
                return error_frame(
                    &request_id,
                    ErrorCode::Internal,
                    "agent status could not be stored",
                );
            }
            ok_frame(
                &request_id,
                ResponseBody::Accepted {
                    kind: "status".into(),
                },
            )
        }
        ClientMessage::BenchmarkResult(report) => {
            if report.host_id != host_id {
                return error_frame(&request_id, ErrorCode::Forbidden, "host mismatch");
            }
            let outcome =
                match report.status {
                    super::protocol::BenchmarkStatus::Running => state
                        .storage
                        .mark_benchmark_running(&report.request_id, &host_id, now),
                    super::protocol::BenchmarkStatus::Interrupted => {
                        state.storage.interrupt_benchmark_request(
                            &report.request_id,
                            &host_id,
                            report
                                .error
                                .as_deref()
                                .unwrap_or("agent reported interruption"),
                            now,
                        )
                    }
                    _ => state.storage.complete_benchmark_request(
                        &report.request_id,
                        &host_id,
                        report.status.as_str(),
                        report.result_json.as_deref(),
                        report.error.as_deref(),
                        now,
                    ),
                };
            match outcome {
                Ok(true) => ok_frame(
                    &request_id,
                    ResponseBody::Accepted {
                        kind: "benchmark_result".into(),
                    },
                ),
                Ok(false) => error_frame(
                    &request_id,
                    ErrorCode::Conflict,
                    "benchmark request is unknown, already running or already completed",
                ),
                Err(_) => error_frame(
                    &request_id,
                    ErrorCode::Internal,
                    "benchmark result could not be stored",
                ),
            }
        }
        ClientMessage::Enroll(_) => unreachable!("handled above"),
    }
}

fn handle_enrollment(
    state: &Arc<CollectorState>,
    frame: ClientFrame,
    request_id: &str,
) -> ServerFrame {
    let ClientMessage::Enroll(enroll) = frame.message else {
        unreachable!();
    };
    let now = now_ms();
    let token_hash = sha256_hex(enroll.token.as_bytes());
    // Host identity comes from the request in enrollment; it is bound to the
    // token when the token is consumed.
    let host_id = enroll.host_id.clone();
    let consumed = match state
        .storage
        .consume_enrollment_token(&token_hash, &host_id, now)
    {
        Ok(consumed) => consumed,
        Err(_) => return error_frame(request_id, ErrorCode::Internal, "enrollment failed"),
    };
    if !consumed {
        return error_frame(
            request_id,
            ErrorCode::Unauthorized,
            "enrollment token is invalid, expired or already used",
        );
    }
    let existing = match state.storage.host(&host_id) {
        Ok(host) => host,
        Err(_) => return error_frame(request_id, ErrorCode::Internal, "enrollment failed"),
    };
    let generation = match &existing {
        Some(host) if host.status == HostStatus::Revoked => {
            return error_frame(request_id, ErrorCode::Forbidden, "host is revoked");
        }
        Some(host) => host.key_generation.saturating_add(1),
        None => 1,
    };
    let host = match state
        .storage
        .upsert_host(&enroll.host, &host_id, generation, now)
    {
        Ok(host) => host,
        Err(_) => return error_frame(request_id, ErrorCode::Internal, "enrollment failed"),
    };
    let key = match derive_host_key(&state.master_key, &host_id, generation) {
        Ok(key) => key,
        Err(_) => return error_frame(request_id, ErrorCode::Internal, "enrollment failed"),
    };
    state.counters.enrollments.fetch_add(1, Ordering::Relaxed);
    let _ = state.storage.prune_enrollment_tokens(now);
    ok_frame(
        request_id,
        ResponseBody::Enrolled(super::protocol::EnrollResponse {
            host_id: host.host_id,
            display_name: host.display_name,
            key_generation: generation,
            host_key: super::crypto::hex_encode(&key),
            server_time_ms: now,
            collector_version: crate::VERSION.to_string(),
            protocol: super::protocol::PROTOCOL_VERSION,
            expected_interval_ms: state.config.expected_interval_ms,
        }),
    )
}

#[allow(clippy::result_large_err)] // The error is the protocol frame returned to the client.
fn authenticate(
    state: &Arc<CollectorState>,
    frame: &ClientFrame,
    auth: &super::protocol::RequestAuth,
    now: u64,
) -> Result<(), ServerFrame> {
    let request_id = &frame.request_id;
    let host = state
        .storage
        .host(&auth.host_id)
        .map_err(|_| error_frame(request_id, ErrorCode::Internal, "authentication failed"))?
        .ok_or_else(|| error_frame(request_id, ErrorCode::Unauthorized, "unknown host"))?;
    if host.status == HostStatus::Revoked {
        return Err(error_frame(
            request_id,
            ErrorCode::Forbidden,
            "host is revoked",
        ));
    }
    if host.status == HostStatus::Disabled {
        return Err(error_frame(
            request_id,
            ErrorCode::Forbidden,
            "host is disabled",
        ));
    }
    if auth.key_generation != host.key_generation {
        return Err(error_frame(
            request_id,
            ErrorCode::Unauthorized,
            "credential generation is no longer valid",
        ));
    }
    if now.abs_diff(frame.sent_at_ms) > super::protocol::DEFAULT_CLOCK_SKEW_MS {
        return Err(error_frame(
            request_id,
            ErrorCode::Unauthorized,
            "request timestamp is outside the accepted window",
        ));
    }
    let body = serde_json::to_vec(&frame.message).unwrap_or_default();
    let body_hash = sha256_hex(&body);
    if !constant_time_eq(auth.body_sha256.as_bytes(), body_hash.as_bytes()) {
        return Err(error_frame(
            request_id,
            ErrorCode::Unauthorized,
            "body hash mismatch",
        ));
    }
    let key = derive_host_key(&state.master_key, &auth.host_id, auth.key_generation)
        .map_err(|_| error_frame(request_id, ErrorCode::Internal, "authentication failed"))?;
    let context = signing_context(
        &auth.host_id,
        auth.key_generation,
        &auth.nonce,
        frame.sent_at_ms,
        &auth.body_sha256,
    );
    let expected = hmac_sha256_hex(&key, context.as_bytes());
    if !constant_time_eq(auth.mac.as_bytes(), expected.as_bytes()) {
        return Err(error_frame(
            request_id,
            ErrorCode::Unauthorized,
            "invalid request MAC",
        ));
    }
    let fresh = {
        let mut replay = state.replay.lock().unwrap_or_else(|p| p.into_inner());
        replay.check_and_insert(&auth.host_id, &auth.nonce)
    };
    if !fresh {
        return Err(error_frame(
            request_id,
            ErrorCode::Conflict,
            "replayed request",
        ));
    }
    Ok(())
}

fn metrics_of(state: &CollectorState) -> CollectorMetrics {
    let counters = &state.counters;
    let started = counters.started_at_ms.load(Ordering::Relaxed);
    CollectorMetrics {
        connections_total: counters.connections_total.load(Ordering::Relaxed),
        connections_active: counters.connections_active.load(Ordering::Relaxed),
        requests_total: counters.requests_total.load(Ordering::Relaxed),
        batches_ingested: counters.batches_ingested.load(Ordering::Relaxed),
        batches_duplicate: counters.batches_duplicate.load(Ordering::Relaxed),
        samples_ingested: counters.samples_ingested.load(Ordering::Relaxed),
        auth_failures: counters.auth_failures.load(Ordering::Relaxed),
        rejected_requests: counters.rejected_requests.load(Ordering::Relaxed),
        enrollments: counters.enrollments.load(Ordering::Relaxed),
        rate_limited: counters.rate_limited.load(Ordering::Relaxed),
        alerts_fired: counters.alerts_fired.load(Ordering::Relaxed),
        alerts_recovered: counters.alerts_recovered.load(Ordering::Relaxed),
        maintenance_failures: counters.maintenance_failures.load(Ordering::Relaxed),
        uptime_s: if started == 0 {
            0
        } else {
            now_ms().saturating_sub(started) / 1000
        },
        hosts: state
            .storage
            .hosts(10_000, None)
            .map(|rows| rows.len() as u64)
            .unwrap_or(0),
    }
}

/// Create a collector with an ephemeral loopback port for tests and local
/// simulation. Returns the handle and the CA path needed by agents.
pub fn start_for_test(
    data_directory: &std::path::Path,
    storage: Arc<FleetStorage>,
) -> Result<(CollectorHandle, std::path::PathBuf, [u8; 32]), CollectorError> {
    let config = CollectorConfig {
        data_dir: data_directory.to_path_buf(),
        listen: "127.0.0.1:0".into(),
        availability_delayed_ms: 100,
        availability_offline_ms: 300,
        ..Default::default()
    };
    let master = load_or_create_master_key(&config.master_key_path())?;
    let pki = PkiPaths::under(&config.data_dir);
    transport::ensure_pki(&pki, "localhost")?;
    let tls = transport::server_config(&pki)?;
    let listener = TcpListener::bind(&config.listen)
        .map_err(|error| CollectorError::Bind(config.listen.clone(), error))?;
    let handle = start_with_listener(config, storage, master, tls, Some(listener))?;
    Ok((handle, pki.ca_certificate, master))
}

/// Create a short-lived, single-use enrollment token. The plaintext is
/// returned once; only its SHA-256 hash is stored.
pub fn create_enrollment_token(
    storage: &FleetStorage,
    label: &str,
    ttl_ms: u64,
    now: u64,
) -> Result<String, CollectorError> {
    let ttl = ttl_ms.clamp(1_000, 24 * 60 * 60 * 1000);
    let random = super::crypto::random_bytes(24).map_err(|error| {
        CollectorError::Config(super::config::ConfigError::Invalid(error.to_string()))
    })?;
    let token = format!("hs_enroll_{}", super::crypto::hex_encode(&random));
    storage.create_enrollment_token(
        &sha256_hex(token.as_bytes()),
        label,
        now,
        now.saturating_add(ttl),
    )?;
    Ok(token)
}

/// Read-only health view used by the CLI and the desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectorHealthReport {
    pub hosts: u64,
    pub online: u64,
    pub disconnected: u64,
    pub revoked: u64,
    pub database_bytes: u64,
    pub schema_version: u32,
}

/// Compute a health report from a collector database.
pub fn health_report(
    storage: &FleetStorage,
    now: u64,
    delayed_ms: u64,
    offline_ms: u64,
) -> Result<CollectorHealthReport, CollectorError> {
    let summaries = storage.host_summaries(now, delayed_ms, offline_ms)?;
    let mut report = CollectorHealthReport {
        hosts: summaries.len() as u64,
        online: 0,
        disconnected: 0,
        revoked: 0,
        database_bytes: storage.usage_bytes(),
        schema_version: storage.schema_version(),
    };
    for summary in summaries {
        match summary.availability {
            AgentAvailability::Online => report.online += 1,
            AgentAvailability::Revoked => report.revoked += 1,
            AgentAvailability::Unreachable
            | AgentAvailability::TemporarilyDisconnected
            | AgentAvailability::Delayed => report.disconnected += 1,
            _ => {}
        }
    }
    Ok(report)
}

// ------------------------------------------------------------------ HA lease

/// Lease metadata written inside the lock file. It is informational only:
/// takeover is decided by `flock`, never by this timestamp.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LeaseMetadata {
    pub instance_name: String,
    pub acquired_at_ms: u64,
    pub expires_at_ms: u64,
    pub pid: u32,
}

/// Exclusive lease held for the lifetime of a leader.
struct Lease {
    file: File,
    instance_name: String,
    ttl_ms: u64,
    last_renew_ms: u64,
}

impl Lease {
    /// Try to become leader without blocking.
    fn try_acquire(
        path: &Path,
        instance_name: &str,
        ttl_ms: u64,
    ) -> Result<Option<Self>, CollectorError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| CollectorError::Lease(error.to_string()))?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(path)
            .map_err(|error| CollectorError::Lease(error.to_string()))?;
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is owned by `file` and stays open for the
        // duration of the call. `flock` is advisory and only affects this
        // file; no memory is touched.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::EWOULDBLOCK) => Ok(None),
                _ => Err(CollectorError::Lease(error.to_string())),
            };
        }
        let now = now_ms();
        let mut lease = Self {
            file,
            instance_name: instance_name.to_string(),
            ttl_ms,
            last_renew_ms: now,
        };
        lease.write_metadata(now)?;
        Ok(Some(lease))
    }

    fn write_metadata(&mut self, now: u64) -> Result<(), CollectorError> {
        let metadata = LeaseMetadata {
            instance_name: self.instance_name.clone(),
            acquired_at_ms: now,
            expires_at_ms: now.saturating_add(self.ttl_ms),
            pid: std::process::id(),
        };
        let text = serde_json::to_vec(&metadata)
            .map_err(|error| CollectorError::Lease(error.to_string()))?;
        self.file
            .seek(SeekFrom::Start(0))
            .and_then(|_| self.file.set_len(0))
            .and_then(|_| self.file.write_all(&text))
            .and_then(|_| self.file.sync_data())
            .map_err(|error| CollectorError::Lease(error.to_string()))?;
        self.last_renew_ms = now;
        Ok(())
    }

    /// Renew when a third of the lease has elapsed.
    fn maybe_renew(&mut self, now: u64) -> Result<(), CollectorError> {
        if now.saturating_sub(self.last_renew_ms) >= self.ttl_ms / 3 {
            self.write_metadata(now)?;
        }
        Ok(())
    }

    fn holder(path: &Path) -> Option<LeaseMetadata> {
        let text = std::fs::read(path).ok()?;
        serde_json::from_slice(&text).ok()
    }

    fn release(&mut self) {
        use std::os::fd::AsRawFd;
        // SAFETY: as above; releasing our own advisory lock.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.release();
    }
}

/// Observable HA state for the CLI and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HaStatus {
    pub instance_name: String,
    pub leader: bool,
    pub leader_instance: Option<String>,
    pub leader_since_ms: Option<u64>,
    pub transitions: u64,
    pub address: Option<SocketAddr>,
    pub last_error: Option<String>,
}

/// Handle to an active/passive collector supervisor.
pub struct HaCollectorHandle {
    status: Arc<Mutex<HaStatus>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl HaCollectorHandle {
    pub fn status(&self) -> HaStatus {
        self.status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Wait until this instance becomes leader.
    pub fn wait_for_leader(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if self.status().leader {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        self.status().leader
    }

    /// Stop serving, release the lease and join the supervisor.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Start a collector in active/passive HA mode.
///
/// Both instances share the same data directory (SQLite database, master key,
/// PKI) and lease file, normally on a filesystem with working POSIX locks.
/// The standby does not bind the listening socket until it holds the lease.
pub fn start_ha(
    config: CollectorConfig,
    storage: Arc<FleetStorage>,
    master_key: [u8; 32],
    ha: HaSettings,
) -> Result<HaCollectorHandle, CollectorError> {
    config.validate()?;
    let server_name = config.effective_server_name();
    let pki = PkiPaths::under(&config.data_dir);
    transport::ensure_pki(&pki, &server_name)?;
    let tls = transport::server_config(&pki)?;

    let status = Arc::new(Mutex::new(HaStatus {
        instance_name: ha.instance_name.clone(),
        ..HaStatus::default()
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let thread_status = Arc::clone(&status);
    let thread_stop = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        ha_supervisor(
            config,
            storage,
            master_key,
            ha,
            tls,
            thread_status,
            thread_stop,
        );
    });
    Ok(HaCollectorHandle {
        status,
        stop,
        thread: Some(thread),
    })
}

fn ha_supervisor(
    config: CollectorConfig,
    storage: Arc<FleetStorage>,
    master_key: [u8; 32],
    ha: HaSettings,
    tls: Arc<ServerConfig>,
    status: Arc<Mutex<HaStatus>>,
    stop: Arc<AtomicBool>,
) {
    let mut transitions = 0u64;
    while !stop.load(Ordering::SeqCst) {
        match Lease::try_acquire(&ha.lease_path, &ha.instance_name, ha.lease_ttl_ms) {
            Ok(Some(mut lease)) => {
                let listener = match TcpListener::bind(&config.listen) {
                    Ok(listener) => listener,
                    Err(error) => {
                        let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                        guard.last_error =
                            Some(format!("could not bind {}: {error}", config.listen));
                        drop(lease);
                        std::thread::sleep(Duration::from_millis(ha.poll_ms));
                        continue;
                    }
                };
                let _ = listener.set_nonblocking(true);
                let mut handle = match start_with_listener(
                    config.clone(),
                    Arc::clone(&storage),
                    master_key,
                    Arc::clone(&tls),
                    Some(listener),
                ) {
                    Ok(handle) => handle,
                    Err(error) => {
                        let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                        guard.last_error = Some(error.to_string());
                        drop(lease);
                        std::thread::sleep(Duration::from_millis(ha.poll_ms));
                        continue;
                    }
                };
                transitions = transitions.saturating_add(1);
                {
                    let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                    guard.leader = true;
                    guard.leader_instance = Some(ha.instance_name.clone());
                    guard.leader_since_ms = Some(now_ms());
                    guard.transitions = transitions;
                    guard.address = Some(handle.address());
                    guard.last_error = None;
                }
                while !stop.load(Ordering::SeqCst) {
                    let now = now_ms();
                    if let Err(error) = lease.maybe_renew(now) {
                        let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                        guard.last_error = Some(error.to_string());
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(ha.poll_ms));
                }
                handle.shutdown();
                lease.release();
                {
                    let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                    guard.leader = false;
                    guard.address = None;
                }
            }
            Ok(None) => {
                let holder = Lease::holder(&ha.lease_path)
                    .map(|metadata| metadata.instance_name)
                    .filter(|name| name != &ha.instance_name);
                let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                guard.leader = false;
                guard.address = None;
                guard.leader_instance = holder;
                guard.transitions = transitions;
                guard.last_error = None;
                drop(guard);
                std::thread::sleep(Duration::from_millis(ha.poll_ms));
            }
            Err(error) => {
                let mut guard = status.lock().unwrap_or_else(|p| p.into_inner());
                guard.last_error = Some(error.to_string());
                drop(guard);
                std::thread::sleep(Duration::from_millis(ha.poll_ms));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_recovers_after_a_burst_of_one_off_keys() {
        let mut rates = RateLimiter::default();
        let start = 1_000_000;
        for index in 0..MAX_RATE_KEYS {
            assert!(rates.allow(&format!("key-{index}"), 10, start));
        }
        assert!(!rates.allow("late", 10, start + 1), "table is full");
        assert!(
            rates.allow("late", 10, start + RATE_WINDOW_MS),
            "finished windows must be reclaimed"
        );
        assert!(rates.windows.len() <= MAX_RATE_KEYS);
    }

    #[test]
    fn rate_limiter_enforces_the_budget_per_window() {
        let mut rates = RateLimiter::default();
        let start = 1_000_000;
        assert!(rates.allow("a", 2, start));
        assert!(rates.allow("a", 2, start + 1));
        assert!(!rates.allow("a", 2, start + 2));
        assert!(rates.allow("b", 2, start + 2));
        assert!(rates.allow("a", 2, start + RATE_WINDOW_MS));
    }

    #[test]
    fn full_replay_cache_forgets_the_oldest_nonce_only() {
        let mut cache = ReplayCache::new(Duration::from_secs(600));
        cache.capacity = 3;
        for nonce in ["n1", "n2", "n3", "n4"] {
            assert!(cache.check_and_insert("host", nonce));
            std::thread::sleep(Duration::from_millis(2));
        }
        for nonce in ["n2", "n3", "n4"] {
            assert!(!cache.check_and_insert("host", nonce), "{nonce} replayed");
        }
    }
}
