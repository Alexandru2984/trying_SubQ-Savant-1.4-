//! Real process-restart acceptance for HardwareScope's persisted profile
//! state. Each step runs the actual compiled application binary in a separate
//! process against one isolated, marked profile directory.

use std::path::Path;
use std::process::{Command, Output};

const MARKER: &str = ".hardwarescope-acceptance";

fn run(profile: &Path, step: &str, gate: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hardwarescope"));
    command
        .arg("acceptance")
        .arg("--profile")
        .arg(profile)
        .arg("--step")
        .arg(step);
    if gate {
        command.env("HARDWARESCOPE_ACCEPTANCE", "1");
    } else {
        command.env_remove("HARDWARESCOPE_ACCEPTANCE");
    }
    command
        .output()
        .expect("the application binary must be runnable")
}

#[test]
fn process_restart_preserves_persisted_profile_state() {
    let profile = tempfile::tempdir().unwrap();
    std::fs::write(profile.path().join(MARKER), b"marked").unwrap();

    // First process: write settings, a recording and a benchmark result.
    let write = run(profile.path(), "write", true);
    assert!(
        write.status.success(),
        "write process failed: {}",
        String::from_utf8_lossy(&write.stderr)
    );

    // Second, independent process: read the same profile back.
    let read = run(profile.path(), "read", true);
    assert!(
        read.status.success(),
        "read process failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&read.stdout),
        String::from_utf8_lossy(&read.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&read.stdout).unwrap();
    assert_eq!(summary["sessions"], 1);
    assert_eq!(summary["samples"], 2);
    assert_eq!(summary["benchmarks"], 1);
    let checks = summary["checks"].as_array().unwrap();
    assert!(!checks.is_empty());
    for check in checks {
        assert_eq!(check["passed"], true, "failed check: {check}");
    }
}

#[test]
fn acceptance_mode_refuses_unmarked_profiles_and_missing_gate() {
    let profile = tempfile::tempdir().unwrap();

    let no_gate = run(profile.path(), "write", false);
    assert!(
        !no_gate.status.success(),
        "environment gate must be required"
    );

    let unmarked_profile = tempfile::tempdir().unwrap();
    let unmarked = run(unmarked_profile.path(), "read", true);
    assert!(!unmarked.status.success());
    assert!(String::from_utf8_lossy(&unmarked.stderr).contains("not marked"));
}
