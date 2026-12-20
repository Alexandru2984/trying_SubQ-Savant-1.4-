//! Remote benchmark requests require a local-owner grant.
//!
//! A real TLS collector and agent run on loopback with temporary databases.
//! The workload is a 200 ms bounded CPU benchmark.

use std::sync::Arc;

use hardwarescope::benchmark::Workload;
use hardwarescope::fleet::agent::{Agent, AgentCounters};
use hardwarescope::fleet::benchmark_auth::{
    BenchmarkGrant, RemoteBenchmarkConfig, append_grant, generate_owner_key, load_signing_key,
};
use hardwarescope::fleet::collector;
use hardwarescope::fleet::config::{
    AgentConfig, CollectorEndpoint, CollectorSelection, DockerConfig, RetryPolicy, SystemdConfig,
};
use hardwarescope::fleet::protocol::{BenchmarkJob, BenchmarkStatus, now_ms};
use hardwarescope::fleet::storage::FleetStorage;
use tempfile::TempDir;

fn agent_config(
    directory: &std::path::Path,
    address: String,
    ca: std::path::PathBuf,
    remote: RemoteBenchmarkConfig,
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
        host_name: Some("benchmark-agent".into()),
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
        remote_benchmark: remote,
    }
}

#[test]
fn benchmark_runs_only_after_local_owner_authorization() {
    let directory = TempDir::new().unwrap();
    let collector_directory = directory.path().join("collector");
    let storage = Arc::new(FleetStorage::open(&collector_directory.join("fleet.db")).unwrap());
    let (mut handle, ca, _master) =
        collector::start_for_test(&collector_directory, Arc::clone(&storage)).unwrap();

    let key_path = directory.path().join("owner.key");
    let public = generate_owner_key(&key_path).unwrap();
    let policy = RemoteBenchmarkConfig {
        enabled: true,
        owner_public_key: Some(public),
        authorization_file: directory.path().join("grants.json"),
        used_grants_file: directory.path().join("used.json"),
        max_duration_ms: 1_000,
        max_threads: 2,
        max_storage_bytes: 0,
        allowed_workloads: vec![Workload::CpuInteger.as_str().into()],
        storage_dir: None,
    };
    let mut agent = Agent::load(
        agent_config(
            directory.path(),
            handle.address().to_string(),
            ca.clone(),
            policy.clone(),
        ),
        Arc::new(AgentCounters::default()),
    )
    .unwrap();
    let token = collector::create_enrollment_token(&storage, "bench", 600_000, now_ms()).unwrap();
    agent.enroll(&token).unwrap();
    assert!(hardwarescope::fleet::identity::valid_host_id(
        agent.host_id()
    ));

    let now = now_ms();
    let job = BenchmarkJob {
        request_id: format!("req_{now}"),
        workload: "cpu_integer".into(),
        duration_ms: 200,
        threads: 1,
        storage_file_bytes: 0,
        issued_at_ms: now,
        expires_at_ms: now + 120_000,
        nonce: format!("n_{now}"),
    };
    storage
        .enqueue_benchmark_request(agent.host_id(), &job)
        .unwrap();

    // The collector delivered the job, but without a grant the agent does
    // not run it and the request stays pending.
    assert_eq!(agent.fetch_pending_benchmark().unwrap(), Some(job.clone()));
    assert!(agent.run_pending_benchmark().unwrap().is_none());
    assert_eq!(
        storage
            .pending_benchmark(agent.host_id(), now_ms())
            .unwrap(),
        Some(job.clone())
    );

    // The local owner signs exactly this request.
    let signing = load_signing_key(&key_path).unwrap();
    append_grant(
        &policy.authorization_file,
        BenchmarkGrant::sign(&job, &signing),
    )
    .unwrap();

    assert_eq!(agent.fetch_pending_benchmark().unwrap(), Some(job.clone()));
    let report = agent.run_pending_benchmark().unwrap().unwrap();
    assert_eq!(report.status, BenchmarkStatus::Completed, "{report:?}");
    assert_eq!(report.host_id, agent.host_id());
    assert!(report.result_json.is_some());
    assert_eq!(
        storage
            .pending_benchmark(agent.host_id(), now_ms())
            .unwrap(),
        None
    );
    let rows = storage
        .benchmark_requests(Some(agent.host_id()), 10)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, "completed");

    // A request above the local duration limit is rejected, not clamped
    // silently into a run.
    let oversized = BenchmarkJob {
        request_id: format!("req_large_{now}"),
        duration_ms: 5_000,
        nonce: format!("n_large_{now}"),
        ..job
    };
    storage
        .enqueue_benchmark_request(agent.host_id(), &oversized)
        .unwrap();
    agent.fetch_pending_benchmark().unwrap();
    let report = agent.run_pending_benchmark().unwrap().unwrap();
    assert_eq!(report.status, BenchmarkStatus::Rejected);
    let rows = storage
        .benchmark_requests(Some(agent.host_id()), 10)
        .unwrap();
    assert!(rows.iter().any(|row| row.status == "rejected"));

    // A benchmark left running by a crashed agent is reported as
    // interrupted on the next start, without any remote process control.
    let running = BenchmarkJob {
        request_id: format!("req_running_{now}"),
        workload: "cpu_integer".into(),
        duration_ms: 200,
        threads: 1,
        storage_file_bytes: 0,
        issued_at_ms: now,
        expires_at_ms: now + 120_000,
        nonce: format!("n_running_{now}"),
    };
    storage
        .enqueue_benchmark_request(agent.host_id(), &running)
        .unwrap();
    assert!(
        storage
            .mark_benchmark_running(&running.request_id, agent.host_id(), now)
            .unwrap()
    );
    let spool = directory.path().join("agent").join("spool");
    hardwarescope::fleet::benchmark_auth::write_in_flight(
        &hardwarescope::fleet::benchmark_auth::in_flight_path(&spool),
        &hardwarescope::fleet::benchmark_auth::InFlightBenchmark {
            request_id: running.request_id.clone(),
            workload: running.workload.clone(),
            started_at_ms: now,
        },
    )
    .unwrap();
    let mut restarted = Agent::load(
        agent_config(directory.path(), handle.address().to_string(), ca, policy),
        Arc::new(AgentCounters::default()),
    )
    .unwrap();
    let report = restarted.report_interrupted_benchmark().unwrap().unwrap();
    assert_eq!(report.status, BenchmarkStatus::Interrupted);
    let rows = storage
        .benchmark_requests(Some(restarted.host_id()), 20)
        .unwrap();
    assert!(
        rows.iter()
            .any(|row| row.request_id == running.request_id && row.status == "interrupted"),
        "{rows:?}"
    );

    handle.shutdown();
}

#[test]
fn a_disabled_agent_never_runs_a_queued_benchmark() {
    let directory = TempDir::new().unwrap();
    let collector_directory = directory.path().join("collector");
    let storage = Arc::new(FleetStorage::open(&collector_directory.join("fleet.db")).unwrap());
    let (mut handle, ca, _master) =
        collector::start_for_test(&collector_directory, Arc::clone(&storage)).unwrap();
    let mut agent = Agent::load(
        agent_config(
            directory.path(),
            handle.address().to_string(),
            ca,
            RemoteBenchmarkConfig::default(),
        ),
        Arc::new(AgentCounters::default()),
    )
    .unwrap();
    let token = collector::create_enrollment_token(&storage, "bench", 600_000, now_ms()).unwrap();
    agent.enroll(&token).unwrap();
    let now = now_ms();
    storage
        .enqueue_benchmark_request(
            agent.host_id(),
            &BenchmarkJob {
                request_id: format!("req_{now}"),
                workload: "cpu_integer".into(),
                duration_ms: 100,
                threads: 1,
                storage_file_bytes: 0,
                issued_at_ms: now,
                expires_at_ms: now + 60_000,
                nonce: format!("n_{now}"),
            },
        )
        .unwrap();
    agent.fetch_pending_benchmark().unwrap();
    assert!(agent.run_pending_benchmark().unwrap().is_none());
    assert!(
        storage
            .pending_benchmark(agent.host_id(), now_ms())
            .unwrap()
            .is_some()
    );
    handle.shutdown();
}
