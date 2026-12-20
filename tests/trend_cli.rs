//! End-to-end longitudinal trend CLI.

use std::process::Command;

use hardwarescope::configuration::ConfigurationSnapshot;
use hardwarescope::model::snapshot::{Inventory, Snapshot};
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

fn key() -> ProfileKey {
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
fn trend_reports_persistence_markers_and_bounded_points() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let key = key();
    let mut profiles = Vec::new();
    for offset in [0.0, 40.0, 40.0, 40.0] {
        let profile =
            BehavioralProfile::build(key.clone(), &observations(50.0 + offset), profiles.last());
        profiles.push(profile);
    }
    {
        let storage = Storage::open(&database).unwrap();
        for profile in &profiles {
            storage.save_behavioral_profile(profile).unwrap();
        }
        let first =
            ConfigurationSnapshot::from_inventory(&Inventory::default(), &Snapshot::default());
        let mut inventory = Inventory::default();
        inventory.os.name = Some("ChangedOS".into());
        let second = ConfigurationSnapshot::from_inventory(
            &inventory,
            &Snapshot {
                sampled_at_ms: 9_000,
                ..Default::default()
            },
        );
        storage.save_configuration_snapshot(&first).unwrap();
        storage.save_configuration_snapshot(&second).unwrap();
    }

    let (ok, stdout, stderr) = run(&["trend", "--database", database.to_str().unwrap(), "--json"]);
    assert!(ok, "{stderr}");
    let trends: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let trend = trends
        .as_array()
        .unwrap()
        .iter()
        .find(|trend| trend["key"]["metric_id"] == "cpu.temperature")
        .expect("thermal trend");
    assert_eq!(trend["state"], "persistent_change");
    assert_eq!(trend["direction"], "rising");
    assert_eq!(trend["points"].as_array().unwrap().len(), 4);
    assert!(trend["consecutive_shift"].as_u64().unwrap() >= 3);
    let markers = trend["configuration_markers"].as_array().unwrap();
    assert!(!markers.is_empty());
    assert!(
        markers[0]["note"]
            .as_str()
            .unwrap()
            .contains("temporal association")
    );
}

#[test]
fn trend_survives_a_missing_database() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("absent.sqlite3");
    let (ok, stdout, stderr) = run(&["trend", "--database", database.to_str().unwrap(), "--json"]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("no profile database"));
    let trends: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(trends.as_array().unwrap().is_empty());
}
