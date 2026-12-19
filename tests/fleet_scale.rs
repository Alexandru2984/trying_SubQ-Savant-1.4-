//! Reproducible local scale check for collector storage.
//!
//! This is a simulation on one machine, not evidence from independently
//! running physical hosts. Numbers are printed for the report and only
//! generous sanity bounds are asserted, so the test is not flaky.

use std::collections::BTreeMap;
use std::time::Instant;

use hardwarescope::fleet::protocol::{HostRegistration, MetricSample, TelemetryBatch};
use hardwarescope::fleet::storage::{FleetStorage, SampleQuery};
use hardwarescope::model::availability::Availability;
use tempfile::TempDir;

fn host_id(index: u64) -> String {
    format!("h_{index:032x}")
}

fn batch(host: &str, sequence: u64, timestamp: u64) -> TelemetryBatch {
    let mut samples = Vec::with_capacity(50);
    for metric in 0..50 {
        samples.push(MetricSample {
            metric: format!("sim.metric_{metric}"),
            device: None,
            labels: BTreeMap::new(),
            unit: "count".into(),
            value: Some(sequence as f64),
            availability: Availability::Available,
            source: "scale-test".into(),
            timestamp_ms: timestamp,
        });
    }
    TelemetryBatch {
        batch_id: format!("b_{host}_{sequence}"),
        host_id: host.into(),
        agent_instance_id: "i_scale".into(),
        session_id: "s_scale".into(),
        boot_id: "boot-scale".into(),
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
fn simulated_fleet_ingestion_stays_bounded() {
    for hosts in [1u64, 10, 50, 100] {
        let directory = TempDir::new().unwrap();
        let storage = FleetStorage::open(&directory.path().join("fleet.db")).unwrap();
        let started = Instant::now();
        let mut batches = 0u64;
        for host in 0..hosts {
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
            for sequence in 0..20u64 {
                storage
                    .ingest_batch(
                        &batch(&id, sequence, 1_000 + sequence * 1_000),
                        "hash",
                        100_000,
                    )
                    .unwrap();
                batches += 1;
            }
        }
        let ingest = started.elapsed();
        let query_started = Instant::now();
        let summaries = storage.host_summaries(100_000, 15_000, 60_000).unwrap();
        let samples = storage
            .query_samples(&SampleQuery {
                host_id: host_id(0),
                limit: 100_000,
                ..Default::default()
            })
            .unwrap();
        let query = query_started.elapsed();
        assert_eq!(summaries.len() as u64, hosts);
        assert_eq!(samples.len(), 1_000);
        assert!(ingest.as_secs() < 120, "ingestion took {ingest:?}");
        assert!(query.as_millis() < 5_000, "query took {query:?}");
        println!(
            "hosts={hosts} batches={batches} samples={} ingest_ms={} summary_and_query_ms={} db_bytes={}",
            hosts * 1_000,
            ingest.as_millis(),
            query.as_millis(),
            storage.usage_bytes()
        );
    }
}
