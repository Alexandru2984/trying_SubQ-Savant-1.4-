//! Headless telemetry agent.
//!
//! The agent reuses the exact hardware collectors of the desktop application
//! through the library. It never links the GPUI interface, is read-only, and
//! can only submit telemetry, inventory, heartbeats and status to a collector.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::inventory::{Sampler, SamplingConfig};
use crate::model::availability::Availability;
use crate::model::snapshot::{Inventory, SensorCategory, Snapshot};

use super::config::{AgentConfig, AgentCredential};
use super::crypto::{
    hex_decode, hex_encode, hmac_sha256_hex, random_bytes, sha256_hex, signing_context,
};
use super::docker::DockerClient;
use super::identity::HostIdentity;
use super::protocol::{
    AgentClockQuality, AgentStatus, BenchmarkJob, BenchmarkReport, ClientFrame, ClientMessage,
    CollectorHealth, ContainerObservation, EnrollRequest, ErrorCode, EventSeverity, Heartbeat,
    HostEvent, HostInventory, HostRegistration, MAX_CLOCK_OFFSET_MS, MetricSample, RequestAuth,
    ResponseBody, ServerFrame, ServerResult, ServiceCheckObservation, ServiceObservation,
    TelemetryBatch, decode_server, encode_client, now_ms, read_frame, write_frame,
};
use super::service_health;
use super::spool::{Spool, SpoolLimits};
use super::systemd;
use super::transport;

/// How often static inventory is refreshed.
pub const INVENTORY_REFRESH: Duration = Duration::from_secs(300);
/// How often Docker/systemd/health checks run.
pub const SLOW_COLLECTOR_INTERVAL: Duration = Duration::from_secs(15);
/// Maximum batches delivered per cycle.
pub const DELIVERY_BATCH_LIMIT: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Config(#[from] super::config::ConfigError),
    #[error(transparent)]
    Identity(#[from] super::identity::IdentityError),
    #[error(transparent)]
    Spool(#[from] super::spool::SpoolError),
    #[error(transparent)]
    Transport(#[from] transport::TransportError),
    #[error(transparent)]
    Protocol(#[from] super::protocol::ProtocolError),
    #[error("collector rejected the request ({code:?}): {message}")]
    Rejected { code: ErrorCode, message: String },
    #[error("no agent credential is available; enroll this host first")]
    NotEnrolled,
    #[error("agent I/O failed: {0}")]
    Io(String),
}

/// Delivery counters for self-observability.
#[derive(Debug, Default)]
pub struct AgentCounters {
    pub sent_batches: AtomicU64,
    pub retried_batches: AtomicU64,
    pub dropped_batches: AtomicU64,
    pub delivered_samples: AtomicU64,
    pub bytes_sent: AtomicU64,
}

/// Snapshot of agent counters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentMetrics {
    pub sent_batches: u64,
    pub retried_batches: u64,
    pub dropped_batches: u64,
    pub delivered_samples: u64,
    pub bytes_sent: u64,
    pub spool_batches: u64,
    pub spool_bytes: u64,
}

/// One delivery attempt result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryReport {
    pub delivered: usize,
    pub duplicates: usize,
    pub remaining: u64,
    pub error: Option<String>,
}

/// Slow-changing collector results, kept between cycles.
#[derive(Default)]
struct SlowState {
    last_run: Option<Instant>,
    containers: Vec<ContainerObservation>,
    services: Vec<ServiceObservation>,
    checks: Vec<ServiceCheckObservation>,
    inventory: Option<Inventory>,
    last_inventory: Option<Instant>,
}

/// A running agent instance (not yet connected).
pub struct Agent {
    config: AgentConfig,
    identity: HostIdentity,
    credential: Option<AgentCredential>,
    spool: Spool,
    sampler: Sampler,
    session_id: String,
    sequence: u64,
    slow: SlowState,
    counters: Arc<AgentCounters>,
    started: Instant,
    last_heartbeat: Option<Instant>,
    backoff_attempt: u32,
    next_attempt: Instant,
    last_error: Option<String>,
    clock_quality: AgentClockQuality,
    clock_offset_ms: Option<i64>,
    sent_inventory: Option<HostInventory>,
    pending_benchmark: Option<BenchmarkJob>,
    interrupted_benchmark: Option<super::benchmark_auth::InFlightBenchmark>,
    benchmark_cancel: Arc<AtomicBool>,
}

impl Agent {
    /// Load identity, credential and spool.
    pub fn load(config: AgentConfig, counters: Arc<AgentCounters>) -> Result<Self, AgentError> {
        config.validate()?;
        let identity = HostIdentity::load_or_create(&config.identity_file)?;
        let credential = if config.credential_file.exists() {
            Some(AgentCredential::load(&config.credential_file)?)
        } else {
            None
        };
        let spool = Spool::open(
            &config.spool_dir,
            SpoolLimits {
                max_batches: config.spool_max_batches,
                max_bytes: config.spool_max_bytes,
                max_age_ms: config.spool_max_age_ms,
            },
        )?;
        let session_id = session_identifier(&identity);
        let interrupted_benchmark = super::benchmark_auth::read_in_flight(
            &super::benchmark_auth::in_flight_path(&config.spool_dir),
        );
        Ok(Self {
            config,
            identity,
            credential,
            spool,
            sampler: Sampler::new(),
            session_id,
            sequence: 0,
            slow: SlowState::default(),
            counters,
            started: Instant::now(),
            last_heartbeat: None,
            backoff_attempt: 0,
            next_attempt: Instant::now(),
            last_error: None,
            clock_quality: probe_clock_quality(),
            clock_offset_ms: None,
            sent_inventory: None,
            pending_benchmark: None,
            interrupted_benchmark,
            benchmark_cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn host_id(&self) -> &str {
        &self.identity.host_id
    }

    pub fn instance_id(&self) -> &str {
        &self.identity.instance_id
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn boot_id(&self) -> &str {
        &self.identity.boot_id
    }

    pub fn is_enrolled(&self) -> bool {
        self.credential.is_some()
    }

    /// Host registration metadata sent during enrollment.
    pub fn registration(&self) -> HostRegistration {
        let inventory = self.slow.inventory.clone().unwrap_or_default();
        HostRegistration {
            display_name: self
                .config
                .host_name
                .clone()
                .or_else(|| self.identity.display_name.clone())
                .unwrap_or_else(|| format!("host-{}", &self.identity.host_id[2..10])),
            description: self.config.host_description.clone().unwrap_or_default(),
            group: self.config.host_group.clone(),
            environment: self.config.host_environment.clone(),
            role: self.config.host_role.clone(),
            tags: self.config.host_tags.clone(),
            os: inventory.os.name.clone().unwrap_or_default(),
            kernel: inventory.os.kernel.clone().unwrap_or_default(),
            architecture: inventory.os.architecture.clone(),
            agent_version: crate::VERSION.to_string(),
            capabilities: self.capabilities(),
        }
    }

    fn capabilities(&self) -> Vec<String> {
        let selection = &self.config.collectors;
        let mut capabilities = Vec::new();
        for (enabled, name) in [
            (selection.cpu, "cpu"),
            (selection.memory, "memory"),
            (selection.storage, "storage"),
            (selection.network, "network"),
            (selection.filesystems, "filesystems"),
            (selection.sensors, "sensors"),
            (selection.battery, "battery"),
            (selection.gpu, "gpu"),
            (selection.processes, "processes"),
            (selection.docker, "docker"),
            (selection.systemd, "systemd"),
            (selection.service_checks, "service_checks"),
        ] {
            if enabled {
                capabilities.push(name.to_string());
            }
        }
        capabilities
    }

    /// Enroll with a single-use token, obtaining this host's key.
    pub fn enroll(&mut self, token: &str) -> Result<(), AgentError> {
        // Collect inventory first so the registration is complete.
        self.refresh_inventory();
        let request_id = request_identifier();
        let frame = ClientFrame {
            protocol: super::protocol::PROTOCOL_VERSION,
            request_id,
            sent_at_ms: now_ms(),
            auth: None,
            message: ClientMessage::Enroll(EnrollRequest {
                token: token.to_string(),
                host_id: self.identity.host_id.clone(),
                host: self.registration(),
            }),
        };
        let response = self.exchange(&frame)?;
        match response.result {
            ServerResult::Ok {
                body: ResponseBody::Enrolled(enrolled),
            } => {
                if enrolled.host_id != self.identity.host_id {
                    return Err(AgentError::Rejected {
                        code: ErrorCode::Forbidden,
                        message: "collector returned a different host identity".into(),
                    });
                }
                let key = hex_decode(&enrolled.host_key).map_err(|_| AgentError::Rejected {
                    code: ErrorCode::BadRequest,
                    message: "collector returned an invalid key".into(),
                })?;
                let credential = AgentCredential::from_key(
                    enrolled.host_id,
                    enrolled.key_generation,
                    &key,
                    self.config.collector.address.clone(),
                )?;
                credential.save(&self.config.credential_file)?;
                self.credential = Some(credential);
                Ok(())
            }
            ServerResult::Error { code, message } => Err(AgentError::Rejected { code, message }),
            _ => Err(AgentError::Rejected {
                code: ErrorCode::BadRequest,
                message: "unexpected enrollment response".into(),
            }),
        }
    }

    /// Queue a batch for delivery without sampling hardware. Used by
    /// integrations and tests that already have a validated batch.
    pub fn queue_batch(&mut self, batch: &TelemetryBatch) -> Result<(), AgentError> {
        self.spool.push(batch)?;
        Ok(())
    }

    /// One collection cycle: sample, spool, deliver.
    pub fn run_cycle(&mut self) -> Result<DeliveryReport, AgentError> {
        self.refresh_slow();
        let batch = self.collect_batch();
        self.spool.push(&batch)?;
        self.deliver_pending()
    }

    /// Build one telemetry batch from a fresh sample.
    pub fn collect_batch(&mut self) -> TelemetryBatch {
        let selection = self.config.collectors.clone();
        let process_every = if selection.processes { 2 } else { 1000 };
        let gpu_every = if selection.gpu { 2 } else { 10 };
        let sampling = SamplingConfig::validated(self.config.interval_ms, process_every, gpu_every);
        let snapshot = self.sampler.sample(&sampling);
        self.sequence = self.sequence.saturating_add(1);
        let mut samples =
            samples_from_snapshot(&snapshot, &selection, self.slow.inventory.as_ref());
        observation_samples(
            &mut samples,
            &self.slow,
            &selection,
            snapshot.sampled_at_ms.max(1),
        );
        let events = events_from_snapshot(&snapshot);
        let collector_health = snapshot
            .errors
            .iter()
            .take(super::protocol::MAX_COLLECTOR_HEALTH)
            .map(|error| CollectorHealth {
                collector: error.collector.clone(),
                availability: Availability::TemporarilyUnavailable,
                detail: error.message.clone(),
                errors: 1,
            })
            .collect();
        TelemetryBatch {
            batch_id: batch_identifier(snapshot.sampled_at_ms),
            host_id: self.identity.host_id.clone(),
            agent_instance_id: self.identity.instance_id.clone(),
            session_id: self.session_id.clone(),
            boot_id: self.identity.boot_id.clone(),
            sequence: self.sequence,
            collected_at_ms: snapshot.sampled_at_ms.max(1),
            samples,
            events,
            anomalies: Vec::new(),
            collector_health,
            containers: if selection.docker {
                self.slow.containers.clone()
            } else {
                Vec::new()
            },
            services: if selection.systemd {
                self.slow.services.clone()
            } else {
                Vec::new()
            },
            service_checks: if selection.service_checks {
                self.slow.checks.clone()
            } else {
                Vec::new()
            },
        }
    }

    fn refresh_inventory(&mut self) {
        self.slow.inventory = Some(crate::inventory::collect_inventory());
        self.slow.last_inventory = Some(Instant::now());
    }

    fn refresh_slow(&mut self) {
        if self
            .slow
            .last_inventory
            .map(|last| last.elapsed() >= INVENTORY_REFRESH)
            .unwrap_or(true)
        {
            self.refresh_inventory();
        }
        if self
            .slow
            .last_run
            .map(|last| last.elapsed() >= SLOW_COLLECTOR_INTERVAL)
            .unwrap_or(true)
        {
            self.slow.last_run = Some(Instant::now());
            if self.config.collectors.docker {
                let client = DockerClient::new(&self.config.docker.socket);
                self.slow.containers = client.collect(self.config.docker.max_containers).0;
            }
            if self.config.collectors.systemd {
                self.slow.services =
                    systemd::collect(&self.config.systemd.units, Duration::from_secs(5)).0;
            }
            if self.config.collectors.service_checks {
                self.slow.checks = self
                    .config
                    .service_checks
                    .iter()
                    .map(|check| {
                        service_health::check(
                            &check.name,
                            &check.target,
                            check.expect_status,
                            check.expect_body_contains.as_deref(),
                            check.timeout_ms,
                        )
                    })
                    .collect();
            }
        }
    }

    /// Move a batch that can never be delivered out of the queue, so it does
    /// not block all later telemetry. The file is kept for inspection.
    fn set_aside(&mut self, batch_id: &str, reason: &str) {
        let quarantined = self.spool.quarantine(batch_id).ok().flatten();
        self.counters
            .dropped_batches
            .fetch_add(1, Ordering::Relaxed);
        self.last_error = Some(format!(
            "quarantined spool batch {batch_id}: {reason}{}",
            quarantined
                .map(|path| format!(" ({})", path.display()))
                .unwrap_or_default()
        ));
    }

    /// Deliver pending spooled batches in order.
    pub fn deliver_pending(&mut self) -> Result<DeliveryReport, AgentError> {
        if self.credential.is_none() {
            return Err(AgentError::NotEnrolled);
        }
        if Instant::now() < self.next_attempt {
            return Ok(DeliveryReport {
                delivered: 0,
                duplicates: 0,
                remaining: self.spool.stats()?.batches,
                error: self.last_error.clone(),
            });
        }
        let mut delivered = 0;
        let mut duplicates = 0;
        let pending = self.spool.pending()?;
        for entry in pending.iter().take(DELIVERY_BATCH_LIMIT) {
            let batch = match self.spool.read(&entry.batch_id) {
                Ok(Some(batch)) => batch,
                Ok(None) => continue,
                Err(super::spool::SpoolError::Malformed(message)) => {
                    self.set_aside(&entry.batch_id, &message);
                    continue;
                }
                Err(error) => return Err(AgentError::Spool(error)),
            };
            if batch.host_id != self.identity.host_id {
                self.set_aside(&entry.batch_id, "it belongs to another host identity");
                continue;
            }
            match self.send_telemetry(&batch) {
                Ok(ack) => {
                    self.spool.acknowledge(&entry.batch_id)?;
                    if ack.duplicate {
                        duplicates += 1;
                    } else {
                        delivered += 1;
                        self.counters
                            .delivered_samples
                            .fetch_add(ack.accepted_samples, Ordering::Relaxed);
                    }
                    self.counters.sent_batches.fetch_add(1, Ordering::Relaxed);
                    self.backoff_attempt = 0;
                    self.next_attempt = Instant::now();
                    self.last_error = None;
                }
                Err(error) if undeliverable(&error) => {
                    self.set_aside(&entry.batch_id, &error.to_string());
                }
                Err(error) => {
                    self.counters
                        .retried_batches
                        .fetch_add(1, Ordering::Relaxed);
                    self.backoff_attempt = self.backoff_attempt.saturating_add(1);
                    let delay = backoff_delay(
                        self.config.retry.initial_ms,
                        self.config.retry.max_ms,
                        self.backoff_attempt,
                    );
                    self.next_attempt = Instant::now() + Duration::from_millis(delay);
                    self.last_error = Some(error.to_string());
                    return Ok(DeliveryReport {
                        delivered,
                        duplicates,
                        remaining: self.spool.stats()?.batches,
                        error: self.last_error.clone(),
                    });
                }
            }
        }
        Ok(DeliveryReport {
            delivered,
            duplicates,
            remaining: self.spool.stats()?.batches,
            error: None,
        })
    }

    fn send_telemetry(
        &mut self,
        batch: &TelemetryBatch,
    ) -> Result<super::protocol::Ack, AgentError> {
        let message = ClientMessage::Telemetry(batch.clone());
        let frame = self.authenticated_frame(message)?;
        let response = self.exchange(&frame)?;
        match response.result {
            ServerResult::Ok {
                body: ResponseBody::Ack(ack),
            } => Ok(ack),
            ServerResult::Error { code, message } => Err(AgentError::Rejected { code, message }),
            _ => Err(AgentError::Rejected {
                code: ErrorCode::BadRequest,
                message: "unexpected telemetry response".into(),
            }),
        }
    }

    /// Send a heartbeat and agent status if due.
    pub fn maybe_heartbeat(&mut self) -> Result<(), AgentError> {
        if self.credential.is_none() {
            return Ok(());
        }
        let due = self
            .last_heartbeat
            .map(|last| last.elapsed() >= Duration::from_secs(30))
            .unwrap_or(true);
        if !due {
            return Ok(());
        }
        self.send_heartbeat(self.identity.boot_id.clone())?;
        self.send_inventory()
    }

    /// `boot_id` is empty for a one-off request that must not count as an
    /// agent instance of this host.
    fn send_heartbeat(&mut self, boot_id: String) -> Result<(), AgentError> {
        if self.credential.is_none() {
            return Ok(());
        }
        self.last_heartbeat = Some(Instant::now());
        let stats = self.spool.stats()?;
        let heartbeat = Heartbeat {
            host_id: self.identity.host_id.clone(),
            agent_instance_id: self.identity.instance_id.clone(),
            session_id: self.session_id.clone(),
            boot_id,
            sequence: self.sequence,
            sent_at_ms: now_ms(),
            expected_interval_ms: self.config.interval_ms,
            spool_batches: stats.batches,
            spool_bytes: stats.bytes,
            dropped_batches: stats.lost_batches,
            clock_quality: self.clock_quality,
            clock_offset_ms: self.clock_offset_ms,
        };
        let frame = self.authenticated_frame(ClientMessage::Heartbeat(heartbeat))?;
        let response = self.exchange(&frame)?;
        if let ServerResult::Ok {
            body: ResponseBody::Pong {
                pending_benchmark, ..
            },
        } = response.result
        {
            self.pending_benchmark = pending_benchmark;
        }

        let status = AgentStatus {
            host_id: self.identity.host_id.clone(),
            agent_instance_id: self.identity.instance_id.clone(),
            session_id: self.session_id.clone(),
            agent_version: crate::VERSION.to_string(),
            uptime_s: self.started.elapsed().as_secs(),
            cpu_percent: None,
            rss_bytes: process_rss_bytes(),
            spool_batches: stats.batches,
            spool_bytes: stats.bytes,
            sent_batches: self.counters.sent_batches.load(Ordering::Relaxed),
            retried_batches: self.counters.retried_batches.load(Ordering::Relaxed),
            dropped_batches: self.counters.dropped_batches.load(Ordering::Relaxed),
            last_error: self.last_error.clone(),
        };
        let frame = self.authenticated_frame(ClientMessage::Status(status))?;
        let _ = self.exchange(&frame)?;
        Ok(())
    }

    /// The benchmark request most recently delivered by the collector.
    pub fn pending_benchmark(&self) -> Option<&BenchmarkJob> {
        self.pending_benchmark.as_ref()
    }

    /// Poll the collector for a queued benchmark by sending a heartbeat. The
    /// inspection CLI does this next to a running agent, so the heartbeat is
    /// anonymous and does not look like a cloned host.
    pub fn fetch_pending_benchmark(&mut self) -> Result<Option<BenchmarkJob>, AgentError> {
        self.send_heartbeat(String::new())?;
        Ok(self.pending_benchmark.clone())
    }

    /// Run the queued benchmark only if the local policy and an owner-signed
    /// grant allow it, then submit the bounded result.
    pub fn run_pending_benchmark(&mut self) -> Result<Option<BenchmarkReport>, AgentError> {
        let Some(job) = self.pending_benchmark.take() else {
            return Ok(None);
        };
        // Waiting for the local owner is not a failure: keep the collector
        // request pending instead of consuming it with a rejection.
        match super::benchmark_auth::verify_job(&job, &self.config.remote_benchmark, now_ms()) {
            Ok(()) => {}
            Err(super::benchmark_auth::AuthorizationError::MissingGrant)
            | Err(super::benchmark_auth::AuthorizationError::Disabled) => return Ok(None),
            Err(_) => {}
        }
        let started_at_ms = now_ms();
        // Persist an in-flight marker before announcing "running" so a crash
        // can be reported as interrupted on the next start.
        let marker = super::benchmark_auth::InFlightBenchmark {
            request_id: job.request_id.clone(),
            workload: job.workload.clone(),
            started_at_ms,
        };
        let marker_path = super::benchmark_auth::in_flight_path(&self.config.spool_dir);
        if let Err(error) = super::benchmark_auth::write_in_flight(&marker_path, &marker) {
            eprintln!(
                "hardwarescope-agent: a crash during this benchmark will not be reported: {error}"
            );
        }
        let running = BenchmarkReport {
            request_id: job.request_id.clone(),
            host_id: self.identity.host_id.clone(),
            workload: job.workload.clone(),
            started_at_ms,
            duration_ms: 0,
            status: super::protocol::BenchmarkStatus::Running,
            result_json: None,
            error: None,
        };
        self.send_benchmark_report(&running)?;

        let mut report = super::benchmark_auth::execute_job(
            &job,
            &self.config.remote_benchmark,
            Arc::clone(&self.benchmark_cancel),
        );
        report.host_id = self.identity.host_id.clone();
        self.send_benchmark_report(&report)?;
        super::benchmark_auth::clear_in_flight(&marker_path);
        Ok(Some(report))
    }

    /// Report a benchmark left running by a previous agent process. The
    /// collector records `interrupted`; no process is killed remotely.
    pub fn report_interrupted_benchmark(&mut self) -> Result<Option<BenchmarkReport>, AgentError> {
        let Some(marker) = self.interrupted_benchmark.take() else {
            return Ok(None);
        };
        let marker_path = super::benchmark_auth::in_flight_path(&self.config.spool_dir);
        let report = BenchmarkReport {
            request_id: marker.request_id,
            host_id: self.identity.host_id.clone(),
            workload: marker.workload,
            started_at_ms: marker.started_at_ms,
            duration_ms: 0,
            status: super::protocol::BenchmarkStatus::Interrupted,
            result_json: None,
            error: Some("agent restarted while the benchmark was running".into()),
        };
        match self.send_benchmark_report(&report) {
            Ok(()) => {
                super::benchmark_auth::clear_in_flight(&marker_path);
                Ok(Some(report))
            }
            Err(AgentError::Rejected { .. }) => {
                // The collector no longer considers it running.
                super::benchmark_auth::clear_in_flight(&marker_path);
                Ok(None)
            }
            Err(error) => {
                // Keep the marker so a later attempt can report it.
                self.interrupted_benchmark = super::benchmark_auth::read_in_flight(&marker_path);
                Err(error)
            }
        }
    }

    fn send_benchmark_report(&mut self, report: &BenchmarkReport) -> Result<(), AgentError> {
        let frame = self.authenticated_frame(ClientMessage::BenchmarkResult(report.clone()))?;
        let response = self.exchange(&frame)?;
        match response.result {
            ServerResult::Ok { .. } => Ok(()),
            ServerResult::Error { code, message } => Err(AgentError::Rejected { code, message }),
        }
    }

    /// Send the static inventory report if it changed since the last one.
    fn send_inventory(&mut self) -> Result<(), AgentError> {
        let Some(inventory) = self.slow.inventory.as_ref() else {
            return Ok(());
        };
        let report = HostInventory {
            host_id: self.identity.host_id.clone(),
            agent_instance_id: self.identity.instance_id.clone(),
            session_id: self.session_id.clone(),
            collected_at_ms: inventory.collected_at_ms.max(1),
            cpu_model: inventory.cpu.model_name.clone(),
            cpu_cores: inventory.cpu.physical_cores,
            cpu_threads: inventory.cpu.logical_processors,
            memory_total_bytes: inventory.total_memory_bytes,
            os: inventory.os.name.clone(),
            kernel: inventory.os.kernel.clone(),
            architecture: inventory.os.architecture.clone(),
            virtualization: inventory.os.virtualization.clone(),
            gpu_names: inventory
                .gpus
                .iter()
                .take(super::protocol::MAX_CAPABILITIES)
                .map(|gpu| gpu.name.clone())
                .collect(),
            disk_names: inventory
                .disks
                .iter()
                .take(super::protocol::MAX_CAPABILITIES)
                .map(|disk| disk.name.clone())
                .collect(),
            network_interfaces: inventory
                .network
                .iter()
                // Containers create and remove virtual interfaces all the
                // time; those are not hardware changes.
                .filter(|interface| !interface.virtual_interface)
                .take(super::protocol::MAX_CAPABILITIES)
                .map(|interface| interface.name.clone())
                .collect(),
            capabilities: Vec::new(),
        };
        let unchanged = self.sent_inventory.as_ref().is_some_and(|sent| {
            HostInventory {
                collected_at_ms: report.collected_at_ms,
                ..sent.clone()
            } == report
        });
        if unchanged {
            return Ok(());
        }
        let frame = self.authenticated_frame(ClientMessage::Inventory(report.clone()))?;
        match self.exchange(&frame)?.result {
            ServerResult::Ok { .. } => {
                self.sent_inventory = Some(report);
                Ok(())
            }
            ServerResult::Error { code, message } => Err(AgentError::Rejected { code, message }),
        }
    }

    /// Run until `stop` is set.
    pub fn run(&mut self, stop: Arc<AtomicBool>) -> Result<(), AgentError> {
        while !stop.load(Ordering::SeqCst) {
            if let Err(error) = self.run_cycle() {
                self.last_error = Some(error.to_string());
                if matches!(error, AgentError::NotEnrolled) {
                    return Err(error);
                }
            }
            let _ = self.maybe_heartbeat();
            let _ = self.report_interrupted_benchmark();
            let _ = self.run_pending_benchmark();
            let deadline = Instant::now() + Duration::from_millis(self.config.interval_ms);
            while Instant::now() < deadline {
                if stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(())
    }

    fn authenticated_frame(&self, message: ClientMessage) -> Result<ClientFrame, AgentError> {
        let credential = self.credential.as_ref().ok_or(AgentError::NotEnrolled)?;
        let key = credential.key_bytes()?;
        let nonce =
            hex_encode(&random_bytes(16).map_err(|error| AgentError::Io(error.to_string()))?);
        let sent_at_ms = now_ms();
        let body = serde_json::to_vec(&message).unwrap_or_default();
        let body_sha256 = sha256_hex(&body);
        let context = signing_context(
            &credential.host_id,
            credential.generation,
            &nonce,
            sent_at_ms,
            &body_sha256,
        );
        let mac = hmac_sha256_hex(&key, context.as_bytes());
        Ok(ClientFrame {
            protocol: super::protocol::PROTOCOL_VERSION,
            request_id: request_identifier(),
            sent_at_ms,
            auth: Some(RequestAuth {
                host_id: credential.host_id.clone(),
                key_generation: credential.generation,
                nonce,
                body_sha256,
                mac,
            }),
            message,
        })
    }

    fn exchange(&mut self, frame: &ClientFrame) -> Result<ServerFrame, AgentError> {
        let config = transport::client_config(&self.config.collector.ca_certificate)?;
        let mut stream = transport::connect(
            &self.config.collector.address,
            config,
            &self.config.collector.server_name,
            Duration::from_millis(self.config.connect_timeout_ms),
        )?;
        let body = encode_client(frame)?;
        write_frame(&mut stream, &body)?;
        self.counters
            .bytes_sent
            .fetch_add(body.len() as u64 + 4, Ordering::Relaxed);
        let response = read_frame(&mut stream)?;
        let response = decode_server(&response)?;
        // The collector's timestamp is the reference for clock quality. This
        // estimate includes network delay; it is not an exact offset.
        self.clock_offset_ms = clock_offset(response.server_time_ms, frame.sent_at_ms);
        Ok(response)
    }

    /// Remove reviewed spool loss records.
    pub fn clear_loss_records(&self) -> Result<usize, super::spool::SpoolError> {
        self.spool.clear_loss_records()
    }

    /// Current counters and spool usage.
    pub fn metrics(&self) -> AgentMetrics {
        let stats = self.spool.stats().unwrap_or_default();
        AgentMetrics {
            sent_batches: self.counters.sent_batches.load(Ordering::Relaxed),
            retried_batches: self.counters.retried_batches.load(Ordering::Relaxed),
            dropped_batches: self.counters.dropped_batches.load(Ordering::Relaxed),
            delivered_samples: self.counters.delivered_samples.load(Ordering::Relaxed),
            bytes_sent: self.counters.bytes_sent.load(Ordering::Relaxed),
            spool_batches: stats.batches,
            spool_bytes: stats.bytes,
        }
    }
}

/// Collector time minus agent time; negative when the agent clock is ahead.
/// Offsets the protocol cannot carry are unknown rather than sent, because an
/// invalid heartbeat would be rejected even after the clock is corrected.
fn clock_offset(server_ms: u64, agent_ms: u64) -> Option<i64> {
    let offset = i64::try_from(i128::from(server_ms) - i128::from(agent_ms)).ok()?;
    (offset.unsigned_abs() <= MAX_CLOCK_OFFSET_MS).then_some(offset)
}

/// True when sending the same batch again cannot succeed.
fn undeliverable(error: &AgentError) -> bool {
    matches!(
        error,
        AgentError::Rejected {
            code: ErrorCode::BadRequest | ErrorCode::PayloadTooLarge,
            ..
        } | AgentError::Protocol(super::protocol::ProtocolError::TooLarge(_))
    )
}

/// Stable session identifier for one agent process on one boot.
pub fn session_identifier(identity: &HostIdentity) -> String {
    let digest = sha256_hex(format!("{}\n{}", identity.boot_id, identity.instance_id).as_bytes());
    format!("s_{}", &digest[..32])
}

/// Generate a bounded, unique batch identifier.
pub fn batch_identifier(timestamp_ms: u64) -> String {
    let random = random_bytes(8)
        .map(|bytes| hex_encode(&bytes))
        .unwrap_or_else(|_| "0000000000000000".into());
    format!("b_{timestamp_ms}_{random}")
}

fn request_identifier() -> String {
    let random = random_bytes(12)
        .map(|bytes| hex_encode(&bytes))
        .unwrap_or_else(|_| "000000000000000000000000".into());
    format!("r_{random}")
}

/// Exponential backoff with bounded jitter.
pub fn backoff_delay(initial_ms: u64, max_ms: u64, attempt: u32) -> u64 {
    let exponent = attempt.min(20);
    let base = initial_ms.saturating_mul(1u64 << exponent).min(max_ms);
    let jitter_range = (base / 4).max(1);
    let jitter = random_bytes(8)
        .map(|bytes| {
            let value = u64::from_le_bytes(bytes[..8].try_into().unwrap_or([0u8; 8]));
            value % jitter_range
        })
        .unwrap_or(0);
    base.saturating_add(jitter).min(max_ms)
}

fn metric(
    name: &str,
    device: Option<String>,
    unit: &str,
    value: Option<f64>,
    availability: Availability,
    source: &str,
    timestamp_ms: u64,
) -> MetricSample {
    let (value, availability) = match value {
        Some(value) if value.is_finite() && availability.is_available() => {
            (Some(value), Availability::Available)
        }
        _ => (None, availability),
    };
    MetricSample {
        metric: name.to_string(),
        device,
        labels: BTreeMap::new(),
        unit: unit.to_string(),
        value,
        availability,
        source: source.to_string(),
        timestamp_ms,
    }
}

fn available(value: Option<f64>) -> Availability {
    if value.is_some() {
        Availability::Available
    } else {
        Availability::Unsupported
    }
}

/// Map a snapshot into bounded protocol samples. A missing value stays an
/// explicit availability state and is never sent as zero.
pub fn samples_from_snapshot(
    snapshot: &Snapshot,
    selection: &super::config::CollectorSelection,
    inventory: Option<&Inventory>,
) -> Vec<MetricSample> {
    let timestamp = snapshot.sampled_at_ms.max(1);
    let mut samples = Vec::new();

    if selection.cpu {
        let cpu = &snapshot.cpu;
        samples.push(metric(
            "cpu.utilization",
            None,
            "percent",
            cpu.total_usage_percent,
            available(cpu.total_usage_percent),
            "proc.stat",
            timestamp,
        ));
        samples.push(metric(
            "cpu.iowait",
            None,
            "percent",
            cpu.iowait_percent,
            available(cpu.iowait_percent),
            "proc.stat",
            timestamp,
        ));
        samples.push(metric(
            "cpu.frequency_hz",
            None,
            "hertz",
            cpu.average_frequency_hz,
            available(cpu.average_frequency_hz),
            "sysfs.cpufreq",
            timestamp,
        ));
        for (name, value) in [
            ("cpu.load1", Some(cpu.load_average.one)),
            ("cpu.load5", Some(cpu.load_average.five)),
            ("cpu.load15", Some(cpu.load_average.fifteen)),
        ] {
            samples.push(metric(
                name,
                None,
                "load",
                value,
                Availability::Available,
                "proc.loadavg",
                timestamp,
            ));
        }
    }

    if selection.memory {
        let memory = &snapshot.memory;
        samples.push(metric(
            "memory.total_bytes",
            None,
            "bytes",
            Some(memory.total_bytes as f64),
            Availability::Available,
            "proc.meminfo",
            timestamp,
        ));
        samples.push(metric(
            "memory.available_bytes",
            None,
            "bytes",
            memory.available_bytes.map(|value| value as f64),
            available(memory.available_bytes.map(|v| v as f64)),
            "proc.meminfo",
            timestamp,
        ));
        samples.push(metric(
            "memory.used_bytes",
            None,
            "bytes",
            memory.used_bytes.map(|value| value as f64),
            available(memory.used_bytes.map(|v| v as f64)),
            "proc.meminfo",
            timestamp,
        ));
        let utilization = match (memory.used_bytes, memory.total_bytes) {
            (Some(used), total) if total > 0 => Some(used as f64 / total as f64 * 100.0),
            _ => None,
        };
        samples.push(metric(
            "memory.utilization",
            None,
            "percent",
            utilization,
            available(utilization),
            "derived.meminfo",
            timestamp,
        ));
        samples.push(metric(
            "memory.pressure.some",
            None,
            "percent",
            memory.pressure_some_avg10,
            available(memory.pressure_some_avg10),
            "proc.pressure",
            timestamp,
        ));
        samples.push(metric(
            "memory.pressure.full",
            None,
            "percent",
            memory.pressure_full_avg10,
            available(memory.pressure_full_avg10),
            "proc.pressure",
            timestamp,
        ));
        samples.push(metric(
            "swap.used_bytes",
            None,
            "bytes",
            memory.swap_used_bytes.map(|value| value as f64),
            available(memory.swap_used_bytes.map(|v| v as f64)),
            "proc.meminfo",
            timestamp,
        ));
        samples.push(metric(
            "swap.in_bytes_per_sec",
            None,
            "bytes_per_second",
            memory.swap_in_bytes_per_sec,
            available(memory.swap_in_bytes_per_sec),
            "proc.vmstat",
            timestamp,
        ));
        samples.push(metric(
            "swap.out_bytes_per_sec",
            None,
            "bytes_per_second",
            memory.swap_out_bytes_per_sec,
            available(memory.swap_out_bytes_per_sec),
            "proc.vmstat",
            timestamp,
        ));
        for swap in &memory.swap_devices {
            samples.push(metric(
                "swap.device.used_percent",
                Some(swap.stable_id()),
                "percent",
                swap.used_percent(),
                swap.availability,
                &swap.source,
                timestamp,
            ));
        }
        for edac in &memory.edac {
            if let Some(value) = edac.corrected_errors.map(|value| value as f64) {
                samples.push(metric(
                    "memory.ecc.corrected",
                    Some(edac.identifier()),
                    "count",
                    Some(value),
                    Availability::Available,
                    &edac.source,
                    timestamp,
                ));
            }
            if let Some(value) = edac.uncorrected_errors.map(|value| value as f64) {
                samples.push(metric(
                    "memory.ecc.uncorrected",
                    Some(edac.identifier()),
                    "count",
                    Some(value),
                    Availability::Available,
                    &edac.source,
                    timestamp,
                ));
            }
        }
    }

    if selection.storage {
        for disk in &snapshot.disks {
            samples.push(metric(
                "disk.read_bytes_per_sec",
                Some(disk.name.clone()),
                "bytes_per_second",
                disk.read_bytes_per_sec,
                available(disk.read_bytes_per_sec),
                "proc.diskstats",
                timestamp,
            ));
            samples.push(metric(
                "disk.write_bytes_per_sec",
                Some(disk.name.clone()),
                "bytes_per_second",
                disk.write_bytes_per_sec,
                available(disk.write_bytes_per_sec),
                "proc.diskstats",
                timestamp,
            ));
            samples.push(metric(
                "disk.utilization",
                Some(disk.name.clone()),
                "percent",
                disk.utilization_percent,
                available(disk.utilization_percent),
                "proc.diskstats",
                timestamp,
            ));
            samples.push(metric(
                "disk.latency_ms",
                Some(disk.name.clone()),
                "milliseconds",
                disk.average_latency_ms,
                available(disk.average_latency_ms),
                "proc.diskstats",
                timestamp,
            ));
        }
    }

    if selection.network {
        for network in &snapshot.networks {
            samples.push(metric(
                "network.rx_bytes_per_sec",
                Some(network.name.clone()),
                "bytes_per_second",
                network.rx_bytes_per_sec,
                available(network.rx_bytes_per_sec),
                "proc.netdev",
                timestamp,
            ));
            samples.push(metric(
                "network.tx_bytes_per_sec",
                Some(network.name.clone()),
                "bytes_per_second",
                network.tx_bytes_per_sec,
                available(network.tx_bytes_per_sec),
                "proc.netdev",
                timestamp,
            ));
            samples.push(metric(
                "network.rx_errors",
                Some(network.name.clone()),
                "count",
                network.rx_errors.map(|value| value as f64),
                available(network.rx_errors.map(|v| v as f64)),
                "proc.netdev",
                timestamp,
            ));
            samples.push(metric(
                "network.tx_errors",
                Some(network.name.clone()),
                "count",
                network.tx_errors.map(|value| value as f64),
                available(network.tx_errors.map(|v| v as f64)),
                "proc.netdev",
                timestamp,
            ));
        }
    }

    if selection.filesystems
        && let Some(inventory) = inventory
    {
        for disk in &inventory.disks {
            for filesystem in &disk.filesystems {
                let mount = redact_mount(&filesystem.mount_point);
                let used_percent = match (filesystem.total_bytes, filesystem.available_bytes) {
                    (Some(total), Some(available)) if total > 0 => {
                        Some((total.saturating_sub(available)) as f64 / total as f64 * 100.0)
                    }
                    _ => None,
                };
                samples.push(metric(
                    "fs.used_percent",
                    Some(mount.clone()),
                    "percent",
                    used_percent,
                    available(used_percent),
                    "statvfs",
                    timestamp,
                ));
                let inode_percent = match (filesystem.inodes_total, filesystem.inodes_free) {
                    (Some(total), Some(free)) if total > 0 => {
                        Some((total.saturating_sub(free)) as f64 / total as f64 * 100.0)
                    }
                    _ => None,
                };
                samples.push(metric(
                    "fs.inode_used_percent",
                    Some(mount),
                    "percent",
                    inode_percent,
                    available(inode_percent),
                    "statvfs",
                    timestamp,
                ));
            }
        }
    }

    if selection.sensors {
        for sensor in &snapshot.sensors {
            if sensor.category != SensorCategory::Temperature {
                continue;
            }
            let device = format!("{}:{}", sensor.chip, sensor.label);
            samples.push(metric(
                "sensor.temperature_c",
                Some(device),
                "celsius",
                sensor.value,
                sensor.availability,
                &sensor.source,
                timestamp,
            ));
        }
    }

    if selection.gpu {
        for gpu in &snapshot.gpus {
            samples.push(metric(
                "gpu.utilization",
                Some(gpu.id.clone()),
                "percent",
                gpu.utilization_percent,
                available(gpu.utilization_percent),
                &gpu.source,
                timestamp,
            ));
            samples.push(metric(
                "gpu.memory_used_bytes",
                Some(gpu.id.clone()),
                "bytes",
                gpu.vram_used_bytes.map(|value| value as f64),
                available(gpu.vram_used_bytes.map(|v| v as f64)),
                &gpu.source,
                timestamp,
            ));
            samples.push(metric(
                "gpu.temperature_c",
                Some(gpu.id.clone()),
                "celsius",
                gpu.temperature_c,
                available(gpu.temperature_c),
                &gpu.source,
                timestamp,
            ));
            samples.push(metric(
                "gpu.power_watts",
                Some(gpu.id.clone()),
                "watts",
                gpu.power_watts,
                available(gpu.power_watts),
                &gpu.source,
                timestamp,
            ));
        }
    }

    if selection.battery {
        for battery in &snapshot.batteries {
            samples.push(metric(
                "battery.level",
                Some(battery.name.clone()),
                "percent",
                battery.capacity_percent,
                available(battery.capacity_percent),
                "sysfs.power_supply",
                timestamp,
            ));
            samples.push(metric(
                "battery.power_watts",
                Some(battery.name.clone()),
                "watts",
                battery.power_w,
                available(battery.power_w),
                "sysfs.power_supply",
                timestamp,
            ));
        }
    }

    for domain in &snapshot.power_domains {
        samples.push(metric(
            "power.average_watts",
            Some(domain.id.clone()),
            "watts",
            domain.average_power_w,
            domain.availability,
            "sysfs.powercap",
            timestamp,
        ));
    }

    if selection.processes {
        samples.push(metric(
            "process.count",
            None,
            "count",
            Some(snapshot.processes.len() as f64),
            Availability::Available,
            "proc",
            timestamp,
        ));
    }

    samples
}

/// Keep operational mount points and hide the user name in personal ones.
fn redact_mount(mount: &str) -> String {
    for parent in ["/home/", "/run/media/", "/media/"] {
        if let Some(rest) = mount.strip_prefix(parent) {
            let tail = rest.find('/').map_or("", |index| &rest[index..]);
            return format!("{parent}<redacted>{}", tail.trim_end_matches('/'));
        }
    }
    if mount.starts_with("/root/") {
        return mount.replacen("/root", "/root/<redacted>", 1);
    }
    mount.to_string()
}

/// Turn slow-collector observations into ordinary metric samples so alert
/// rules and history can use them.
fn observation_samples(
    samples: &mut Vec<MetricSample>,
    slow: &SlowState,
    selection: &super::config::CollectorSelection,
    timestamp: u64,
) {
    if selection.service_checks {
        for check in &slow.checks {
            samples.push(metric(
                "service.check.ok",
                Some(check.name.clone()),
                "boolean",
                Some(if check.ok { 1.0 } else { 0.0 }),
                Availability::Available,
                "service_health",
                timestamp,
            ));
            if let Some(latency) = check.latency_ms {
                samples.push(metric(
                    "service.check.latency_ms",
                    Some(check.name.clone()),
                    "milliseconds",
                    Some(latency as f64),
                    Availability::Available,
                    "service_health",
                    timestamp,
                ));
            }
        }
    }
    if selection.docker {
        for container in &slow.containers {
            samples.push(metric(
                "container.running",
                Some(container.name.clone()),
                "boolean",
                Some(if container.state == "running" {
                    1.0
                } else {
                    0.0
                }),
                Availability::Available,
                "docker",
                timestamp,
            ));
            if let Some(cpu) = container.cpu_percent {
                samples.push(metric(
                    "container.cpu_percent",
                    Some(container.name.clone()),
                    "percent",
                    Some(cpu),
                    Availability::Available,
                    "docker",
                    timestamp,
                ));
            }
            if let Some(memory) = container.memory_bytes {
                samples.push(metric(
                    "container.memory_bytes",
                    Some(container.name.clone()),
                    "bytes",
                    Some(memory as f64),
                    Availability::Available,
                    "docker",
                    timestamp,
                ));
            }
        }
    }
    if selection.systemd {
        for service in &slow.services {
            samples.push(metric(
                "service.failed",
                Some(service.unit.clone()),
                "boolean",
                Some(if service.failed { 1.0 } else { 0.0 }),
                Availability::Available,
                "systemd",
                timestamp,
            ));
            if let Some(memory) = service.memory_bytes {
                samples.push(metric(
                    "service.memory_bytes",
                    Some(service.unit.clone()),
                    "bytes",
                    Some(memory as f64),
                    Availability::Available,
                    "systemd",
                    timestamp,
                ));
            }
        }
    }
}

fn events_from_snapshot(snapshot: &Snapshot) -> Vec<HostEvent> {
    snapshot
        .errors
        .iter()
        .take(super::protocol::MAX_BATCH_EVENTS)
        .map(|error| HostEvent {
            kind: "collector_error".into(),
            severity: EventSeverity::Warning,
            timestamp_ms: snapshot.sampled_at_ms.max(1),
            device: None,
            message: format!("{}: {}", error.collector, error.message),
            details: BTreeMap::new(),
        })
        .collect()
}

/// Query the operating system's clock discipline state.
///
/// On Linux this is the read-only `adjtimex(2)` query used by NTP clients.
/// A failure is reported as unknown rather than assuming synchronization.
pub fn probe_clock_quality() -> AgentClockQuality {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `timex` is a plain C struct; zeroing it is valid, and
        // `adjtimex` only reads/writes the provided struct. No privilege is
        // required for the query and no clock adjustment is requested.
        let mut timex: libc::timex = unsafe { std::mem::zeroed() };
        let result = unsafe { libc::adjtimex(&mut timex) };
        if result < 0 {
            return AgentClockQuality::Unknown;
        }
        let unsynchronized = timex.status & libc::STA_UNSYNC != 0;
        if unsynchronized || result == libc::TIME_ERROR {
            AgentClockQuality::Unsynchronized
        } else {
            AgentClockQuality::Synchronized
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        AgentClockQuality::Unknown
    }
}

/// Resident set size of this process, when the platform exposes it.
pub fn process_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            let kilobytes: u64 = value.split_whitespace().next()?.parse().ok()?;
            return Some(kilobytes * 1024);
        }
    }
    None
}

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_stop_signal(_signal: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

/// Install SIGINT/SIGTERM handlers that request a graceful stop.
///
/// SAFETY: `libc::signal` is called with a handler that only performs an
/// atomic store, which is async-signal-safe. The handler stays installed for
/// the process lifetime and references only a static value.
pub fn install_stop_handler() -> Arc<AtomicBool> {
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
    }
    let flag = Arc::new(AtomicBool::new(false));
    let watcher = Arc::clone(&flag);
    std::thread::spawn(move || {
        while !STOP_REQUESTED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
        watcher.store(true, Ordering::SeqCst);
    });
    flag
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::config::{
        CollectorEndpoint, CollectorSelection, DockerConfig, RetryPolicy, SystemdConfig,
    };

    fn empty_snapshot(timestamp: u64) -> Snapshot {
        Snapshot {
            sampled_at_ms: timestamp,
            ..Default::default()
        }
    }

    #[test]
    fn missing_values_remain_explicit_states() {
        let snapshot = empty_snapshot(1_000);
        let samples = samples_from_snapshot(&snapshot, &CollectorSelection::default(), None);
        assert!(!samples.is_empty());
        for sample in &samples {
            if sample.value.is_none() {
                assert_ne!(sample.availability, Availability::Available);
            }
        }
        let cpu = samples
            .iter()
            .find(|sample| sample.metric == "cpu.utilization")
            .unwrap();
        assert_eq!(cpu.availability, Availability::Unsupported);
        assert_eq!(cpu.value, None);
    }

    #[test]
    fn home_mounts_are_redacted() {
        assert_eq!(redact_mount("/home/alice"), "/home/<redacted>");
        assert_eq!(
            redact_mount("/home/alice/projects"),
            "/home/<redacted>/projects"
        );
        assert_eq!(
            redact_mount("/run/media/alice/USB"),
            "/run/media/<redacted>/USB"
        );
        assert_eq!(redact_mount("/media/alice"), "/media/<redacted>");
        assert_eq!(redact_mount("/var/lib"), "/var/lib");
    }

    #[test]
    fn backoff_is_bounded_and_grows() {
        let first = backoff_delay(500, 60_000, 1);
        let later = backoff_delay(500, 60_000, 8);
        assert!(first <= 60_000);
        assert!(later <= 60_000);
        assert!(later >= 500);
        assert_eq!(backoff_delay(500, 60_000, 100), 60_000);
    }

    #[test]
    fn batch_ids_are_bounded_and_unique() {
        let first = batch_identifier(1_000);
        let second = batch_identifier(1_000);
        assert_ne!(first, second);
        assert!(first.len() <= 64);
        assert!(
            first
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );
    }

    fn agent_config(
        directory: &std::path::Path,
        address: String,
        ca: std::path::PathBuf,
    ) -> AgentConfig {
        AgentConfig {
            collector: CollectorEndpoint {
                address,
                server_name: "localhost".into(),
                ca_certificate: ca,
            },
            identity_file: directory.join("identity.json"),
            credential_file: directory.join("credential.json"),
            spool_dir: directory.join("spool"),
            host_name: Some("test-agent".into()),
            host_description: None,
            host_group: "lab".into(),
            host_environment: "test".into(),
            host_role: "server".into(),
            host_tags: Vec::new(),
            interval_ms: 1_000,
            batch_max_samples: 128,
            spool_max_batches: 32,
            spool_max_bytes: 1024 * 1024,
            spool_max_age_ms: 600_000,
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
    fn agent_without_collector_spools_offline_data_within_limits() {
        let directory = tempfile::TempDir::new().unwrap();
        let config = agent_config(
            directory.path(),
            "127.0.0.1:1".into(),
            directory.path().join("ca.pem"),
        );
        let mut agent = Agent::load(config, Arc::new(AgentCounters::default())).unwrap();
        // Not enrolled, so delivery fails but collection still spools.
        assert!(matches!(agent.run_cycle(), Err(AgentError::NotEnrolled)));
        let stats = agent.metrics();
        assert_eq!(stats.spool_batches, 1);
    }

    #[test]
    fn agent_sends_only_through_the_collector_api() {
        // The ClientMessage enum has no command variant; this test fails to
        // compile if one is ever added.
        fn assert_no_command_variant(message: &ClientMessage) {
            match message {
                ClientMessage::Enroll(_)
                | ClientMessage::Inventory(_)
                | ClientMessage::Telemetry(_)
                | ClientMessage::Heartbeat(_)
                | ClientMessage::Status(_)
                | ClientMessage::BenchmarkResult(_) => {}
            }
        }
        assert_no_command_variant(&ClientMessage::Heartbeat(Heartbeat {
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            agent_instance_id: "i_1".into(),
            session_id: "s_1".into(),
            boot_id: "boot-1".into(),
            sequence: 1,
            sent_at_ms: 1,
            expected_interval_ms: 1_000,
            spool_batches: 0,
            spool_bytes: 0,
            dropped_batches: 0,
            clock_quality: AgentClockQuality::Unknown,
            clock_offset_ms: None,
        }));
    }

    #[test]
    fn clock_offset_is_signed_and_bounded() {
        assert_eq!(clock_offset(5_000, 2_000), Some(3_000));
        assert_eq!(clock_offset(2_000, 5_000), Some(-3_000));
        assert_eq!(clock_offset(MAX_CLOCK_OFFSET_MS + 1, 0), None);
        assert_eq!(clock_offset(0, u64::MAX), None);
    }
}
