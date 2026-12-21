//! Bounded endurance profile for the 1.1.0 intelligence layer.
//!
//! Exercises profile construction, SQLite profile persistence, evidence-driven
//! diagnosis, longitudinal trend derivation and timeline assembly in one paced
//! loop. Ignored by default; run explicitly:
//!
//! ```bash
//! cargo test --locked --release --test intelligence_endurance -- --ignored --nocapture
//! ```
//!
//! It reports the actually executed duration, cycle count, resident-memory
//! delta and database growth. It is a bounded regression profile, not a claim
//! of multi-day endurance.

use std::time::Instant;

use hardwarescope::diagnosis::{self, EvidenceInput};
use hardwarescope::model::snapshot::Snapshot;
use hardwarescope::profile::{
    BehavioralProfile, PowerContext, ProfileKey, ProfileObservation, WorkloadContext,
};
use hardwarescope::storage::Storage;
use hardwarescope::system_events::{self, SystemEvent, SystemEventKind, TimelineInput};
use hardwarescope::trends;

fn resident_bytes() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    pages * 4096
}

fn observations(cycle: u64, base: f64) -> Vec<ProfileObservation> {
    (0..60)
        .map(|index| {
            ProfileObservation::new(
                cycle * 60_000 + index * 1_000,
                Some(base + (index % 5) as f64),
            )
        })
        .collect()
}

#[test]
#[ignore = "endurance profile: run explicitly with --ignored --nocapture"]
fn intelligence_layer_endurance() {
    const CYCLES: u64 = 2_000;
    const PACE: std::time::Duration = std::time::Duration::from_millis(5);
    const RETAINED_REVISIONS: usize = 6;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("intelligence.sqlite3");
    let storage = Storage::open(&path).unwrap();
    let key = ProfileKey::new(
        "cpu:package:0",
        "cpu.temperature",
        "celsius",
        WorkloadContext::CpuHeavy,
        PowerContext::Ac,
    );

    let rss_before = resident_bytes();
    let started = Instant::now();
    let mut profiles: Vec<BehavioralProfile> = Vec::new();
    let mut findings_seen = 0usize;
    for cycle in 0..CYCLES {
        let base = 50.0 + (cycle % 10) as f64;
        let profile =
            BehavioralProfile::build(key.clone(), &observations(cycle, base), profiles.last());
        profiles.push(profile.clone());
        if profiles.len() > RETAINED_REVISIONS {
            profiles.remove(0);
        }
        storage.save_behavioral_profile(&profile).unwrap();

        let snapshot = Snapshot {
            sampled_at_ms: cycle * 60_000 + 59_000,
            memory: hardwarescope::model::snapshot::MemorySample {
                total_bytes: 100,
                used_bytes: Some(40 + (cycle % 50)),
                pressure_some_avg10: Some((cycle % 20) as f64),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = diagnosis::evaluate(&EvidenceInput::new(&snapshot, &profiles));
        findings_seen += report.findings.len();
        let trend = trends::build_trend(&key, &profiles, None);
        let events = [SystemEvent::synthetic(
            SystemEventKind::ThermalEvent,
            cycle * 60_000,
            Some("cpu:package:0"),
            "synthetic thermal observation",
        )];
        let mut input = TimelineInput::new(cycle * 60_000 + 59_000);
        input.events = &events;
        input.findings = &report.findings;
        input.profiles = &profiles;
        let timeline = system_events::build_timeline(&input);
        std::hint::black_box((&trend, &timeline));
        std::thread::sleep(PACE);
    }
    let elapsed = started.elapsed();
    let rss_after = resident_bytes();
    let db_bytes = std::fs::metadata(&path).unwrap().len();
    let revisions = storage.behavioral_profile_keys(10).unwrap().len();
    println!(
        "cycles={CYCLES} retained_revisions={RETAINED_REVISIONS} profile_keys={revisions} \
findings_seen={findings_seen} elapsed_s={:.2} per_cycle_us={} rss_delta_bytes={} db_bytes={db_bytes}",
        elapsed.as_secs_f64(),
        elapsed.as_micros() / CYCLES as u128,
        rss_after.saturating_sub(rss_before)
    );
    assert_eq!(revisions, 1);
    assert!(
        elapsed.as_secs() < 120,
        "intelligence loop took {elapsed:?}"
    );
    assert!(
        rss_after.saturating_sub(rss_before) < 256 * 1024 * 1024,
        "resident memory grew unexpectedly"
    );
    assert!(db_bytes > 0);
}
