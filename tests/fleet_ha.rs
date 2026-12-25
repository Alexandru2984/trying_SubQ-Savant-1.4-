//! Active/passive collector high availability on shared storage.
//!
//! Both collector instances run in this test process but use independent
//! SQLite connections and independent lease file descriptors, which matches
//! the cross-process locking semantics of `flock`. Everything stays on
//! loopback with temporary directories.

use std::sync::Arc;
use std::time::Duration;

use hardwarescope::fleet::agent::{Agent, AgentCounters};
use hardwarescope::fleet::collector::{self, LeaseMetadata};
use hardwarescope::fleet::config::{
    AgentConfig, CollectorConfig, CollectorEndpoint, CollectorSelection, DockerConfig, HaSettings,
    RetryPolicy, SystemdConfig, load_or_create_master_key,
};
use hardwarescope::fleet::protocol::{MetricSample, TelemetryBatch};
use hardwarescope::fleet::storage::FleetStorage;
use hardwarescope::model::availability::Availability;
use std::collections::BTreeMap;
use tempfile::TempDir;

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn collector_config(directory: &std::path::Path, port: u16, instance: &str) -> CollectorConfig {
    CollectorConfig {
        listen: format!("127.0.0.1:{port}"),
        data_dir: directory.join("collector"),
        ha: Some(HaSettings {
            lease_path: directory.join("collector.lease"),
            instance_name: instance.into(),
            lease_ttl_ms: 5_000,
            poll_ms: 100,
        }),
        availability_delayed_ms: 100,
        availability_offline_ms: 300,
        ..CollectorConfig::default()
    }
}

fn agent_config(
    directory: &std::path::Path,
    address: String,
    ca: std::path::PathBuf,
) -> AgentConfig {
    let base = directory.join("agent");
    AgentConfig {
        collector: CollectorEndpoint {
            address,
            server_name: "localhost".into(),
            ca_certificate: ca,
        },
        identity_file: base.join("identity.json"),
        credential_file: base.join("credential.json"),
        spool_dir: base.join("spool"),
        host_name: Some("ha-agent".into()),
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

fn batch(agent: &Agent, id: &str, sequence: u64, timestamp: u64) -> TelemetryBatch {
    TelemetryBatch {
        batch_id: id.into(),
        host_id: agent.host_id().into(),
        agent_instance_id: agent.instance_id().into(),
        session_id: agent.session_id().into(),
        boot_id: agent.boot_id().into(),
        sequence,
        collected_at_ms: timestamp,
        samples: vec![MetricSample {
            metric: "cpu.utilization".into(),
            device: None,
            labels: BTreeMap::new(),
            unit: "percent".into(),
            value: Some(10.0 + sequence as f64),
            availability: Availability::Available,
            source: "ha-test".into(),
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

#[test]
fn standby_takes_over_and_continues_serving_from_shared_storage() {
    let directory = TempDir::new().unwrap();
    let port = free_port();
    let database = directory.path().join("collector").join("fleet.db");
    let storage_a = Arc::new(FleetStorage::open(&database).unwrap());
    let storage_b = Arc::new(FleetStorage::open(&database).unwrap());

    let config_a = collector_config(directory.path(), port, "a");
    let config_b = collector_config(directory.path(), port, "b");
    let master = load_or_create_master_key(&config_a.master_key_path()).unwrap();

    let mut leader = collector::start_ha(
        config_a.clone(),
        Arc::clone(&storage_a),
        master,
        config_a.ha.clone().unwrap(),
    )
    .unwrap();
    assert!(
        leader.wait_for_leader(Duration::from_secs(10)),
        "first instance must become leader: {:?}",
        leader.status()
    );
    let address = leader.status().address.unwrap();
    assert_eq!(address.port(), port);

    // Enroll and deliver through the leader. Samples are recent because the
    // new leader applies retention when it takes over.
    let now = hardwarescope::fleet::protocol::now_ms();
    let token = collector::create_enrollment_token(&storage_a, "ha", 600_000, now).unwrap();
    let mut agent = Agent::load(
        agent_config(
            directory.path(),
            format!("127.0.0.1:{port}"),
            config_a.pki_paths().ca_certificate,
        ),
        Arc::new(AgentCounters::default()),
    )
    .unwrap();
    agent.enroll(&token).unwrap();
    agent.queue_batch(&batch(&agent, "b_ha_1", 1, now)).unwrap();
    assert_eq!(agent.deliver_pending().unwrap().delivered, 1);

    // Expired-looking metadata must never force a takeover while the leader
    // still holds the kernel lock.
    let lease_path = config_a.ha.as_ref().unwrap().lease_path.clone();
    let expired = LeaseMetadata {
        instance_name: "a".into(),
        acquired_at_ms: 0,
        expires_at_ms: 0,
        pid: 0,
    };
    std::fs::write(&lease_path, serde_json::to_vec(&expired).unwrap()).unwrap();

    let mut standby = collector::start_ha(
        config_b,
        Arc::clone(&storage_b),
        master,
        collector_config(directory.path(), port, "b").ha.unwrap(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(1_000));
    let status = standby.status();
    assert!(!status.leader, "standby must not take over: {status:?}");
    assert_eq!(status.leader_instance.as_deref(), Some("a"));
    assert!(status.address.is_none());

    // Failover: the leader exits and the kernel releases its lease.
    leader.shutdown();
    assert!(
        standby.wait_for_leader(Duration::from_secs(10)),
        "standby must acquire leadership: {:?}",
        standby.status()
    );
    let address = standby.status().address.unwrap();
    assert_eq!(address.port(), port);
    let metadata: LeaseMetadata =
        serde_json::from_slice(&std::fs::read(&lease_path).unwrap()).unwrap();
    assert_eq!(metadata.instance_name, "b");

    // The same agent (same identity) reconnects to the new leader and its
    // telemetry lands in the shared database.
    let mut agent = Agent::load(
        agent_config(
            directory.path(),
            format!("127.0.0.1:{port}"),
            config_a.pki_paths().ca_certificate,
        ),
        Arc::new(AgentCounters::default()),
    )
    .unwrap();
    agent
        .queue_batch(&batch(&agent, "b_ha_2", 2, now + 1_000))
        .unwrap();
    let report = agent.deliver_pending().unwrap();
    assert_eq!(report.delivered, 1, "{report:?}");
    let samples = storage_b
        .query_samples(&hardwarescope::fleet::storage::SampleQuery {
            host_id: agent.host_id().into(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(samples.len(), 2, "shared storage must contain both batches");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&lease_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    standby.shutdown();
}

#[test]
fn ha_configuration_is_validated() {
    let config = CollectorConfig {
        ha: Some(HaSettings {
            lease_path: "/tmp/lease".into(),
            instance_name: "collector".into(),
            lease_ttl_ms: 30_000,
            poll_ms: 500,
        }),
        ..CollectorConfig::default()
    };
    config.validate().unwrap();
    let mut bad = config.clone();
    bad.ha.as_mut().unwrap().poll_ms = 60_000;
    assert!(bad.validate().is_err());
    let mut bad = config;
    bad.ha.as_mut().unwrap().instance_name = "bad name".into();
    assert!(bad.validate().is_err());
}
