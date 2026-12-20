//! Bounded endurance profile for the recording and query path.
//!
//! Ignored by default because it is paced and time-based; run explicitly:
//!
//! ```bash
//! cargo test --locked --release --test endurance -- --ignored --nocapture
//! ```
//!
//! It reports the actual executed duration, cycle count, resident-memory delta
//! and database growth. It is a bounded regression profile, not a claim of
//! multi-day endurance.

use std::time::{Duration, Instant};

use hardwarescope::storage::{SampleRow, SessionStatus, Storage};

fn resident_bytes() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    pages * 4096
}

#[test]
#[ignore = "endurance profile: run explicitly with --ignored --nocapture"]
fn recording_and_query_endurance() {
    const CYCLES: u64 = 1_000;
    const SAMPLES_PER_CYCLE: u64 = 25;
    const PACE: Duration = Duration::from_millis(10);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("endurance.sqlite3");
    let mut storage = Storage::open(&path).unwrap();
    let session = storage.start_session("endurance", 1_000, 1_000).unwrap();
    let rss_before = resident_bytes();
    let started = Instant::now();

    for cycle in 0..CYCLES {
        let rows: Vec<SampleRow> = (0..SAMPLES_PER_CYCLE)
            .map(|sample| SampleRow {
                metric_id: format!("endurance.metric.{}", sample % 5),
                timestamp_ms: cycle * 1_000 + sample,
                value: Some((cycle + sample) as f64),
            })
            .collect();
        storage.insert_samples(session, &rows).unwrap();
        if cycle % 50 == 0 {
            let _ = storage
                .metric_summary_range(
                    session,
                    "endurance.metric.0",
                    0,
                    hardwarescope::storage::MAX_TIMESTAMP_MS,
                )
                .unwrap();
        }
        std::thread::sleep(PACE);
    }
    storage
        .finish_session(session, SessionStatus::Completed, CYCLES * 1_000)
        .unwrap();
    let elapsed = started.elapsed();
    let rss_after = resident_bytes();
    let db_bytes = std::fs::metadata(&path).unwrap().len();
    let samples = storage.sample_count(session).unwrap();
    println!(
        "cycles={CYCLES} samples={samples} elapsed_s={:.1} rss_delta_bytes={} db_bytes={db_bytes}",
        elapsed.as_secs_f64(),
        rss_after.saturating_sub(rss_before)
    );
    assert_eq!(samples, CYCLES * SAMPLES_PER_CYCLE);
    assert!(rss_after.saturating_sub(rss_before) < 128 * 1024 * 1024);
}
