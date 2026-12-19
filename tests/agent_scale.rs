//! Reproducible measurement of agent collection cost.
//!
//! Runs bounded real collection cycles against this machine and prints CPU
//! time and RSS. It is not a claim about other hardware; only generous sanity
//! bounds are asserted.

use std::sync::Arc;
use std::time::Instant;

use hardwarescope::fleet::agent::{Agent, AgentCounters, process_rss_bytes};
use hardwarescope::fleet::config::{
    AgentConfig, CollectorEndpoint, CollectorSelection, DockerConfig, RetryPolicy, SystemdConfig,
};
use tempfile::TempDir;

fn config(directory: &std::path::Path) -> AgentConfig {
    AgentConfig {
        collector: CollectorEndpoint {
            address: "127.0.0.1:1".into(),
            server_name: "localhost".into(),
            ca_certificate: directory.join("ca.pem"),
        },
        identity_file: directory.join("identity.json"),
        credential_file: directory.join("credential.json"),
        spool_dir: directory.join("spool"),
        host_name: Some("scale-agent".into()),
        host_description: None,
        host_group: "simulated".into(),
        host_environment: "test".into(),
        host_role: "server".into(),
        host_tags: Vec::new(),
        interval_ms: 1_000,
        batch_max_samples: 512,
        spool_max_batches: 64,
        spool_max_bytes: 8 * 1024 * 1024,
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
fn agent_collection_cost_is_bounded() {
    const CYCLES: usize = 20;
    let directory = TempDir::new().unwrap();
    let mut agent =
        Agent::load(config(directory.path()), Arc::new(AgentCounters::default())).unwrap();
    // Warm up once so first-use allocation is not attributed to the loop.
    let _ = agent.collect_batch();
    let rss_before = process_rss_bytes().unwrap_or(0);
    let started = Instant::now();
    let mut samples = 0usize;
    for _ in 0..CYCLES {
        let batch = agent.collect_batch();
        samples += batch.samples.len();
    }
    let elapsed = started.elapsed();
    let rss_after = process_rss_bytes().unwrap_or(0);
    let per_cycle_ms = elapsed.as_millis() as f64 / CYCLES as f64;
    assert!(samples > 0, "collection must produce samples");
    assert!(per_cycle_ms < 10_000.0, "a cycle took {per_cycle_ms} ms");
    assert!(
        rss_after.saturating_sub(rss_before) < 512 * 1024 * 1024,
        "RSS grew from {rss_before} to {rss_after}"
    );
    println!(
        "cycles={CYCLES} samples_total={samples} samples_per_cycle={} elapsed_ms={} per_cycle_ms={per_cycle_ms:.2} rss_before_bytes={rss_before} rss_after_bytes={rss_after} rss_delta_bytes={}",
        samples / CYCLES,
        elapsed.as_millis(),
        rss_after.saturating_sub(rss_before)
    );
}
