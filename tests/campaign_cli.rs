//! Campaign metadata CLI workflows against a temporary database.

use std::path::PathBuf;
use std::process::Command;

use hardwarescope::campaign::{
    ActualConfiguration, CampaignPlan, CampaignStep, CampaignStepStatus, Conditions,
    FORMAT_VERSION, IntendedConfiguration, StepSource,
};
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

fn plan() -> CampaignPlan {
    CampaignPlan {
        format_version: FORMAT_VERSION,
        campaign_id: "cmp_cli".into(),
        name: "CLI campaign".into(),
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        description: String::new(),
        steps: vec![
            CampaignStep {
                step_id: "local-1".into(),
                source: StepSource::Local,
                host_id: None,
                request_id: None,
                status: CampaignStepStatus::Completed,
                intended: IntendedConfiguration {
                    workload: "cpu_integer".into(),
                    workload_version: 1,
                    duration_ms: 1_000,
                    threads: 1,
                    warm_up: false,
                    repeats: 1,
                },
                actual: ActualConfiguration {
                    throughput_ops_per_sec: Some(100.0),
                    ..ActualConfiguration::default()
                },
                conditions: Conditions {
                    platform_identity: Some("acme|board".into()),
                    firmware_revision: Some("1.0".into()),
                    ..Conditions::default()
                },
                provenance: "test".into(),
                status_history: Vec::new(),
            },
            CampaignStep {
                step_id: "remote-1".into(),
                source: StepSource::Remote,
                host_id: Some("h_0123456789abcdef0123456789abcdef".into()),
                request_id: Some("req_1".into()),
                status: CampaignStepStatus::PendingAuthorization,
                intended: IntendedConfiguration {
                    workload: "cpu_integer".into(),
                    workload_version: 1,
                    duration_ms: 1_000,
                    threads: 1,
                    warm_up: false,
                    repeats: 1,
                },
                actual: ActualConfiguration::default(),
                conditions: Conditions::default(),
                provenance: "collector_benchmark_request".into(),
                status_history: Vec::new(),
            },
        ],
    }
}

#[test]
fn campaign_import_list_show_compare_delete() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let database_arg = database.to_str().unwrap();
    let file: PathBuf = directory.path().join("campaign.json");
    std::fs::write(&file, serde_json::to_vec_pretty(&plan()).unwrap()).unwrap();

    let (code, stdout, stderr) = run(&[
        "campaign",
        "import",
        "--file",
        file.to_str().unwrap(),
        "--database",
        database_arg,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("cmp_cli"));

    let (code, stdout, _) = run(&["campaign", "list", "--database", database_arg, "--json"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("CLI campaign"));

    let (code, stdout, _) = run(&[
        "campaign",
        "show",
        "--id",
        "cmp_cli",
        "--database",
        database_arg,
        "--json",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("remote-1"));
    assert!(stdout.contains("pending_authorization"));

    let (code, stdout, _) = run(&[
        "campaign",
        "compare",
        "--id",
        "cmp_cli",
        "--database",
        database_arg,
        "--json",
    ]);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"comparable\": false"));

    let (code, _, _) = run(&[
        "campaign",
        "delete",
        "--id",
        "cmp_cli",
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 0);
    let (code, _, _) = run(&[
        "campaign",
        "show",
        "--id",
        "cmp_cli",
        "--database",
        database_arg,
    ]);
    assert_eq!(code, 2);
}

#[test]
fn malformed_campaigns_are_rejected() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("history.sqlite3");
    let file = directory.path().join("bad.json");
    std::fs::write(&file, b"{not json").unwrap();
    let (code, _, stderr) = run(&[
        "campaign",
        "import",
        "--file",
        file.to_str().unwrap(),
        "--database",
        database.to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(!stderr.is_empty());
}
