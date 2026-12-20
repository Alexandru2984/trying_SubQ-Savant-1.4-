//! Evidence signature CLI workflows with ephemeral keys.

use std::process::Command;

use hardwarescope::evidence::{BundlePrivacy, EvidenceBundle, EvidencePayload};
use hardwarescope::fleet::benchmark_auth::generate_owner_key;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_hardwarescope");

fn run(arguments: &[&str]) -> (i32, String, String) {
    let output = Command::new(BIN).args(arguments).output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

#[test]
fn signed_bundles_distinguish_integrity_validity_identity_and_trust() {
    let directory = TempDir::new().unwrap();
    let key_path = directory.path().join("evidence.key");
    let public = generate_owner_key(&key_path).unwrap();
    let other_path = directory.path().join("other.key");
    let other_public = generate_owner_key(&other_path).unwrap();

    let bundle = EvidenceBundle::new(
        EvidencePayload::default(),
        1_000,
        "0.10.0",
        BundlePrivacy::default(),
    )
    .unwrap();
    let bundle_path = directory.path().join("bundle.hseb");
    std::fs::write(&bundle_path, bundle.to_bytes().unwrap()).unwrap();

    // Unsigned: content integrity is fine, signature is absent.
    let (code, stdout, _stderr) = run(&[
        "evidence-verify",
        "--file",
        bundle_path.to_str().unwrap(),
        "--trusted-key",
        &public,
        "--json",
    ]);
    assert_eq!(code, 2);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["signature_state"], "absent");
    assert_eq!(value["content_integrity"], "verified");

    let signed_path = directory.path().join("signed.hseb");
    let (code, stdout, stderr) = run(&[
        "evidence-sign",
        "--file",
        bundle_path.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
        "--output",
        signed_path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["signed"], true);

    let (code, stdout, _) = run(&[
        "evidence-verify",
        "--file",
        signed_path.to_str().unwrap(),
        "--trusted-key",
        &public,
        "--json",
    ]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["signature_state"], "valid_trusted");
    assert_eq!(value["content_integrity"], "verified");

    // A cryptographically valid signature from a different key is not trusted.
    let (code, stdout, _) = run(&[
        "evidence-verify",
        "--file",
        signed_path.to_str().unwrap(),
        "--trusted-key",
        &other_public,
        "--json",
    ]);
    assert_eq!(code, 2);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["signature_state"], "valid_untrusted");
}
