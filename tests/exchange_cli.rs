//! Exchange and firmware CLI workflows against a temporary database.

use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_hardwarescope");

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/firmwarescope")
}

fn run(arguments: &[&str]) -> (i32, String, String) {
    let output = Command::new(BIN).args(arguments).output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

#[test]
fn capabilities_and_validation_have_stable_exit_codes() {
    let (code, stdout, _) = run(&["exchange", "capabilities"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("firmwarescope.hardwarescope.exchange.v1"));
    assert!(stdout.contains("platform_inventory"));

    let valid = fixtures().join("hardware_observation.json");
    let (code, stdout, _) = run(&["exchange", "validate", valid.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"valid\": true"));

    let invalid = fixtures().join("invalid_duplicate_ids.json");
    let (code, _, stderr) = run(&["exchange", "validate", invalid.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(stderr.contains("duplicate_identifier"));
}

#[test]
fn endless_input_is_rejected_instead_of_being_loaded() {
    let directory = TempDir::new().unwrap();
    let output = directory.path().join("converted.json");
    let database = directory.path().join("unused.db");
    for arguments in [
        vec!["exchange", "validate", "/dev/zero"],
        vec![
            "exchange",
            "import",
            "--file",
            "/dev/zero",
            "--database",
            database.to_str().unwrap(),
        ],
        vec![
            "exchange",
            "legacy",
            "--file",
            "/dev/zero",
            "--output",
            output.to_str().unwrap(),
        ],
    ] {
        let (code, _, stderr) = run(&arguments);
        assert_eq!(code, 2, "{arguments:?}: {stderr}");
        assert!(
            stderr.contains("too_large") || stderr.contains("exceeds 16 MiB"),
            "{arguments:?}: {stderr}"
        );
    }
    assert!(!output.exists());
}

#[test]
fn legacy_conversion_writes_a_valid_document() {
    let directory = TempDir::new().unwrap();
    let legacy = fixtures().join("legacy_virtual_observation.json");
    let output = directory.path().join("converted.json");
    let (code, stdout, stderr) = run(&[
        "exchange",
        "legacy",
        "--file",
        legacy.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(output.exists());
    let (code, _, _) = run(&["exchange", "validate", output.to_str().unwrap()]);
    assert_eq!(code, 0);
}

#[test]
fn record_import_history_and_discrepancies_work_on_a_temporary_database() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let database_arg = database.to_str().unwrap();

    let (code, stdout, stderr) = run(&[
        "exchange",
        "record",
        "--source",
        "local",
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(database.exists());

    let (code, stdout, _) = run(&["exchange", "history", "--database", database_arg, "--json"]);
    assert_eq!(code, 0);
    assert!(stdout.trim().starts_with('['));

    let fixture = fixtures().join("hardware_observation.json");
    let (code, stdout, stderr) = run(&[
        "exchange",
        "import",
        "--file",
        fixture.to_str().unwrap(),
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("imported document"));

    let (code, stdout, _) = run(&[
        "exchange",
        "import",
        "--file",
        fixture.to_str().unwrap(),
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("already imported"));

    let (code, stdout, _) = run(&["exchange", "imports", "--database", database_arg, "--json"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("platform_inventory"));

    let (code, _, _) = run(&[
        "exchange",
        "discrepancies",
        "--database",
        database_arg,
        "--json",
    ]);
    assert_eq!(code, 0);
}

#[test]
fn invalid_imports_are_rejected_without_writing() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let invalid = fixtures().join("invalid_broken_reference.json");
    let (code, _, stderr) = run(&[
        "exchange",
        "import",
        "--file",
        invalid.to_str().unwrap(),
        "--database",
        database.to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(stderr.contains("broken_reference"));
}
