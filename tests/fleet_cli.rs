//! CLI workflows for the headless agent and collector.

use std::process::Command;

use tempfile::TempDir;

fn run(binary: &str, arguments: &[&str]) -> (bool, String, String) {
    let output = Command::new(binary).args(arguments).output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

const AGENT: &str = env!("CARGO_BIN_EXE_hardwarescope-agent");
const COLLECTOR: &str = env!("CARGO_BIN_EXE_hardwarescope-collector");

#[test]
fn collector_cli_initializes_validates_and_administers() {
    let directory = TempDir::new().unwrap();
    let data = directory.path().join("collector");
    let (ok, stdout, stderr) = run(COLLECTOR, &["init", "--data-dir", data.to_str().unwrap()]);
    assert!(ok, "{stdout}\n{stderr}");
    let config = data.join("collector.json");
    assert!(config.exists());

    let (ok, stdout, _) = run(
        COLLECTOR,
        &["config", "validate", "--config", config.to_str().unwrap()],
    );
    assert!(ok);
    assert!(stdout.contains("configuration OK"));

    let (ok, stdout, _) = run(
        COLLECTOR,
        &[
            "enrollment",
            "create",
            "--config",
            config.to_str().unwrap(),
            "--ttl-seconds",
            "60",
        ],
    );
    assert!(ok);
    assert!(stdout.trim().starts_with("hs_enroll_"));

    // Without an explicit lifetime the configured one is used.
    let mut settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    settings["enrollment_token_ttl_ms"] = 120_000.into();
    std::fs::write(&config, settings.to_string()).unwrap();
    let create = ["enrollment", "create", "--config", config.to_str().unwrap()];
    let (ok, _, stderr) = run(COLLECTOR, &create);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("expires in 120 seconds"), "{stderr}");

    let (ok, stdout, _) = run(
        COLLECTOR,
        &[
            "host",
            "list",
            "--config",
            config.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(ok);
    assert_eq!(stdout.trim(), "[]");

    let (ok, stdout, _) = run(
        COLLECTOR,
        &["health", "--config", config.to_str().unwrap(), "--json"],
    );
    assert!(ok);
    assert!(stdout.contains("\"hosts\": 0"));

    let (ok, _, _) = run(
        COLLECTOR,
        &[
            "alerts",
            "add-rule",
            "--config",
            config.to_str().unwrap(),
            "--name",
            "CPU",
            "--metric",
            "cpu.utilization",
            "--threshold",
            "90",
        ],
    );
    assert!(ok);
    let (ok, stdout, _) = run(
        COLLECTOR,
        &["alerts", "rules", "--config", config.to_str().unwrap()],
    );
    assert!(ok);
    assert!(stdout.contains("cpu.utilization"));
    let rule = stdout.split('\t').next().unwrap().trim().to_string();
    let config_path = config.to_str().unwrap();
    for (action, listed) in [("disable-rule", "disabled"), ("enable-rule", "enabled")] {
        let arguments = ["alerts", action, "--config", config_path, "--rule", &rule];
        let (ok, _, stderr) = run(COLLECTOR, &arguments);
        assert!(ok, "{stderr}");
        let (_, stdout, _) = run(COLLECTOR, &["alerts", "rules", "--config", config_path]);
        assert!(stdout.trim().ends_with(listed), "{stdout}");
    }
    let delete = [
        "alerts",
        "delete-rule",
        "--config",
        config_path,
        "--rule",
        &rule,
    ];
    assert!(run(COLLECTOR, &delete).0);
    assert!(!run(COLLECTOR, &delete).0, "the rule is already gone");

    let (ok, _, _) = run(
        COLLECTOR,
        &[
            "host",
            "remove",
            "--config",
            config.to_str().unwrap(),
            "--host",
            "h_00000000000000000000000000000000",
        ],
    );
    assert!(!ok, "host removal requires --confirm");
}

#[test]
fn agent_cli_validates_and_reports_local_state() {
    let directory = TempDir::new().unwrap();
    let example = directory.path().join("agent.example.json");
    let (ok, _, _) = run(
        AGENT,
        &["example-config", "--output", example.to_str().unwrap()],
    );
    assert!(ok);
    let text = std::fs::read_to_string(&example).unwrap();
    assert!(!text.contains("host_key"));
    assert!(!text.contains("hs_enroll_"));
    assert!(text.contains("127.0.0.1:8787"));

    let (ok, stdout, _) = run(
        AGENT,
        &["config", "validate", "--config", example.to_str().unwrap()],
    );
    assert!(ok, "{stdout}");

    let (ok, stdout, _) = run(
        AGENT,
        &["capabilities", "--config", example.to_str().unwrap()],
    );
    assert!(ok);
    assert!(stdout.contains("cpu"));
    assert!(stdout.contains("memory"));

    // Point the mutable paths at the temporary directory before touching
    // local state.
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["identity_file"] = serde_json::json!(directory.path().join("identity.json"));
    value["credential_file"] = serde_json::json!(directory.path().join("credential.json"));
    value["spool_dir"] = serde_json::json!(directory.path().join("spool"));
    let local = directory.path().join("agent.json");
    std::fs::write(&local, serde_json::to_vec_pretty(&value).unwrap()).unwrap();

    let (ok, stdout, _) = run(AGENT, &["status", "--config", local.to_str().unwrap()]);
    assert!(ok);
    assert!(stdout.contains("host_id:"));
    assert!(stdout.contains("enrolled:       false"));

    let (ok, stdout, _) = run(
        AGENT,
        &[
            "spool",
            "inspect",
            "--config",
            local.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(ok);
    assert!(stdout.contains("\"batches\":0"));

    // A missing configuration is a clean error with a non-zero exit code.
    let missing = directory.path().join("missing.json");
    let (ok, _, stderr) = run(
        AGENT,
        &["config", "validate", "--config", missing.to_str().unwrap()],
    );
    assert!(!ok);
    assert!(!stderr.is_empty());
}

#[test]
fn version_flags_do_not_require_a_collector() {
    for binary in [AGENT, COLLECTOR] {
        let (ok, stdout, _) = run(binary, &["--version"]);
        assert!(ok);
        assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
    }
}
