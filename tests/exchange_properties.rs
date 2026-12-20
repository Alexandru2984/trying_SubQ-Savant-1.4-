//! Property-style robustness tests for the Exchange v1 validator.
//!
//! These are deterministic (no RNG): they walk fixed mutations and sizes so a
//! failure is reproducible. They check that untrusted input can never panic
//! the validator and that canonicalization is idempotent for valid documents.

use std::path::{Path, PathBuf};

use hardwarescope::exchange::{MAX_DEPTH, MAX_STRING, canonical_exchange_json, validate_bytes};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/firmwarescope")
}

const VALID: &[&str] = &[
    "benchmark_metadata.json",
    "evidence_references.json",
    "firmware_identity.json",
    "firmware_revision_observations.json",
    "hardware_observation.json",
    "incident_summary.json",
    "telemetry_window.json",
    "virtual_laboratory_observation.json",
];

fn read(name: &str) -> Vec<u8> {
    std::fs::read(fixture_dir().join(name)).unwrap()
}

#[test]
fn canonicalization_is_idempotent_for_every_valid_fixture() {
    for name in VALID {
        let bytes = read(name);
        let outcome = validate_bytes(&bytes);
        assert!(outcome.is_valid(), "{name}: {:?}", outcome.errors);
        let canonical = canonical_exchange_json(&bytes).unwrap();
        let second = canonical_exchange_json(&canonical).unwrap();
        assert_eq!(
            canonical, second,
            "{name} canonicalization is not idempotent"
        );
        let revalidated = validate_bytes(&canonical);
        assert!(revalidated.is_valid(), "{name} canonical form rejected");
        assert_eq!(
            hardwarescope::exchange::document_digest(&outcome.document.unwrap().raw),
            hardwarescope::exchange::document_digest(&revalidated.document.unwrap().raw),
            "{name} digest changed after canonical round trip"
        );
    }
}

#[test]
fn deterministic_mutations_never_panic_and_diagnostics_are_stable() {
    let replacements = ['0', '"', '}', ',', 'x', '\\', ' '];
    for name in VALID {
        let original = String::from_utf8(read(name)).unwrap();
        let boundaries: Vec<usize> = original.char_indices().map(|(index, _)| index).collect();
        let mut tested = 0usize;
        for (step, position) in boundaries.iter().enumerate() {
            if step % 17 != 0 {
                continue;
            }
            // Replace exactly one full character.
            let end = original[*position..]
                .char_indices()
                .nth(1)
                .map(|(offset, _)| position + offset)
                .unwrap_or(original.len());
            let replacement = replacements[step % replacements.len()];
            let mut mutated = String::with_capacity(original.len());
            mutated.push_str(&original[..*position]);
            mutated.push(replacement);
            mutated.push_str(&original[end..]);
            let first = validate_bytes(mutated.as_bytes());
            let second = validate_bytes(mutated.as_bytes());
            assert_eq!(
                first.error_codes(),
                second.error_codes(),
                "{name} at {position}: nondeterministic diagnostics"
            );
            if first.is_valid() {
                assert!(first.document.is_some());
                assert!(first.errors.is_empty());
            } else {
                assert!(
                    first.document.is_none(),
                    "invalid input was partially imported"
                );
            }
            tested += 1;
        }
        assert!(tested > 20, "{name}: too few mutations tested ({tested})");
    }
}

#[test]
fn resource_bounds_are_enforced_without_panicking() {
    // Deep nesting.
    let mut deep = String::new();
    for _ in 0..=MAX_DEPTH + 2 {
        deep.push('[');
    }
    for _ in 0..=MAX_DEPTH + 2 {
        deep.push(']');
    }
    assert!(!validate_bytes(deep.as_bytes()).is_valid());

    // Oversized string.
    let large = format!("\"{}\"", "x".repeat(MAX_STRING + 1));
    assert!(!validate_bytes(large.as_bytes()).is_valid());

    // Large array (node bound).
    let array = format!("[{}]", vec!["1"; 70_000].join(","));
    assert!(!validate_bytes(array.as_bytes()).is_valid());

    // Empty, whitespace and non-UTF-8 inputs.
    for input in [&b""[..], b"   ", &[0xff, 0xfe, 0x00][..]] {
        let outcome = validate_bytes(input);
        assert!(!outcome.is_valid());
        assert!(!outcome.errors.is_empty());
    }

    // Numeric overflow and underflow are rejected instead of rounded.
    for number in ["1e309", "-1e309", "1e-400"] {
        assert!(
            !validate_bytes(number.as_bytes()).is_valid(),
            "{number} must be rejected"
        );
    }
    // Exactly zero stays valid and canonicalizes to 0.0.
    assert_eq!(canonical_exchange_json(b"0e-400").unwrap(), b"0.0".to_vec());
}

#[test]
fn legacy_mutations_are_rejected_or_converted_deterministically() {
    let legacy = read("legacy_virtual_observation.json");
    let original = String::from_utf8(legacy.clone()).unwrap();
    for needle in [
        "\"exportedAt\"",
        "\"provenance\"",
        "\"generatedBy\"",
        "\"experimentId\"",
    ] {
        if let Some(position) = original.find(needle) {
            // Remove the key and its immediate value by replacing the key text
            // with a harmless unknown key; the required field is then absent.
            let mut mutated = original.clone();
            mutated.replace_range(position..position + needle.len(), "\"unknownField\"");
            let converted = hardwarescope::exchange::convert_legacy_bytes(mutated.as_bytes());
            assert!(
                converted.is_err(),
                "{needle} removal must be rejected, not defaulted"
            );
        }
    }
    // The unmodified document converts deterministically.
    let first = hardwarescope::exchange::convert_legacy_bytes(&legacy).unwrap();
    let second = hardwarescope::exchange::convert_legacy_bytes(&legacy).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first.original_sha256,
        hardwarescope::fleet::crypto::sha256_hex(&legacy)
    );
}
