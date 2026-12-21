//! End-to-end evidence-driven diagnostics CLI.

use std::process::Command;

use hardwarescope::profile::{
    BehavioralProfile, PowerContext, ProfileKey, ProfileObservation, WorkloadContext,
};
use hardwarescope::storage::Storage;
use tempfile::TempDir;

const BINARY: &str = env!("CARGO_BIN_EXE_hardwarescope");

fn run(arguments: &[&str]) -> (bool, String, String) {
    let output = Command::new(BINARY).args(arguments).output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

fn thermal_key() -> ProfileKey {
    ProfileKey::new(
        "cpu:package:0",
        "cpu.temperature",
        "celsius",
        WorkloadContext::CpuHeavy,
        PowerContext::Ac,
    )
}

fn observations(base: f64) -> Vec<ProfileObservation> {
    (0..60)
        .map(|index| ProfileObservation::new(index * 1_000, Some(base + (index % 5) as f64)))
        .collect()
}

#[test]
fn evaluate_reports_measured_metrics() {
    let (ok, stdout, stderr) = run(&["evaluate", "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["dataset_version"], 1);
    assert_eq!(report["engine_version"], 1);
    assert_eq!(report["false_positives"], 0);
    assert_eq!(report["false_negatives"], 0);
    assert_eq!(report["precision"], 1.0);
    assert_eq!(report["recall"], 1.0);
    assert!(report["abstentions"].as_u64().unwrap() >= 2);
    assert!(report["mean_detection_latency_ms"].as_u64().unwrap() > 0);
    assert_eq!(
        report["results"].as_array().unwrap().len(),
        report["scenarios"].as_u64().unwrap() as usize
    );
}

#[test]
fn timeline_merges_stored_evidence_into_aligned_entries() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let key = thermal_key();
    let mut profiles = Vec::new();
    for base in [50.0, 50.0, 80.0, 80.0] {
        let profile = BehavioralProfile::build(key.clone(), &observations(base), profiles.last());
        profiles.push(profile);
    }
    {
        let storage = Storage::open(&database).unwrap();
        for profile in &profiles {
            storage.save_behavioral_profile(profile).unwrap();
        }
        storage
            .save_benchmark(1_234, "cpu_integer", "{}", "{\"throughput\":1.0}")
            .unwrap();
    }
    let (ok, stdout, stderr) = run(&[
        "timeline",
        "--database",
        database.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let timeline: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(timeline["alignment"]["clock_discontinuities"], 0);
    let entries = timeline["entries"].as_array().unwrap();
    let has = |kind: &str| entries.iter().any(|entry| entry["kind"] == kind);
    assert!(has("system_event"), "boot event is collected read-only");
    assert!(has("diagnostic_finding"));
    assert!(has("profile_revision"));
    assert!(has("benchmark_marker"));
    let times: Vec<u64> = entries
        .iter()
        .map(|entry| entry["at_ms"].as_u64().unwrap())
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn diagnose_reports_a_thermal_finding_from_stored_profiles() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let key = thermal_key();
    let baseline = BehavioralProfile::build(key.clone(), &observations(50.0), None);
    let current = BehavioralProfile::build(key, &observations(80.0), Some(&baseline));
    {
        let storage = Storage::open(&database).unwrap();
        storage.save_behavioral_profile(&baseline).unwrap();
        storage.save_behavioral_profile(&current).unwrap();
    }

    let (ok, stdout, stderr) = run(&[
        "diagnose",
        "--database",
        database.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let findings = report["findings"].as_array().unwrap();
    let thermal = findings
        .iter()
        .find(|finding| finding["rule_id"] == "thermal.sustained_deviation.v1")
        .expect("thermal finding");
    assert_eq!(thermal["candidate"]["confirmed"], false);
    assert!(thermal["supporting"].as_array().unwrap().len() >= 2);
    assert!(
        thermal["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().contains("not a hardware defect"))
    );
}

#[test]
fn diagnose_abstains_without_comparable_profiles() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("empty.sqlite3");
    {
        let _ = Storage::open(&database).unwrap();
    }
    let (ok, stdout, stderr) = run(&[
        "diagnose",
        "--database",
        database.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let abstentions = report["abstentions"].as_array().unwrap();
    assert!(abstentions.iter().any(|abstention| {
        abstention["rule_id"] == "thermal.sustained_deviation.v1"
            && !abstention["missing"].as_array().unwrap().is_empty()
    }));
}

#[test]
fn diagnose_survives_a_missing_database() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("does-not-exist.sqlite3");
    let (ok, stdout, stderr) = run(&[
        "diagnose",
        "--database",
        database.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("no profile database"));
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["engine_version"], 1);
    assert_eq!(report["evaluated_rules"], 7);
}
