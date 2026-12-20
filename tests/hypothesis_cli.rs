//! Cross-domain hypothesis CLI workflows against a temporary database.

use std::process::Command;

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
fn hypotheses_can_be_authored_linked_and_inspected() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let database_arg = database.to_str().unwrap();

    let (code, stdout, stderr) = run(&[
        "hypothesis",
        "add",
        "--incident",
        "inc_1",
        "--title",
        "Thermal cause",
        "--statement",
        "High temperature may explain the incident.",
        "--link",
        "anomaly:a1:supporting",
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let id = stdout
        .split_whitespace()
        .nth(1)
        .expect("created hypothesis id")
        .to_string();
    assert!(stdout.contains("status=supported"), "{stdout}");

    let (code, stdout, _) = run(&[
        "hypothesis",
        "list",
        "--incident",
        "inc_1",
        "--database",
        database_arg,
        "--json",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("Thermal cause"));
    assert!(stdout.contains("\"relationship\": \"supporting\""));

    let (code, stdout, _) = run(&[
        "hypothesis",
        "link",
        "--id",
        &id,
        "--kind",
        "firmware_observation",
        "--reference",
        "7",
        "--relationship",
        "contradicting",
        "--label",
        "BIOS 1.0",
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("status=inconclusive"), "{stdout}");

    let (code, stdout, _) = run(&[
        "hypothesis",
        "show",
        "--id",
        &id,
        "--database",
        database_arg,
        "--json",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("firmware_observation"));
    assert!(stdout.contains("\"contradicting\""));

    let (code, _, _) = run(&[
        "hypothesis",
        "delete",
        "--id",
        &id,
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0);
    let (code, _, _) = run(&[
        "hypothesis",
        "show",
        "--id",
        &id,
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 2);
}

#[test]
fn malformed_links_are_rejected() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let (code, _, stderr) = run(&[
        "hypothesis",
        "add",
        "--incident",
        "inc_1",
        "--title",
        "bad",
        "--link",
        "not-a-link",
        "--database",
        database.to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(stderr.contains("kind:reference:relationship"));
}
