//! Reproducible local measurement of the fleet dashboard summary cost.
//!
//! This is a simulation on one machine, not multi-machine evidence. The
//! database is populated outside the timed region; only `host_summaries` is
//! measured. A generous bound is asserted so the test is not flaky.

use std::collections::BTreeMap;
use std::time::Instant;

use hardwarescope::fleet::protocol::{HostRegistration, MetricSample, TelemetryBatch};
use hardwarescope::fleet::storage::FleetStorage;
use hardwarescope::model::availability::Availability;
use tempfile::TempDir;

const HOSTS: u64 = 100;
const BATCHES_PER_HOST: u64 = 10;
const SAMPLES_PER_BATCH: u64 = 50;
const RUNS: u32 = 10;

fn host_id(index: u64) -> String {
    format!("h_{index:032x}")
}

fn batch(host: &str, sequence: u64, timestamp: u64) -> TelemetryBatch {
    let samples = (0..SAMPLES_PER_BATCH)
        .map(|metric| MetricSample {
            metric: format!("sim.metric_{metric}"),
            device: None,
            labels: BTreeMap::new(),
            unit: "count".into(),
            value: Some(sequence as f64),
            availability: Availability::Available,
            source: "summary-scale-test".into(),
            timestamp_ms: timestamp,
        })
        .collect();
    TelemetryBatch {
        batch_id: format!("b_{host}_{sequence}"),
        host_id: host.into(),
        agent_instance_id: "i_summary".into(),
        session_id: "s_summary".into(),
        boot_id: "boot-summary".into(),
        sequence,
        collected_at_ms: timestamp,
        samples,
        events: Vec::new(),
        anomalies: Vec::new(),
        collector_health: Vec::new(),
        containers: Vec::new(),
        services: Vec::new(),
        service_checks: Vec::new(),
    }
}

#[test]
fn host_summaries_scale_with_host_count() {
    let directory = TempDir::new().unwrap();
    let storage = FleetStorage::open(&directory.path().join("fleet.db")).unwrap();
    for host in 0..HOSTS {
        let id = host_id(host);
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: format!("sim-{host}"),
                    group: "simulated".into(),
                    ..Default::default()
                },
                &id,
                1,
                1_000,
            )
            .unwrap();
        for sequence in 0..BATCHES_PER_HOST {
            storage
                .ingest_batch(
                    &batch(&id, sequence, 1_000 + sequence * 1_000),
                    "hash",
                    100_000,
                )
                .unwrap();
        }
    }

    // Warm-up run outside the measurement.
    let warm = storage.host_summaries(100_000, 15_000, 60_000).unwrap();
    assert_eq!(warm.len() as u64, HOSTS);

    let started = Instant::now();
    let mut summaries = Vec::new();
    for _ in 0..RUNS {
        summaries = storage.host_summaries(100_000, 15_000, 60_000).unwrap();
    }
    let elapsed = started.elapsed();
    assert_eq!(summaries.len() as u64, HOSTS);
    assert_eq!(summaries[0].samples, BATCHES_PER_HOST * SAMPLES_PER_BATCH);
    assert_eq!(summaries[0].open_alerts, 0);
    println!(
        "hosts={HOSTS} runs={RUNS} per_run_ms={:.2} total_ms={}",
        elapsed.as_secs_f64() * 1000.0 / f64::from(RUNS),
        elapsed.as_millis()
    );
    assert!(elapsed.as_secs() < 20, "summary took {elapsed:?}");
}
