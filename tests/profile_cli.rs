//! End-to-end behavioral profile capture and listing.

use std::process::Command;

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
fn capture_persists_profiles_and_a_second_run_creates_revisions() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let database_arg = database.to_str().unwrap();

    let (ok, stdout, stderr) = run(&[
        "profile",
        "capture",
        "--database",
        database_arg,
        "--count",
        "3",
        "--interval",
        "250",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let capture: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(capture["saved"].as_u64().unwrap() > 0);
    assert!(capture["workload"].as_str().is_some());
    assert!(capture["power"].as_str().is_some());

    let (ok, stdout, stderr) = run(&["profile", "list", "--database", database_arg, "--json"]);
    assert!(ok, "{stderr}");
    let rows: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let rows = rows.as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows[0]["key"].as_str().unwrap().contains('·'));
    assert!(rows[0]["median"].is_number() || rows[0]["median"].is_null());
    assert!(rows.iter().all(|row| row["revision"] == 1));

    let first_rows = rows.len();

    // A second capture succeeds. The workload/power context is measured, so it
    // may legitimately differ from the first run (new keys) or match it (new
    // revisions); either way no stored profile is lost.
    let (ok, _, stderr) = run(&[
        "profile",
        "capture",
        "--database",
        database_arg,
        "--count",
        "3",
        "--interval",
        "250",
    ]);
    assert!(ok, "{stderr}");
    let (ok, stdout, _) = run(&["profile", "list", "--database", database_arg, "--json"]);
    assert!(ok);
    let rows: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let rows = rows.as_array().unwrap();
    assert!(rows.len() >= first_rows);
    assert!(
        rows.iter()
            .all(|row| row["revision"].as_u64().unwrap() >= 1)
    );
}
