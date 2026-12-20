//! FirmwareScope rc.3 shared conformance vectors.
//!
//! Material is copied read-only from FirmwareScope commit `11e605b`
//! (1.0.0-rc.3) into `tests/fixtures/firmwarescope-rc3/`; `provenance.json`
//! records every SHA-256. These tests do not modify the FirmwareScope
//! repository and do not claim its C++ binary ran here.

use std::path::{Path, PathBuf};

use hardwarescope::exchange::canonical_exchange_json;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/firmwarescope-rc3")
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(fixture_dir().join(name)).unwrap()
}

#[test]
fn conformance_provenance_hashes_match() {
    let manifest: serde_json::Value = serde_json::from_slice(&read("provenance.json")).unwrap();
    assert_eq!(manifest["source_commit"], "11e605b");
    let files = manifest["files"].as_object().unwrap();
    assert!(files.len() >= 15);
    for (name, expected) in files {
        let actual = hardwarescope::fleet::crypto::sha256_hex(&read(name));
        assert_eq!(Some(actual.as_str()), expected.as_str(), "{name} changed");
    }
}

#[test]
fn exchange_document_cases_match_the_shared_expectations() {
    let document: serde_json::Value =
        serde_json::from_slice(&read("exchange-document-cases.json")).unwrap();
    let cases = document["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 32);
    let mut failures = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("?");
        let file = case["file"].as_str().unwrap_or("");
        let bytes = if let Some(relative) = file.strip_prefix("../") {
            std::fs::read(fixture_dir().join("baseline").join(relative)).unwrap()
        } else {
            std::fs::read(fixture_dir().join(file)).unwrap()
        };
        let expected_valid = case["expectedValid"].as_bool().unwrap_or(false);
        let expected_digest = case["expectedCanonicalSha256"].as_str().unwrap_or("");
        let expected_codes: Vec<&str> = case["expectedErrorCodes"]
            .as_array()
            .map(|codes| codes.iter().filter_map(|code| code.as_str()).collect())
            .unwrap_or_default();
        let outcome = hardwarescope::exchange::validate_bytes(&bytes);
        let valid = outcome.is_valid();
        if valid != expected_valid {
            failures.push(format!(
                "{id}: valid {valid} != expected {expected_valid} ({:?})",
                outcome.error_codes()
            ));
            continue;
        }
        if let Some(document) = &outcome.document {
            let expected_type = case["documentType"].as_str().unwrap_or("");
            if !expected_type.is_empty()
                && document.envelope.document_type.as_str() != expected_type
            {
                failures.push(format!("{id}: type mismatch"));
            }
            let digest = hardwarescope::exchange::document_digest(&document.raw);
            if !expected_digest.is_empty() && digest != expected_digest {
                failures.push(format!("{id}: digest {digest} != {expected_digest}"));
            }
        }
        for code in expected_codes {
            if !outcome.error_codes().contains(&code) {
                failures.push(format!(
                    "{id}: expected code {code:?}, got {:?}",
                    outcome.error_codes()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} case failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn canonical_json_vectors_match_the_frozen_profile() {
    let document: serde_json::Value =
        serde_json::from_slice(&read("canonical-json-v1-vectors.json")).unwrap();
    let vectors = document["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 80);
    let mut accepted = 0;
    let mut rejected = 0;
    let mut failures = Vec::new();
    for vector in vectors {
        let id = vector["id"].as_str().unwrap_or("?");
        let input = vector["inputJson"].as_str().unwrap_or("");
        let expected_status = vector["expectedStatus"].as_str().unwrap_or("");
        let result = canonical_exchange_json(input.as_bytes());
        match expected_status {
            "accepted" => {
                accepted += 1;
                let expected = vector["expectedCanonical"].as_str().unwrap_or("");
                let expected_digest = vector["expectedCanonicalSha256"].as_str().unwrap_or("");
                match result {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        let digest = hardwarescope::fleet::crypto::sha256_hex(&bytes);
                        if text != expected {
                            failures.push(format!("{id}: canonical {text:?} != {expected:?}"));
                        } else if digest != expected_digest {
                            failures.push(format!("{id}: digest {digest} != {expected_digest}"));
                        }
                    }
                    Err(error) => failures.push(format!("{id}: unexpectedly rejected: {error}")),
                }
            }
            "rejected" => {
                rejected += 1;
                if result.is_ok() {
                    failures.push(format!("{id}: was accepted but must be rejected"));
                }
            }
            other => failures.push(format!("{id}: unknown expected status {other:?}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!((accepted, rejected), (57, 23));
}
