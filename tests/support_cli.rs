//! End-to-end support report and backup CLI workflows.

use std::process::Command;

use hardwarescope::config::Settings;
use hardwarescope::storage::{SampleRow, Storage};
use tempfile::TempDir;

const BINARY: &str = env!("CARGO_BIN_EXE_hardwarescope");

fn run(arguments: &[&str], env: &[(&str, &str)]) -> (bool, String, String) {
    let mut command = Command::new(BINARY);
    command.args(arguments);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

fn profile(dir: &TempDir) -> std::path::PathBuf {
    let profile = dir.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    Settings::default()
        .save_to(&profile.join("settings.json"))
        .unwrap();
    let mut storage = Storage::open(&profile.join("hardwarescope.sqlite3")).unwrap();
    let session = storage.start_session("support", 1_000, 1_000).unwrap();
    storage
        .insert_samples(
            session,
            &[SampleRow {
                metric_id: "cpu.usage.total".into(),
                timestamp_ms: 1_000,
                value: Some(12.5),
            }],
        )
        .unwrap();
    storage
        .finish_session(
            session,
            hardwarescope::storage::SessionStatus::Completed,
            2_000,
        )
        .unwrap();
    profile
}

#[test]
fn doctor_json_reports_health_without_paths() {
    let dir = TempDir::new().unwrap();
    let profile = profile(&dir);
    let (ok, stdout, stderr) = run(
        &["doctor", "--json", "--profile", profile.to_str().unwrap()],
        &[],
    );
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["settings"]["status"], "valid");
    assert_eq!(report["database"]["integrity"], "ok");
    assert_eq!(report["database"]["sessions"], 1);
    assert!(report["collectors"].as_array().unwrap().len() > 5);
    assert!(!stdout.contains(&profile.display().to_string()));
}

#[test]
fn backup_cli_creates_inspects_and_restores() {
    let dir = TempDir::new().unwrap();
    let profile = profile(&dir);
    let backup = dir.path().join("backup");
    let (ok, _, stderr) = run(
        &[
            "backup",
            "create",
            "--profile",
            profile.to_str().unwrap(),
            "--destination",
            backup.to_str().unwrap(),
        ],
        &[],
    );
    assert!(ok, "{stderr}");

    let (ok, stdout, stderr) = run(&["backup", "inspect", backup.to_str().unwrap()], &[]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("integrity"));
    assert!(stdout.contains("hardwarescope.sqlite3"));

    let target = dir.path().join("restored");
    let (ok, stdout, stderr) = run(
        &[
            "backup",
            "restore",
            "--backup",
            backup.to_str().unwrap(),
            "--target",
            target.to_str().unwrap(),
            "--dry-run",
        ],
        &[],
    );
    assert!(ok, "{stderr}");
    assert!(stdout.contains("Dry run"));
    assert!(!target.exists(), "dry run must not write");

    let (ok, _, stderr) = run(
        &[
            "backup",
            "restore",
            "--backup",
            backup.to_str().unwrap(),
            "--target",
            target.to_str().unwrap(),
        ],
        &[],
    );
    assert!(ok, "{stderr}");
    assert!(target.join("hardwarescope.sqlite3").is_file());
    assert!(target.join("settings.json").is_file());
}

#[test]
fn backup_cli_rejects_tampering_and_the_active_profile() {
    let dir = TempDir::new().unwrap();
    let profile = profile(&dir);
    let backup = dir.path().join("backup");
    let (ok, _, stderr) = run(
        &[
            "backup",
            "create",
            "--profile",
            profile.to_str().unwrap(),
            "--destination",
            backup.to_str().unwrap(),
        ],
        &[],
    );
    assert!(ok, "{stderr}");

    // Restoring over the active profile is refused.
    let (ok, _, stderr) = run(
        &[
            "backup",
            "restore",
            "--backup",
            backup.to_str().unwrap(),
            "--target",
            profile.to_str().unwrap(),
        ],
        &[("HARDWARESCOPE_PROFILE_DIR", profile.to_str().unwrap())],
    );
    assert!(!ok);
    assert!(stderr.contains("active profile"));

    // A modified payload fails verification.
    let database = backup.join("hardwarescope.sqlite3");
    let mut bytes = std::fs::read(&database).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&database, bytes).unwrap();
    let (ok, _, stderr) = run(&["backup", "inspect", backup.to_str().unwrap()], &[]);
    assert!(!ok);
    assert!(stderr.contains("integrity") || stderr.contains("failed"));
}
