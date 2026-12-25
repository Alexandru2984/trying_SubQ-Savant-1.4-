//! End-to-end distributed monitoring simulation.
//!
//! Everything runs on loopback with temporary directories and databases:
//! a real TLS collector, real TLS agents and deterministic synthetic metric
//! batches. No production infrastructure is touched.

use std::collections::BTreeMap;
use std::sync::Arc;

use hardwarescope::fleet::PROTOCOL_VERSION;
use hardwarescope::fleet::agent::{Agent, AgentCounters, AgentError};
use hardwarescope::fleet::alerts::{AlertRule, AlertScope, Comparison};
use hardwarescope::fleet::collector::{self, CollectorHandle};
use hardwarescope::fleet::config::{
    AgentConfig, CollectorConfig, CollectorEndpoint, CollectorSelection, DockerConfig, RetryPolicy,
    SystemdConfig,
};
use hardwarescope::fleet::protocol::{
    ClientFrame, ClientMessage, EventSeverity, MetricSample, TelemetryBatch,
};
use hardwarescope::fleet::storage::{FleetStorage, HostStatus, SampleQuery};
use hardwarescope::fleet::transport;
use hardwarescope::model::availability::Availability;
use tempfile::TempDir;

struct Harness {
    _directory: TempDir,
    collector_directory: std::path::PathBuf,
    storage: Arc<FleetStorage>,
    handle: CollectorHandle,
    ca: std::path::PathBuf,
}

impl Harness {
    fn start() -> Self {
        let directory = TempDir::new().unwrap();
        let collector_directory = directory.path().join("collector");
        let storage = Arc::new(FleetStorage::open(&collector_directory.join("fleet.db")).unwrap());
        let (handle, ca, _master) =
            collector::start_for_test(&collector_directory, Arc::clone(&storage)).unwrap();
        Self {
            _directory: directory,
            collector_directory,
            storage,
            handle,
            ca,
        }
    }

    fn agent_config(&self, name: &str) -> AgentConfig {
        let base = self.collector_directory.join("agents").join(name);
        AgentConfig {
            collector: CollectorEndpoint {
                address: self.handle.address().to_string(),
                server_name: "localhost".into(),
                ca_certificate: self.ca.clone(),
            },
            identity_file: base.join("identity.json"),
            credential_file: base.join("credential.json"),
            spool_dir: base.join("spool"),
            host_name: Some(name.to_string()),
            host_description: None,
            host_group: "lab".into(),
            host_environment: "test".into(),
            host_role: "server".into(),
            host_tags: Vec::new(),
            interval_ms: 1_000,
            batch_max_samples: 128,
            spool_max_batches: 64,
            spool_max_bytes: 4 * 1024 * 1024,
            spool_max_age_ms: 3_600_000,
            retry: RetryPolicy::default(),
            collectors: CollectorSelection::default(),
            docker: DockerConfig::default(),
            systemd: SystemdConfig::default(),
            service_checks: Vec::new(),
            connect_timeout_ms: 5_000,
            remote_benchmark: Default::default(),
        }
    }

    fn load_agent(&self, name: &str) -> Agent {
        Agent::load(self.agent_config(name), Arc::new(AgentCounters::default())).unwrap()
    }

    fn token(&self) -> String {
        collector::create_enrollment_token(
            &self.storage,
            "integration",
            600_000,
            hardwarescope::fleet::protocol::now_ms(),
        )
        .unwrap()
    }

    fn restart(&mut self) {
        self.handle.shutdown();
        self.handle =
            collector::start_for_test(&self.collector_directory, Arc::clone(&self.storage))
                .unwrap()
                .0;
    }
}

#[allow(clippy::too_many_arguments)] // Test fixture builder with one argument per field.
fn batch(
    host_id: &str,
    instance_id: &str,
    session_id: &str,
    boot_id: &str,
    id: &str,
    sequence: u64,
    cpu: f64,
    timestamp: u64,
) -> TelemetryBatch {
    TelemetryBatch {
        batch_id: id.into(),
        host_id: host_id.into(),
        agent_instance_id: instance_id.into(),
        session_id: session_id.into(),
        boot_id: boot_id.into(),
        sequence,
        collected_at_ms: timestamp,
        samples: vec![MetricSample {
            metric: "cpu.utilization".into(),
            device: None,
            labels: BTreeMap::new(),
            unit: "percent".into(),
            value: Some(cpu),
            availability: Availability::Available,
            source: "integration".into(),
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

fn agent_batch(agent: &Agent, id: &str, sequence: u64, cpu: f64, timestamp: u64) -> TelemetryBatch {
    batch(
        agent.host_id(),
        agent.instance_id(),
        agent.session_id(),
        agent.boot_id(),
        id,
        sequence,
        cpu,
        timestamp,
    )
}

#[test]
fn multi_host_enrollment_isolation_duplicates_revocation_and_restart() {
    let mut harness = Harness::start();
    // Recent timestamps: the collector applies retention when it starts.
    let now = hardwarescope::fleet::protocol::now_ms();

    // Two authorized agents and one that tries an invalid token.
    let mut agent_a = harness.load_agent("alpha");
    let mut agent_b = harness.load_agent("beta");
    let mut agent_c = harness.load_agent("cloned");
    let token_a = harness.token();
    let token_b = harness.token();
    agent_a.enroll(&token_a).unwrap();
    agent_b.enroll(&token_b).unwrap();
    assert!(agent_a.is_enrolled() && agent_b.is_enrolled());
    assert_ne!(agent_a.host_id(), agent_b.host_id());

    // The token is single-use and an unenrolled host cannot submit.
    let error = agent_c.enroll(&token_a).unwrap_err();
    assert!(matches!(error, AgentError::Rejected { .. }), "{error:?}");
    assert!(matches!(
        agent_c.deliver_pending(),
        Err(AgentError::NotEnrolled)
    ));

    // Distinct telemetry stays separated per host.
    agent_a
        .queue_batch(&agent_batch(&agent_a, "b_a1", 1, 11.0, now + 1_000))
        .unwrap();
    agent_b
        .queue_batch(&agent_batch(&agent_b, "b_b1", 1, 22.0, now + 1_000))
        .unwrap();
    assert_eq!(agent_a.deliver_pending().unwrap().delivered, 1);
    assert_eq!(agent_b.deliver_pending().unwrap().delivered, 1);
    assert!(
        agent_b.metrics().bytes_sent > 0,
        "network byte accounting must be populated"
    );

    let samples_a = harness
        .storage
        .query_samples(&SampleQuery {
            host_id: agent_a.host_id().into(),
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    let samples_b = harness
        .storage
        .query_samples(&SampleQuery {
            host_id: agent_b.host_id().into(),
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(samples_a.len(), 1);
    assert_eq!(samples_b.len(), 1);
    assert_eq!(samples_a[0].value, Some(11.0));
    assert_eq!(samples_b[0].value, Some(22.0));

    // Re-submitting an acknowledged batch is answered as a duplicate and
    // does not double-count samples.
    let replay = agent_batch(&agent_a, "b_a1", 1, 11.0, now + 1_000);
    agent_a.queue_batch(&replay).unwrap();
    let report = agent_a.deliver_pending().unwrap();
    assert_eq!(report.duplicates, 1);
    assert_eq!(
        harness
            .storage
            .query_samples(&SampleQuery {
                host_id: agent_a.host_id().into(),
                limit: 100,
                ..Default::default()
            })
            .unwrap()
            .len(),
        1
    );

    // Revocation immediately removes the host's access.
    assert!(
        harness
            .storage
            .revoke_host(agent_a.host_id(), hardwarescope::fleet::protocol::now_ms())
            .unwrap()
    );
    agent_a
        .queue_batch(&agent_batch(&agent_a, "b_a2", 2, 12.0, now + 2_000))
        .unwrap();
    let report = agent_a.deliver_pending().unwrap();
    assert!(
        report.error.is_some(),
        "revoked agent must not deliver: {report:?}"
    );
    assert_eq!(report.delivered, 0);
    assert_eq!(
        harness
            .storage
            .host(agent_a.host_id())
            .unwrap()
            .unwrap()
            .status,
        HostStatus::Revoked
    );
    // The other host is unaffected.
    agent_b
        .queue_batch(&agent_batch(&agent_b, "b_b2", 2, 23.0, now + 2_000))
        .unwrap();
    assert_eq!(agent_b.deliver_pending().unwrap().delivered, 1);

    // Collector restart preserves registered hosts and stored telemetry.
    harness.restart();
    let mut agent_b_restarted = harness.load_agent("beta");
    assert!(harness.storage.host(agent_b.host_id()).unwrap().is_some());
    agent_b_restarted
        .queue_batch(&agent_batch(
            &agent_b_restarted,
            "b_b3",
            3,
            24.0,
            now + 3_000,
        ))
        .unwrap();
    assert_eq!(agent_b_restarted.deliver_pending().unwrap().delivered, 1);

    // Offline buffering is bounded and delivers after reconnection.
    harness.handle.shutdown();
    let mut offline_agent = harness.load_agent("beta");
    for index in 0..70u64 {
        offline_agent
            .queue_batch(&agent_batch(
                &offline_agent,
                &format!("b_off_{index}"),
                100 + index,
                30.0,
                now + 4_000 + index,
            ))
            .unwrap();
    }
    let offline = offline_agent.deliver_pending().unwrap();
    assert!(offline.error.is_some());
    let metrics = offline_agent.metrics();
    assert!(
        metrics.spool_batches <= 64,
        "spool must stay bounded: {metrics:?}"
    );

    let handle =
        collector::start_for_test(&harness.collector_directory, Arc::clone(&harness.storage))
            .unwrap()
            .0;
    harness.handle = handle;
    let mut reconnected = harness.load_agent("beta");
    let mut delivered = 0;
    for _ in 0..8 {
        let report = reconnected.deliver_pending().unwrap();
        delivered += report.delivered;
        if report.remaining == 0 {
            break;
        }
    }
    assert!(
        delivered > 0,
        "buffered telemetry must be delivered after reconnection"
    );
}

#[test]
fn invalid_and_tampered_payloads_are_rejected() {
    let harness = Harness::start();
    let mut agent = harness.load_agent("alpha");
    let token = harness.token();
    agent.enroll(&token).unwrap();

    let config = transport::client_config(&harness.ca).unwrap();
    let mut stream = transport::connect(
        &harness.handle.address().to_string(),
        config,
        "localhost",
        std::time::Duration::from_secs(5),
    )
    .unwrap();

    // A frame that fails schema validation (bad metric name) is rejected
    // before it can reach storage.
    let mut invalid = agent_batch(&agent, "b_bad", 1, 1.0, 1_000);
    invalid.samples[0].metric = "cpu util; DROP TABLE samples".into();
    let frame = ClientFrame {
        protocol: PROTOCOL_VERSION,
        request_id: "r_invalid".into(),
        sent_at_ms: hardwarescope::fleet::protocol::now_ms(),
        auth: None,
        message: ClientMessage::Telemetry(invalid),
    };
    let body = serde_json::to_vec(&frame).unwrap();
    hardwarescope::fleet::protocol::write_frame(&mut stream, &body).unwrap();
    let response = hardwarescope::fleet::protocol::read_frame(&mut stream).unwrap();
    let response: serde_json::Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(response["status"], "error");
    assert_eq!(harness.handle.metrics().rejected_requests, 1);
    assert!(
        harness
            .storage
            .query_samples(&SampleQuery {
                host_id: agent.host_id().into(),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .is_empty()
    );
}

#[test]
fn alert_rules_fire_and_recover_from_real_ingestion() {
    let harness = Harness::start();
    let mut agent = harness.load_agent("alpha");
    let token = harness.token();
    agent.enroll(&token).unwrap();

    harness
        .storage
        .save_alert_rule(&AlertRule {
            rule_id: "r_high_cpu".into(),
            name: "High CPU".into(),
            enabled: true,
            scope: AlertScope::Host(agent.host_id().into()),
            metric: "cpu.utilization".into(),
            comparison: Comparison::Above,
            threshold: 80.0,
            min_duration_ms: 0,
            hysteresis: 5.0,
            cooldown_ms: 0,
            severity: EventSeverity::Warning,
            description: "integration test".into(),
        })
        .unwrap();

    agent
        .queue_batch(&agent_batch(&agent, "b_high", 1, 95.0, 1_000))
        .unwrap();
    agent.deliver_pending().unwrap();
    let open = harness.storage.open_alerts(Some(agent.host_id())).unwrap();
    assert_eq!(open.len(), 1, "alert must fire from real ingestion");

    agent
        .queue_batch(&agent_batch(&agent, "b_low", 2, 10.0, 2_000))
        .unwrap();
    agent.deliver_pending().unwrap();
    assert!(
        harness
            .storage
            .open_alerts(Some(agent.host_id()))
            .unwrap()
            .is_empty(),
        "alert must recover with hysteresis"
    );
    let history = harness.storage.alert_history(agent.host_id(), 10).unwrap();
    assert_eq!(history.len(), 1);
    assert!(history[0].ended_at_ms.is_some());
}

#[test]
fn collector_config_is_loopback_by_default() {
    let config = CollectorConfig::default();
    assert!(config.listen.starts_with("127.0.0.1:"));
}

#[test]
fn corrupt_spool_batch_is_quarantined_and_later_batches_deliver() {
    let harness = Harness::start();
    let config = harness.agent_config("alpha");
    let spool_directory = config.spool_dir.clone();
    let mut agent = Agent::load(config, Arc::new(AgentCounters::default())).unwrap();
    let token = harness.token();
    agent.enroll(&token).unwrap();

    // The corrupt file is older than the valid batch, so it is encountered
    // first during delivery.
    std::fs::write(spool_directory.join("batch-b_corrupt.json"), b"{broken").unwrap();
    agent
        .queue_batch(&agent_batch(&agent, "b_good", 1, 10.0, 2_000))
        .unwrap();
    let report = agent.deliver_pending().unwrap();
    assert_eq!(report.delivered, 1, "{report:?}");
    assert!(agent.metrics().dropped_batches >= 1);
    let quarantined = std::fs::read_dir(&spool_directory)
        .unwrap()
        .filter_map(Result::ok)
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("corrupt-b_corrupt")
        });
    assert!(
        quarantined,
        "the corrupt file must be retained for inspection"
    );
    assert!(!spool_directory.join("batch-b_corrupt.json").exists());
}

#[test]
fn a_batch_the_collector_will_never_accept_does_not_block_the_queue() {
    let harness = Harness::start();
    let mut agent = harness.load_agent("alpha");
    agent.enroll(&harness.token()).unwrap();
    let now = hardwarescope::fleet::protocol::now_ms();

    let mut invalid = agent_batch(&agent, "b_invalid", 1, 10.0, now);
    invalid.samples[0].metric = "not a metric name".into();
    // Left behind by an identity file that has since been replaced.
    let mut foreign = agent_batch(&agent, "b_foreign", 2, 10.0, now);
    foreign.host_id = "h_00000000000000000000000000000000".into();
    let good = agent_batch(&agent, "b_good", 3, 10.0, now);
    for batch in [&invalid, &foreign, &good] {
        agent.queue_batch(batch).unwrap();
        // Queue order follows the file modification time.
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let report = agent.deliver_pending().unwrap();
    assert_eq!((report.delivered, report.remaining), (1, 0), "{report:?}");
    assert_eq!(agent.metrics().dropped_batches, 2);
    let quarantined = std::fs::read_dir(harness.agent_config("alpha").spool_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("corrupt-"))
        .count();
    assert_eq!(quarantined, 2, "rejected batches are kept for inspection");
}

#[test]
fn a_running_agent_reports_its_inventory_once_per_change() {
    let harness = Harness::start();
    let mut agent = harness.load_agent("alpha");
    agent.enroll(&harness.token()).unwrap();
    let reports = || {
        rusqlite::Connection::open(harness.collector_directory.join("fleet.db"))
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM infrastructure_events WHERE kind = 'inventory_report'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    agent.maybe_heartbeat().unwrap();
    assert_eq!(reports(), 1);
    // The same hardware after an agent restart is not a new event, and a
    // restart or a one-off benchmark poll is not a cloned host.
    let mut restarted = harness.load_agent("alpha");
    restarted.collect_batch();
    restarted.maybe_heartbeat().unwrap();
    harness
        .load_agent("alpha")
        .fetch_pending_benchmark()
        .unwrap();
    assert_eq!(reports(), 1);
    let host = harness.storage.host(agent.host_id()).unwrap().unwrap();
    assert!(!host.identity_conflict);
}

/// Send `count` raw frames, reconnecting as often as the collector requires,
/// and return the last response.
fn flood(
    harness: &Harness,
    count: usize,
    frame: impl Fn(usize) -> ClientFrame,
) -> serde_json::Value {
    let mut last = serde_json::Value::Null;
    let mut stream = None;
    for index in 0..count {
        if index % 64 == 0 {
            stream = Some(
                transport::connect(
                    &harness.handle.address().to_string(),
                    transport::client_config(&harness.ca).unwrap(),
                    "localhost",
                    std::time::Duration::from_secs(5),
                )
                .unwrap(),
            );
        }
        let stream = stream.as_mut().unwrap();
        let body = serde_json::to_vec(&frame(index)).unwrap();
        hardwarescope::fleet::protocol::write_frame(stream, &body).unwrap();
        let response = hardwarescope::fleet::protocol::read_frame(stream).unwrap();
        last = serde_json::from_slice(&response).unwrap();
    }
    last
}

#[test]
fn forged_requests_cannot_exhaust_a_host_rate_budget() {
    let harness = Harness::start();
    let mut agent = harness.load_agent("alpha");
    let token = harness.token();
    agent.enroll(&token).unwrap();

    let budget = CollectorConfig::default().requests_per_minute as usize;
    let host_id = agent.host_id().to_string();
    let response = flood(&harness, budget + 5, |index| ClientFrame {
        protocol: PROTOCOL_VERSION,
        request_id: format!("r_forged_{index}"),
        sent_at_ms: hardwarescope::fleet::protocol::now_ms(),
        auth: Some(hardwarescope::fleet::protocol::RequestAuth {
            host_id: host_id.clone(),
            key_generation: 1,
            nonce: format!("{index:032x}"),
            body_sha256: "0".repeat(64),
            mac: "0".repeat(64),
        }),
        message: ClientMessage::Telemetry(agent_batch(&agent, "b_forged", 1, 1.0, 1_000)),
    });
    assert_eq!(response["status"], "error");
    assert_eq!(response["code"], "unauthorized", "{response}");

    agent
        .queue_batch(&agent_batch(&agent, "b_real", 1, 42.0, 1_000))
        .unwrap();
    let report = agent.deliver_pending().unwrap();
    assert_eq!(report.delivered, 1, "{report:?}");
}

#[test]
fn enrolling_again_replaces_the_host_key() {
    let harness = Harness::start();
    let mut old = harness.load_agent("alpha");
    let token = harness.token();
    old.enroll(&token).unwrap();

    // The old agent keeps its credential in memory while the host enrolls again.
    let mut new = harness.load_agent("alpha");
    let token = harness.token();
    new.enroll(&token).unwrap();
    let host = harness.storage.host(new.host_id()).unwrap().unwrap();
    assert_eq!(host.key_generation, 2);

    assert!(old.maybe_heartbeat().is_err(), "the replaced key must fail");
    new.maybe_heartbeat().unwrap();
}

#[test]
fn enrollment_attempts_are_limited_per_address_across_connections() {
    let harness = Harness::start();
    let agent = harness.load_agent("alpha");
    let budget = CollectorConfig::default().requests_per_minute as usize;
    let response = flood(&harness, budget + 1, |index| ClientFrame {
        protocol: PROTOCOL_VERSION,
        request_id: format!("r_enroll_{index}"),
        sent_at_ms: hardwarescope::fleet::protocol::now_ms(),
        auth: None,
        message: ClientMessage::Enroll(hardwarescope::fleet::protocol::EnrollRequest {
            token: format!("guess-{index}"),
            host_id: agent.host_id().into(),
            host: agent.registration(),
        }),
    });
    assert_eq!(response["code"], "rate_limited", "{response}");
    assert_eq!(harness.handle.metrics().rate_limited, 1);
}

#[test]
fn a_running_collector_applies_retention_and_expires_requests() {
    let mut harness = Harness::start();
    let now = hardwarescope::fleet::protocol::now_ms();
    let day = 24 * 60 * 60 * 1000;
    let mut agent = harness.load_agent("alpha");
    let token = harness.token();
    agent.enroll(&token).unwrap();
    for (id, at) in [("b_old", now - 40 * day), ("b_new", now)] {
        harness
            .storage
            .ingest_batch(&agent_batch(&agent, id, 1, 1.0, at), "hash", now)
            .unwrap();
    }
    let job = hardwarescope::fleet::protocol::BenchmarkJob {
        request_id: "req_expired".into(),
        workload: "cpu_integer".into(),
        duration_ms: 1_000,
        threads: 1,
        storage_file_bytes: 0,
        issued_at_ms: now - 2 * day,
        expires_at_ms: now - day,
        nonce: "n_expired".into(),
    };
    harness
        .storage
        .enqueue_benchmark_request(agent.host_id(), &job)
        .unwrap();

    // Maintenance runs when the collector starts.
    harness.restart();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let query = SampleQuery {
        host_id: agent.host_id().into(),
        limit: 10,
        ..Default::default()
    };
    while harness.storage.query_samples(&query).unwrap().len() > 1
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let samples = harness.storage.query_samples(&query).unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].timestamp_ms, now);
    let requests = harness.storage.benchmark_requests(None, 10).unwrap();
    assert_eq!(requests[0].status, "expired");
    assert_eq!(harness.handle.metrics().maintenance_failures, 0);
}
