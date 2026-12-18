use std::process::Command;

use hardwarescope::evidence::{BundlePrivacy, EvidenceBundle, EvidencePayload};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_hardwarescope")
}

#[test]
fn replay_command_emits_deterministic_json() {
    let output = Command::new(binary())
        .args(["replay", "--scenario", "multiple_incidents", "--json"])
        .output()
        .expect("run replay");
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("valid replay JSON");
    assert_eq!(value["scenario"], "multiple_incidents");
    assert_eq!(value["synthetic"], true);
    assert!(value["frames"].as_u64().unwrap() > 0);
    assert_eq!(value["anomalies"].as_array().unwrap().len(), 2);
}

#[test]
fn evidence_command_validates_a_real_bundle() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("evidence.hseb");
    let bundle = EvidenceBundle::new(
        EvidencePayload::default(),
        1_000,
        "0.7.0",
        BundlePrivacy::default(),
    )
    .unwrap();
    std::fs::write(&path, bundle.to_bytes().unwrap()).unwrap();
    let output = Command::new(binary())
        .args(["evidence", path.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run evidence");
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("valid evidence JSON");
    assert_eq!(value["format"], "hardwarescope.evidence-bundle");
    assert_eq!(value["version"], hardwarescope::evidence::EVIDENCE_VERSION);
    assert_eq!(value["incidents"], 0);
}

#[test]
fn malformed_evidence_is_rejected_with_a_nonzero_exit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bad.hseb");
    std::fs::write(&path, b"not a bundle").unwrap();
    let output = Command::new(binary())
        .args(["evidence", path.to_str().unwrap()])
        .output()
        .expect("run evidence");
    assert!(!output.status.success());
}
