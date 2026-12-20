//! End-to-end CLI workflow for persistent configuration snapshots.

use std::process::Command;

use hardwarescope::configuration::ConfigurationSnapshot;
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

#[test]
fn capture_list_show_and_diff_configuration_snapshots() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let database_arg = database.to_str().unwrap();

    let (ok, stdout, stderr) = run(&[
        "configuration",
        "capture",
        "--database",
        database_arg,
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let captured: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let first_id = captured["id"].as_i64().unwrap();
    assert!(captured["components"].as_u64().unwrap() > 0);
    assert_eq!(captured["digest"].as_str().unwrap().len(), 64);

    let (ok, stdout, stderr) = run(&[
        "configuration",
        "list",
        "--database",
        database_arg,
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let listed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(!listed.as_array().unwrap().is_empty());

    let (ok, stdout, stderr) = run(&[
        "configuration",
        "show",
        &first_id.to_string(),
        "--database",
        database_arg,
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let shown: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(shown["format_version"], 1);

    // Store a changed copy directly through the library and compare it.
    let storage = Storage::open(&database).unwrap();
    let mut changed = storage
        .load_configuration_snapshot(first_id)
        .unwrap()
        .unwrap();
    changed.observed_at_ms += 60_000;
    changed.environment.insert(
        "kernel".to_string(),
        hardwarescope::configuration::Attribute::observed("9.9.9-test", "test"),
    );
    let second_id = storage.save_configuration_snapshot(&changed).unwrap();
    assert_ne!(first_id, second_id);

    let (ok, stdout, stderr) = run(&[
        "configuration",
        "diff",
        &first_id.to_string(),
        &second_id.to_string(),
        "--database",
        database_arg,
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let changes = report["changes"].as_array().unwrap();
    assert!(changes.iter().any(|change| {
        change["category"] == "operating_system_environment"
            && change["attribute"] == "kernel"
            && change["after"]["value"] == "9.9.9-test"
    }));

    let (ok, stdout, _) = run(&[
        "configuration",
        "diff",
        &first_id.to_string(),
        &first_id.to_string(),
        "--database",
        database_arg,
    ]);
    assert!(ok);
    assert!(stdout.contains("no differences"));

    let (ok, _, stderr) = run(&[
        "configuration",
        "show",
        "999999",
        "--database",
        database_arg,
    ]);
    assert!(!ok);
    assert!(stderr.contains("no snapshot"));
}

#[test]
fn capture_round_trips_through_the_persisted_document() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let (ok, _, stderr) = run(&[
        "configuration",
        "capture",
        "--database",
        database.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    let storage = Storage::open(&database).unwrap();
    let latest = storage
        .latest_configuration_snapshot()
        .unwrap()
        .expect("captured snapshot");
    let document = storage
        .load_configuration_snapshot(latest.id)
        .unwrap()
        .expect("payload");
    assert_eq!(
        document.digest().unwrap(),
        latest.digest,
        "persisted digest must match the revalidated document"
    );
    assert_eq!(
        document,
        ConfigurationSnapshot::from_json(&document.canonical_json().unwrap()).unwrap()
    );
}
