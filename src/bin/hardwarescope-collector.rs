//! HardwareScope self-hosted collector and administration CLI.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use hardwarescope::fleet::agent::install_stop_handler;
use hardwarescope::fleet::alerts::{AlertRule, AlertScope, Comparison};
use hardwarescope::fleet::collector::{self, create_enrollment_token};
use hardwarescope::fleet::config::{CollectorConfig, load_or_create_master_key};
use hardwarescope::fleet::evidence::{ExportOptions, InfrastructureEvidence};
use hardwarescope::fleet::protocol::{BenchmarkJob, EventSeverity, now_ms};
use hardwarescope::fleet::report;
use hardwarescope::fleet::storage::{FleetStorage, FleetStorageError, SampleQuery};

#[derive(Parser)]
#[command(name = "hardwarescope-collector", version = hardwarescope::VERSION)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a data directory and an example collector configuration.
    Init {
        #[arg(long, default_value = "collector-data")]
        data_dir: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8787")]
        listen: String,
    },
    /// Validate configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Run the collector in the foreground.
    Run {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
    },
    /// Host administration.
    Host {
        #[command(subcommand)]
        command: HostCommand,
    },
    /// Enrollment token administration.
    Enrollment {
        #[command(subcommand)]
        command: EnrollmentCommand,
    },
    /// Health and storage diagnostics.
    Health {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Historical telemetry queries.
    Query {
        #[command(subcommand)]
        command: QueryCommand,
    },
    /// Alert administration.
    Alerts {
        #[command(subcommand)]
        command: AlertsCommand,
    },
    /// Evidence bundle export and verification.
    Evidence {
        #[command(subcommand)]
        command: EvidenceCommand,
    },
    /// Capacity reports.
    Report {
        #[command(subcommand)]
        command: ReportCommand,
    },
    /// Notification delivery diagnostics.
    Notifications {
        #[command(subcommand)]
        command: NotificationsCommand,
    },
    /// Benchmark management API administration.
    Management {
        #[command(subcommand)]
        command: ManagementCommand,
    },
    /// Remote benchmark request administration.
    Benchmarks {
        #[command(subcommand)]
        command: BenchmarksCommand,
    },
}

#[derive(Subcommand)]
enum BenchmarksCommand {
    /// Queue a benchmark request for one host. The agent still requires a
    /// local-owner authorization grant before running it.
    Request {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
        #[arg(long, default_value = "cpu_integer")]
        workload: String,
        #[arg(long, default_value_t = 5_000)]
        duration_ms: u64,
        #[arg(long, default_value_t = 1)]
        threads: u32,
        #[arg(long, default_value_t = 0)]
        storage_file_bytes: u64,
        #[arg(long, default_value_t = 900)]
        ttl_seconds: u64,
    },
    /// List benchmark requests.
    List {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum NotificationsCommand {
    /// Send one test notification through the configured webhook.
    Test {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long, default_value = "HardwareScope test notification")]
        message: String,
    },
    /// Show recorded delivery attempts.
    History {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ManagementCommand {
    /// Create the management bearer-token file if missing (0600).
    Init {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
    },
    /// Show management endpoint configuration and token-file presence.
    Status {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    Validate {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
    },
}

#[derive(Subcommand)]
enum HostCommand {
    List {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Show {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
        #[arg(long)]
        json: bool,
    },
    Revoke {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
    },
    Disable {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
    },
    Enable {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
    },
    Remove {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
        /// Required: removing a host deletes its stored telemetry.
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand)]
enum EnrollmentCommand {
    Create {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long, default_value = "")]
        label: String,
        /// Token lifetime, at most one day. Defaults to
        /// `enrollment_token_ttl_ms` from the configuration, then 15 minutes.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86_400))]
        ttl_seconds: Option<u64>,
    },
}

#[derive(Subcommand)]
enum QueryCommand {
    Samples {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
        #[arg(long)]
        metric: Option<String>,
        #[arg(long, default_value_t = 0)]
        from_ms: u64,
        #[arg(long, default_value_t = 0)]
        to_ms: u64,
        #[arg(long, default_value_t = 500)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    Events {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        host: String,
        #[arg(long, default_value_t = 100)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum AlertsCommand {
    Rules {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    AddRule {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        metric: String,
        #[arg(long, default_value = "above")]
        comparison: String,
        #[arg(long)]
        threshold: f64,
        #[arg(long, default_value = "all")]
        scope: String,
        #[arg(long, default_value = "")]
        scope_value: String,
        #[arg(long, default_value_t = 0)]
        min_duration_ms: u64,
        #[arg(long, default_value_t = 0.0)]
        hysteresis: f64,
        #[arg(long, default_value_t = 0)]
        cooldown_ms: u64,
        #[arg(long, default_value = "warning")]
        severity: String,
    },
    /// Resume evaluating a rule.
    EnableRule {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        rule: String,
    },
    /// Stop evaluating a rule and close its open alerts.
    DisableRule {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        rule: String,
    },
    /// Delete a rule and close its open alerts. Alert history is kept.
    DeleteRule {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        rule: String,
    },
    Open {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Ack {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        id: i64,
    },
    Silence {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long)]
        id: i64,
        #[arg(long)]
        until_ms: u64,
    },
    Maintenance {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long, default_value = "all")]
        scope: String,
        #[arg(long, default_value = "")]
        scope_value: String,
        #[arg(long)]
        from_ms: u64,
        #[arg(long)]
        to_ms: u64,
        #[arg(long, default_value = "")]
        reason: String,
    },
}

#[derive(Subcommand)]
enum EvidenceCommand {
    Export {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long = "host", required = true)]
        hosts: Vec<String>,
        #[arg(long, default_value_t = 0)]
        from_ms: u64,
        #[arg(long, default_value_t = 0)]
        to_ms: u64,
        #[arg(long, default_value_t = 10_000)]
        max_samples: usize,
        #[arg(long)]
        output: PathBuf,
    },
    Verify {
        #[arg(long)]
        input: PathBuf,
    },
}

#[derive(Subcommand)]
enum ReportCommand {
    Capacity {
        #[arg(long, default_value = "collector.json")]
        config: PathBuf,
        #[arg(long, default_value_t = 0)]
        from_ms: u64,
        #[arg(long, default_value_t = 0)]
        to_ms: u64,
        #[arg(long)]
        json: bool,
    },
}

fn main() {
    let arguments = Arguments::parse();
    let code = match run(arguments) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("hardwarescope-collector: {error}");
            1
        }
    };
    std::process::exit(code);
}

fn load_config(path: &Path) -> Result<CollectorConfig, String> {
    CollectorConfig::load(path).map_err(|error| error.to_string())
}

fn open_storage(config: &CollectorConfig) -> Result<FleetStorage, String> {
    FleetStorage::open(&config.database_path()).map_err(|error| error.to_string())
}

fn report_rule_change(
    changed: Result<bool, FleetStorageError>,
    outcome: &str,
) -> Result<(), String> {
    if !changed.map_err(|error| error.to_string())? {
        return Err("alert rule was not found".into());
    }
    println!("{outcome}");
    Ok(())
}

fn range(from_ms: u64, to_ms: u64) -> (u64, u64) {
    let now = now_ms();
    let to = if to_ms == 0 { now } else { to_ms };
    let from = if from_ms == 0 {
        to.saturating_sub(24 * 60 * 60 * 1000)
    } else {
        from_ms
    };
    (from, to)
}

fn run(arguments: Arguments) -> Result<(), String> {
    match arguments.command {
        Command::Init { data_dir, listen } => {
            std::fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
            let config_path = data_dir.join("collector.json");
            if config_path.exists() {
                return Err(format!(
                    "{} already exists; refusing to overwrite",
                    config_path.display()
                ));
            }
            let config = CollectorConfig {
                listen,
                data_dir: data_dir.clone(),
                ..CollectorConfig::default()
            };
            config
                .save(&config_path)
                .map_err(|error| error.to_string())?;
            load_or_create_master_key(&config.master_key_path())
                .map_err(|error| error.to_string())?;
            println!("created {}", config_path.display());
            println!(
                "next: hardwarescope-collector run --config {}",
                config_path.display()
            );
        }
        Command::Config { command } => match command {
            ConfigCommand::Validate { config } => {
                let loaded = load_config(&config)?;
                println!(
                    "configuration OK: listen={} data_dir={} retention_days={} max_connections={}",
                    loaded.listen,
                    loaded.data_dir.display(),
                    loaded.retention_days,
                    loaded.max_connections
                );
            }
        },
        Command::Run { config } => {
            let loaded = load_config(&config)?;
            let storage = Arc::new(open_storage(&loaded)?);
            let master = load_or_create_master_key(&loaded.master_key_path())
                .map_err(|error| error.to_string())?;
            let stop = install_stop_handler();
            if let Some(ha) = loaded.ha.clone() {
                let mut handle = collector::start_ha(loaded, storage, master, ha)
                    .map_err(|error| error.to_string())?;
                println!(
                    "collector HA instance {} started (standby until it holds the lease)",
                    handle.status().instance_name
                );
                let mut reported = false;
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    let status = handle.status();
                    if status.leader != reported {
                        reported = status.leader;
                        match status.address {
                            Some(address) if status.leader => {
                                println!("collector leader, listening on https://{address}")
                            }
                            _ => println!("collector standby"),
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                handle.shutdown();
                println!("collector stopped");
            } else {
                let mut handle =
                    collector::start(loaded, storage, master).map_err(|error| error.to_string())?;
                println!("collector listening on https://{}", handle.address());
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                handle.shutdown();
                println!("collector stopped");
            }
        }
        Command::Host { command } => match command {
            HostCommand::List {
                config,
                search,
                json,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let hosts = storage
                    .hosts(10_000, search.as_deref())
                    .map_err(|error| error.to_string())?;
                if json {
                    let values: Vec<_> = hosts
                        .iter()
                        .map(|host| {
                            serde_json::json!({
                                "host_id": host.host_id, "display_name": host.display_name,
                                "group": host.group, "environment": host.environment,
                                "status": host.status.as_str(), "last_seen_ms": host.last_seen_ms,
                                "agent_version": host.agent_version,
                                "identity_conflict": host.identity_conflict,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&values).unwrap());
                } else {
                    for host in hosts {
                        println!(
                            "{}\t{}\t{}\t{}\tlast_seen={}",
                            host.host_id,
                            host.display_name,
                            host.group,
                            host.status.as_str(),
                            host.last_seen_ms
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "never".into())
                        );
                    }
                }
            }
            HostCommand::Show { config, host, json } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let row = storage
                    .host(&host)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("host {host} was not found"))?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "host_id": row.host_id, "display_name": row.display_name,
                        "description": row.description, "group": row.group,
                        "environment": row.environment, "role": row.role, "tags": row.tags,
                        "os": row.os, "kernel": row.kernel, "architecture": row.architecture,
                        "agent_version": row.agent_version, "capabilities": row.capabilities,
                        "status": row.status.as_str(), "enrolled_at_ms": row.enrolled_at_ms,
                        "last_seen_ms": row.last_seen_ms, "last_telemetry_ms": row.last_telemetry_ms,
                        "identity_conflict": row.identity_conflict,
                    })).unwrap());
                } else {
                    println!("host:          {}", row.host_id);
                    println!("name:          {}", row.display_name);
                    println!("group:         {}", row.group);
                    println!("environment:   {}", row.environment);
                    println!("status:        {}", row.status.as_str());
                    println!("agent version: {}", row.agent_version);
                    println!("last seen:     {:?}", row.last_seen_ms);
                    println!("capabilities:  {}", row.capabilities.join(","));
                }
            }
            HostCommand::Revoke { config, host } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let changed = storage
                    .revoke_host(&host, now_ms())
                    .map_err(|error| error.to_string())?;
                println!("{}", if changed { "revoked" } else { "not changed" });
            }
            HostCommand::Disable { config, host } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let changed = storage
                    .disable_host(&host, true)
                    .map_err(|error| error.to_string())?;
                println!("{}", if changed { "disabled" } else { "not changed" });
            }
            HostCommand::Enable { config, host } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let changed = storage
                    .disable_host(&host, false)
                    .map_err(|error| error.to_string())?;
                println!("{}", if changed { "enabled" } else { "not changed" });
            }
            HostCommand::Remove {
                config,
                host,
                confirm,
            } => {
                if !confirm {
                    return Err("refusing to delete host telemetry without --confirm".into());
                }
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let removed = storage
                    .remove_host(&host)
                    .map_err(|error| error.to_string())?;
                println!("{}", if removed { "removed" } else { "not found" });
            }
        },
        Command::Enrollment { command } => match command {
            EnrollmentCommand::Create {
                config,
                label,
                ttl_seconds,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let ttl_ms = ttl_seconds
                    .map(|seconds| seconds * 1000)
                    .or(loaded.enrollment_token_ttl_ms)
                    .unwrap_or(900_000);
                let token = create_enrollment_token(&storage, &label, ttl_ms, now_ms())
                    .map_err(|error| error.to_string())?;
                println!("{token}");
                eprintln!(
                    "single-use token; it expires in {} seconds and is not stored in plaintext",
                    ttl_ms / 1000
                );
            }
        },
        Command::Health { config, json } => {
            let loaded = load_config(&config)?;
            let storage = open_storage(&loaded)?;
            let report = collector::health_report(
                &storage,
                now_ms(),
                loaded.availability_delayed_ms,
                loaded.availability_offline_ms,
            )
            .map_err(|error| error.to_string())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                    "hosts": report.hosts, "online": report.online,
                    "disconnected": report.disconnected, "revoked": report.revoked,
                    "database_bytes": report.database_bytes, "schema_version": report.schema_version,
                })).unwrap());
            } else {
                println!("hosts:          {}", report.hosts);
                println!("online:         {}", report.online);
                println!("disconnected:   {}", report.disconnected);
                println!("revoked:        {}", report.revoked);
                println!("database bytes: {}", report.database_bytes);
                println!("schema version: {}", report.schema_version);
            }
        }
        Command::Query { command } => {
            match command {
                QueryCommand::Samples {
                    config,
                    host,
                    metric,
                    from_ms,
                    to_ms,
                    limit,
                    json,
                } => {
                    let loaded = load_config(&config)?;
                    let storage = open_storage(&loaded)?;
                    let (from, to) = range(from_ms, to_ms);
                    let samples = storage
                        .query_samples(&SampleQuery {
                            host_id: host,
                            metric,
                            from_ms: Some(from),
                            to_ms: Some(to),
                            limit,
                        })
                        .map_err(|error| error.to_string())?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "from_ms": from, "to_ms": to,
                        "samples": samples.iter().map(|sample| serde_json::json!({
                            "metric": sample.metric, "device": sample.device, "unit": sample.unit,
                            "value": sample.value, "availability": sample.availability,
                            "source": sample.source, "timestamp_ms": sample.timestamp_ms,
                        })).collect::<Vec<_>>(),
                    })).unwrap());
                    } else {
                        for sample in samples {
                            println!(
                                "{}\t{}\t{}\t{:?} {}\t{}",
                                sample.timestamp_ms,
                                sample.metric,
                                sample.device.unwrap_or_else(|| "-".into()),
                                sample.value,
                                sample.unit,
                                sample.availability
                            );
                        }
                    }
                }
                QueryCommand::Events {
                    config,
                    host,
                    limit,
                    json,
                } => {
                    let loaded = load_config(&config)?;
                    let storage = open_storage(&loaded)?;
                    let events = storage
                        .events(&host, None, limit)
                        .map_err(|error| error.to_string())?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&events.iter().map(|event| serde_json::json!({
                        "kind": event.kind, "severity": event.severity,
                        "timestamp_ms": event.timestamp_ms, "message": event.message,
                    })).collect::<Vec<_>>()).unwrap());
                    } else {
                        for event in events {
                            println!(
                                "{}\t{}\t{}\t{}",
                                event.timestamp_ms, event.severity, event.kind, event.message
                            );
                        }
                    }
                }
            }
        }
        Command::Alerts { command } => match command {
            AlertsCommand::Rules { config, json } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let rules = storage
                    .alert_rules(false)
                    .map_err(|error| error.to_string())?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&rules).unwrap());
                } else {
                    for rule in rules {
                        println!(
                            "{}\t{}\t{}\t{}\t{}\t{}",
                            rule.rule_id,
                            rule.name,
                            rule.metric,
                            rule.comparison.as_str(),
                            rule.threshold,
                            if rule.enabled { "enabled" } else { "disabled" }
                        );
                    }
                }
            }
            AlertsCommand::AddRule {
                config,
                name,
                metric,
                comparison,
                threshold,
                scope,
                scope_value,
                min_duration_ms,
                hysteresis,
                cooldown_ms,
                severity,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let comparison = Comparison::parse(&comparison)
                    .ok_or_else(|| "comparison must be above or below".to_string())?;
                let scope = AlertScope::parse(&scope, &scope_value)
                    .ok_or_else(|| "scope must be host, group or all".to_string())?;
                let severity = match severity.as_str() {
                    "info" => EventSeverity::Info,
                    "notice" => EventSeverity::Notice,
                    "warning" => EventSeverity::Warning,
                    "critical" => EventSeverity::Critical,
                    _ => return Err("severity must be info, notice, warning or critical".into()),
                };
                let rule = AlertRule {
                    rule_id: format!("rule_{}", now_ms()),
                    name,
                    enabled: true,
                    scope,
                    metric,
                    comparison,
                    threshold,
                    min_duration_ms,
                    hysteresis,
                    cooldown_ms,
                    severity,
                    description: String::new(),
                };
                rule.validate()?;
                storage
                    .save_alert_rule(&rule)
                    .map_err(|error| error.to_string())?;
                println!("created rule {}", rule.rule_id);
            }
            AlertsCommand::EnableRule { config, rule } => {
                let storage = open_storage(&load_config(&config)?)?;
                report_rule_change(storage.set_alert_rule_enabled(&rule, true), "enabled")?;
            }
            AlertsCommand::DisableRule { config, rule } => {
                let storage = open_storage(&load_config(&config)?)?;
                report_rule_change(storage.set_alert_rule_enabled(&rule, false), "disabled")?;
            }
            AlertsCommand::DeleteRule { config, rule } => {
                let storage = open_storage(&load_config(&config)?)?;
                report_rule_change(storage.delete_alert_rule(&rule), "deleted")?;
            }
            AlertsCommand::Open { config, json } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let alerts = storage
                    .open_alerts(None)
                    .map_err(|error| error.to_string())?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&alerts.iter().map(|alert| serde_json::json!({
                        "id": alert.id, "rule_id": alert.rule_id, "host_id": alert.host_id,
                        "severity": alert.severity, "started_at_ms": alert.started_at_ms,
                        "message": alert.message,
                    })).collect::<Vec<_>>()).unwrap());
                } else {
                    for alert in alerts {
                        println!(
                            "{}\t{}\t{}\t{}\t{}",
                            alert.id,
                            alert.host_id,
                            alert.severity,
                            alert.started_at_ms,
                            alert.message
                        );
                    }
                }
            }
            AlertsCommand::Ack { config, id } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                println!(
                    "{}",
                    if storage
                        .acknowledge_alert(id, now_ms())
                        .map_err(|e| e.to_string())?
                    {
                        "acknowledged"
                    } else {
                        "not found"
                    }
                );
            }
            AlertsCommand::Silence {
                config,
                id,
                until_ms,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                println!(
                    "{}",
                    if storage
                        .silence_alert(id, until_ms)
                        .map_err(|e| e.to_string())?
                    {
                        "silenced"
                    } else {
                        "not found"
                    }
                );
            }
            AlertsCommand::Maintenance {
                config,
                scope,
                scope_value,
                from_ms,
                to_ms,
                reason,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let id = storage
                    .add_maintenance_window(&scope, &scope_value, from_ms, to_ms, &reason)
                    .map_err(|error| error.to_string())?;
                println!("created maintenance window {id}");
            }
        },
        Command::Evidence { command } => match command {
            EvidenceCommand::Export {
                config,
                hosts,
                from_ms,
                to_ms,
                max_samples,
                output,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let (from, to) = range(from_ms, to_ms);
                let bundle = InfrastructureEvidence::export(
                    &storage,
                    &ExportOptions {
                        hosts,
                        from_ms: from,
                        to_ms: to,
                        max_samples_per_host: max_samples,
                    },
                    now_ms(),
                )
                .map_err(|error| error.to_string())?;
                bundle.save(&output).map_err(|error| error.to_string())?;
                bundle.verify().map_err(|error| error.to_string())?;
                println!(
                    "wrote {} ({} host(s), manifest sha256 {})",
                    output.display(),
                    bundle.hosts.len(),
                    bundle.integrity.manifest_sha256
                );
            }
            EvidenceCommand::Verify { input } => {
                let bundle =
                    InfrastructureEvidence::load(&input).map_err(|error| error.to_string())?;
                println!(
                    "integrity OK: {} host(s), manifest sha256 {} (integrity is not authentication)",
                    bundle.hosts.len(),
                    bundle.integrity.manifest_sha256
                );
            }
        },
        Command::Report { command } => match command {
            ReportCommand::Capacity {
                config,
                from_ms,
                to_ms,
                json,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let (from, to) = range(from_ms, to_ms);
                let report = report::build(&storage, from, to, now_ms())
                    .map_err(|error| error.to_string())?;
                if json {
                    println!("{}", report.to_json());
                } else {
                    print!("{}", report.to_text());
                }
            }
        },
        Command::Notifications { command } => match command {
            NotificationsCommand::Test { config, message } => {
                let loaded = load_config(&config)?;
                if !loaded.notifications.enabled {
                    return Err("notifications are disabled in this configuration".into());
                }
                let mut notifier =
                    hardwarescope::fleet::notify::Notifier::new(loaded.notifications);
                let notification = hardwarescope::fleet::notify::Notification {
                    id: format!("test-{}", now_ms()),
                    alert_event_id: 0,
                    host_id: "test".into(),
                    rule_id: "test".into(),
                    state: "test".into(),
                    severity: EventSeverity::Warning,
                    title: "HardwareScope test notification".into(),
                    message,
                    timestamp_ms: now_ms(),
                };
                let outcome = notifier.deliver(&notification);
                println!("{outcome:?}");
                if !matches!(
                    outcome,
                    hardwarescope::fleet::notify::DeliveryOutcome::Delivered { .. }
                ) {
                    return Err(format!(
                        "test notification was not delivered: {}",
                        outcome.status()
                    ));
                }
            }
            NotificationsCommand::History {
                config,
                limit,
                json,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let history = storage
                    .notification_history(limit)
                    .map_err(|error| error.to_string())?;
                if json {
                    let rows: Vec<_> = history
                        .iter()
                        .map(|row| {
                            serde_json::json!({
                                "id": row.id, "alert_event_id": row.alert_event_id,
                                "channel": row.channel, "destination": row.destination,
                                "status": row.status, "attempts": row.attempts,
                                "created_at_ms": row.created_at_ms, "error": row.error,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&rows).unwrap());
                } else {
                    for row in history {
                        println!(
                            "{}\t{}\t{}\t{}\t{}",
                            row.id, row.status, row.channel, row.destination, row.attempts
                        );
                    }
                }
            }
        },
        Command::Management { command } => match command {
            ManagementCommand::Init { config } => {
                let loaded = load_config(&config)?;
                let token_file = loaded
                    .management
                    .token_file
                    .clone()
                    .unwrap_or_else(|| loaded.data_dir.join("management.token"));
                let created = hardwarescope::fleet::management::ensure_token_file(&token_file)
                    .map_err(|error| error.to_string())?;
                println!(
                    "{} {}",
                    if created { "created" } else { "existing" },
                    token_file.display()
                );
                println!("copy this file only to authorized management clients (0600)");
            }
            ManagementCommand::Status { config, json } => {
                let loaded = load_config(&config)?;
                let token_file = loaded.management.token_file.clone();
                let exists = token_file.as_ref().is_some_and(|path| path.exists());
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "enabled": loaded.management.enabled,
                            "listen": loaded.management.listen,
                            "token_file": token_file,
                            "token_file_exists": exists,
                            "requests_per_minute": loaded.management.requests_per_minute,
                        }))
                        .unwrap()
                    );
                } else {
                    println!("enabled:    {}", loaded.management.enabled);
                    println!("listen:     {}", loaded.management.listen);
                    println!("token file: {:?} (exists: {exists})", token_file);
                }
            }
        },
        Command::Benchmarks { command } => match command {
            BenchmarksCommand::Request {
                config,
                host,
                workload,
                duration_ms,
                threads,
                storage_file_bytes,
                ttl_seconds,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let now = now_ms();
                let random = hardwarescope::fleet::crypto::random_bytes(8)
                    .map_err(|error| error.to_string())?;
                let suffix = hardwarescope::fleet::crypto::hex_encode(&random);
                let job = BenchmarkJob {
                    request_id: format!("req_{now}_{suffix}"),
                    workload,
                    duration_ms,
                    threads,
                    storage_file_bytes,
                    issued_at_ms: now,
                    expires_at_ms: now.saturating_add(ttl_seconds.saturating_mul(1000)),
                    nonce: format!("n_{suffix}"),
                };
                job.validate().map_err(|error| error.to_string())?;
                let queued = storage
                    .enqueue_benchmark_request(&host, &job)
                    .map_err(|error| error.to_string())?;
                if !queued {
                    return Err("benchmark request was already queued".into());
                }
                println!("{}", job.request_id);
                eprintln!(
                    "queued for {host}; the agent will run it only after a local-owner grant"
                );
            }
            BenchmarksCommand::List {
                config,
                host,
                limit,
                json,
            } => {
                let loaded = load_config(&config)?;
                let storage = open_storage(&loaded)?;
                let rows = storage
                    .benchmark_requests(host.as_deref(), limit)
                    .map_err(|error| error.to_string())?;
                if json {
                    let values: Vec<_> = rows
                        .iter()
                        .map(|row| {
                            serde_json::json!({
                                "request_id": row.request_id, "host_id": row.host_id,
                                "workload": row.workload, "duration_ms": row.duration_ms,
                                "threads": row.threads, "status": row.status,
                                "issued_at_ms": row.issued_at_ms,
                                "expires_at_ms": row.expires_at_ms,
                                "completed_at_ms": row.completed_at_ms,
                                "error": row.error,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&values).unwrap());
                } else {
                    for row in rows {
                        println!(
                            "{}\t{}\t{}\t{}\t{}\t{}",
                            row.request_id,
                            row.host_id,
                            row.workload,
                            row.status,
                            row.duration_ms,
                            row.error.unwrap_or_default()
                        );
                    }
                }
            }
        },
    }
    Ok(())
}
