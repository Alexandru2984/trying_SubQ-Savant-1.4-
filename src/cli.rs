//! Minimal headless CLI reusing the same collectors as the GUI. It starts no
//! server and performs no network access.

use std::path::Path;
use std::time::Duration;

use clap::{Parser, Subcommand};
use hardwarescope::anomaly::AnomalyConfig;
use hardwarescope::evidence::EvidenceBundle;
use hardwarescope::inventory::{Sampler, SamplingConfig, collect_inventory};
use hardwarescope::metrics::flatten_snapshot;
use hardwarescope::model::snapshot::Inventory;
use hardwarescope::replay::{SyntheticScenario, compare_detection};

#[derive(Debug, Parser)]
#[command(
    name = "hardwarescope",
    version,
    about = "Native Linux hardware monitoring and diagnostics"
)]
pub struct Arguments {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print a sanitized hardware inventory.
    Inventory {
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Take real telemetry samples and print the resulting metrics.
    Snapshot {
        /// Sampling interval in milliseconds.
        #[arg(long, default_value_t = 1000)]
        interval: u64,
        /// Number of samples (the first one establishes counter baselines).
        #[arg(long, default_value_t = 2)]
        count: u32,
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List metric identifiers from a live snapshot.
    Metrics,
    /// Inspect which read-only collector interfaces are available.
    Collectors,
    /// Print a bounded local support report (version, collectors, profile and
    /// database health, known limitations).
    Doctor {
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Profile directory to inspect instead of the active one.
        #[arg(long)]
        profile: Option<std::path::PathBuf>,
        /// Database file to inspect instead of the active profile database.
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Query read-only SMART/NVMe health for one block device, e.g. `nvme0n1`.
    Smart {
        /// Device name or absolute /dev path.
        device: String,
    },
    /// Replay a deterministic synthetic telemetry scenario.
    Replay {
        /// Scenario name (see --help for the accepted values).
        #[arg(long, default_value = "sustained_cpu_overload", value_parser = parse_scenario)]
        scenario: SyntheticScenario,
        /// Compare the default detector with a stricter configuration.
        #[arg(long)]
        compare: bool,
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Validate and summarize a portable evidence bundle.
    Evidence {
        /// Bundle file (.hseb or plain JSON).
        file: std::path::PathBuf,
        /// Output format.
        #[arg(long, value_enum, default_value_t = EvidenceFormat::Text)]
        format: EvidenceFormat,
    },
    /// Sign an evidence bundle manifest digest with an explicit Ed25519 key.
    EvidenceSign {
        #[arg(long)]
        file: std::path::PathBuf,
        /// 0600 file containing a 32-byte hex Ed25519 seed. Must not be the
        /// remote-benchmark owner key.
        #[arg(long)]
        key: std::path::PathBuf,
        #[arg(long)]
        output: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Verify an evidence bundle signature against an explicitly trusted key.
    EvidenceVerify {
        #[arg(long)]
        file: std::path::PathBuf,
        /// Trusted Ed25519 public key as hex.
        #[arg(long)]
        trusted_key: String,
        #[arg(long)]
        json: bool,
    },
    /// Build and inspect behavioral profiles from live read-only observations.
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Show longitudinal behavioral trends from stored profile revisions.
    Trend {
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    /// Show the temporally aligned diagnostic timeline.
    Timeline {
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        /// Inclusive start of the display range, in Unix milliseconds.
        #[arg(long)]
        from: Option<u64>,
        /// Inclusive end of the display range, in Unix milliseconds.
        #[arg(long)]
        to: Option<u64>,
        /// Maximum entries printed in text mode (newest first).
        #[arg(long, default_value_t = 100)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    /// Replay the built-in labelled synthetic scenarios and report measured
    /// diagnostic precision, recall, abstention and detection latency.
    Evaluate {
        #[arg(long)]
        json: bool,
    },
    /// Evaluate evidence-driven diagnostic rules over stored behavioral
    /// profiles and live read-only observations.
    Diagnose {
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Capture, list, show and compare persistent hardware configuration
    /// snapshots.
    Configuration {
        #[command(subcommand)]
        command: ConfigurationCommand,
    },
    /// Inspect, create or restore a local profile backup.
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
    /// FirmwareScope exchange contract v1 workflows.
    Exchange {
        #[command(subcommand)]
        command: ExchangeCommand,
    },
    /// Benchmark campaign metadata.
    Campaign {
        #[command(subcommand)]
        command: CampaignCommand,
    },
    /// Cross-domain investigation hypotheses.
    Hypothesis {
        #[command(subcommand)]
        command: HypothesisCommand,
    },
    /// Narrow, marked acceptance mode used by the restart integration test.
    /// It performs fixed persistence operations only and requires
    /// HARDWARESCOPE_ACCEPTANCE=1 plus a marked profile directory.
    Acceptance {
        #[arg(long)]
        profile: std::path::PathBuf,
        #[arg(long, value_enum)]
        step: AcceptanceStep,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum AcceptanceStep {
    Write,
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum EvidenceFormat {
    Text,
    Json,
    Csv,
    Html,
}

/// Behavioral profile CLI operations.
#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// Sample live telemetry and persist bounded behavioral profiles.
    Capture {
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        /// Number of samples (at least two; ten or more form a usable profile).
        #[arg(long, default_value_t = 5)]
        count: u32,
        /// Sampling interval in milliseconds.
        #[arg(long, default_value_t = 1000)]
        interval: u64,
        #[arg(long)]
        json: bool,
    },
    /// List stored behavioral profile revisions.
    List {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

/// Configuration snapshot CLI operations.
#[derive(Debug, Subcommand)]
pub enum ConfigurationCommand {
    /// Capture the current read-only inventory/snapshot into the local database.
    Capture {
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// List stored configuration snapshots, newest first.
    List {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Show one stored configuration snapshot.
    Show {
        id: i64,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Compare two stored configuration snapshots.
    Diff {
        from: i64,
        to: i64,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

/// Backup CLI operations.
#[derive(Debug, Subcommand)]
pub enum BackupCommand {
    /// Verify a backup directory without writing anything.
    Inspect {
        /// Backup directory created by HardwareScope.
        directory: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Create a backup of a profile directory.
    Create {
        #[arg(long)]
        profile: std::path::PathBuf,
        /// New destination directory; it must not exist.
        #[arg(long)]
        destination: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Restore a backup into a new isolated directory (never the active one).
    Restore {
        #[arg(long)]
        backup: std::path::PathBuf,
        /// New target directory; it must not exist.
        #[arg(long)]
        target: std::path::PathBuf,
        /// Verify only, writing nothing.
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
}

/// Exchange contract CLI operations.
#[derive(Debug, Subcommand)]
pub enum ExchangeCommand {
    /// Export a real read-only hardware observation document.
    Export {
        /// Document kind: `platform`, `telemetry` or `benchmark`.
        #[arg(long, default_value = "platform")]
        kind: String,
        /// Output JSON file.
        #[arg(long)]
        output: std::path::PathBuf,
        /// Sampling interval for telemetry exports, in milliseconds.
        #[arg(long, default_value_t = 1000)]
        interval: u64,
        /// Number of telemetry samples.
        #[arg(long, default_value_t = 3)]
        count: u32,
        /// Telemetry metric filter (repeatable, prefix match). Required when
        /// the selected snapshot exceeds the contract's 128-metric limit.
        #[arg(long = "metric")]
        metrics: Vec<String>,
    },
    /// Validate one exchange document against contract v1.
    Validate {
        /// Document file.
        file: std::path::PathBuf,
        /// Emit structured JSON diagnostics.
        #[arg(long)]
        json: bool,
    },
    /// Convert a legacy virtual observation and validate the result.
    Legacy {
        /// Legacy document file.
        #[arg(long)]
        file: std::path::PathBuf,
        /// Output exchange file.
        #[arg(long)]
        output: std::path::PathBuf,
    },
    /// Print the supported contract capabilities and bounds.
    Capabilities,
    /// Record a real local platform/firmware observation in the local database.
    Record {
        /// Observation source label (`local` selects local physical/virtual).
        #[arg(long, default_value = "local")]
        source: String,
        /// Override the local database path.
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Import a validated exchange document into local metadata storage.
    Import {
        /// Exchange document.
        #[arg(long)]
        file: std::path::PathBuf,
        /// Override the local database path.
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show firmware revision history.
    History {
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Show the neutral local/imported discrepancy matrix.
    Discrepancies {
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// List imported FirmwareScope metadata documents.
    Imports {
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

/// Campaign CLI operations.
#[derive(Debug, Subcommand)]
pub enum CampaignCommand {
    /// List stored campaigns.
    List {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Show one campaign.
    Show {
        #[arg(long)]
        id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Import and validate a campaign JSON file.
    Import {
        #[arg(long)]
        file: std::path::PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Compare steps of one campaign.
    Compare {
        #[arg(long)]
        id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Delete one campaign.
    Delete {
        #[arg(long)]
        id: String,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
}

/// Hypothesis CLI operations.
#[derive(Debug, Subcommand)]
pub enum HypothesisCommand {
    /// List hypotheses.
    List {
        #[arg(long)]
        incident: Option<String>,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Show one hypothesis.
    Show {
        #[arg(long)]
        id: String,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Create an analyst-authored hypothesis.
    Add {
        #[arg(long)]
        incident: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        statement: String,
        #[arg(long, default_value = "analyst")]
        author: String,
        /// Evidence in `kind:reference:relationship` form (repeatable).
        #[arg(long = "link")]
        links: Vec<String>,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Add one evidence link to an existing hypothesis.
    Link {
        #[arg(long)]
        id: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        reference: String,
        #[arg(long, default_value = "contextual")]
        relationship: String,
        #[arg(long, default_value = "")]
        label: String,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
    /// Delete a hypothesis.
    Delete {
        #[arg(long)]
        id: String,
        #[arg(long)]
        database: Option<std::path::PathBuf>,
    },
}

impl Arguments {
    pub fn parse() -> Self {
        <Self as Parser>::parse()
    }
}

fn sanitized_inventory(inventory: &Inventory) -> serde_json::Value {
    serde_json::json!({
        "cpu": {
            "vendor": inventory.cpu.vendor,
            "model": inventory.cpu.model_name,
            "architecture": inventory.cpu.architecture,
            "packages": inventory.cpu.physical_packages,
            "cores": inventory.cpu.physical_cores,
            "logical_processors": inventory.cpu.logical_processors,
        },
        "memory_total_bytes": inventory.total_memory_bytes,
        "gpus": inventory.gpus.iter().map(|gpu| serde_json::json!({
            "id": gpu.id, "name": gpu.name, "vendor": gpu.vendor.as_str(), "driver": gpu.driver,
        })).collect::<Vec<_>>(),
        "disks": inventory.disks.iter().filter(|disk| disk.kind == hardwarescope::model::snapshot::DiskKind::Physical)
            .map(|disk| serde_json::json!({"name": disk.name, "model": disk.model, "size_bytes": disk.size_bytes, "transport": disk.transport}))
            .collect::<Vec<_>>(),
        "network_interfaces": inventory.network.iter().map(|interface| serde_json::json!({
            "name": interface.name, "kind": interface.kind, "virtual": interface.virtual_interface,
        })).collect::<Vec<_>>(),
        "board": inventory.dmi.board_name,
        "bios_vendor": inventory.dmi.bios_vendor,
        "boot_mode": inventory.dmi.boot_mode,
        "os": inventory.os.name,
        "os_version": inventory.os.version,
        "kernel": inventory.os.kernel,
        "session_type": inventory.os.session_type,
        "virtualization": inventory.os.virtualization,
        "container": inventory.os.container,
        "sensor_chips": inventory.sensor_chips,
        "pci_devices": inventory.pci_devices.len(),
        "usb_devices": inventory.usb_devices.len(),
        "storage_controllers": inventory.storage_controllers.len(),
        "memory_devices": inventory.memory_devices.devices.len(),
        "memory_devices_availability": inventory.memory_devices.availability.as_str(),
        "uptime_s": inventory.uptime_s,
    })
}

fn print_inventory(json: bool) {
    let inventory = collect_inventory();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&sanitized_inventory(&inventory))
                .unwrap_or_else(|_| "{}".into())
        );
        return;
    }
    let cpu = &inventory.cpu;
    println!(
        "HardwareScope {} hardware inventory",
        hardwarescope::VERSION
    );
    println!(
        "CPU: {} ({})",
        cpu.model_name.as_deref().unwrap_or("unavailable"),
        cpu.vendor.as_deref().unwrap_or("unavailable")
    );
    println!(
        "Topology: {} packages, {} cores, {} logical processors",
        cpu.physical_packages, cpu.physical_cores, cpu.logical_processors
    );
    println!(
        "Memory: {}",
        hardwarescope::model::Unit::Bytes.format(inventory.total_memory_bytes as f64)
    );
    println!(
        "Graphics: {}",
        if inventory.gpus.is_empty() {
            "none detected".to_string()
        } else {
            inventory
                .gpus
                .iter()
                .map(|gpu| gpu.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    let physical_disks = inventory
        .disks
        .iter()
        .filter(|disk| disk.kind == hardwarescope::model::snapshot::DiskKind::Physical)
        .count();
    println!("Storage: {physical_disks} physical block devices");
    println!("Network: {} interfaces", inventory.network.len());
    println!(
        "Board: {}",
        inventory.dmi.board_name.as_deref().unwrap_or("unavailable")
    );
    println!(
        "Firmware: {} {}",
        inventory
            .dmi
            .bios_vendor
            .as_deref()
            .unwrap_or("unavailable"),
        inventory.dmi.bios_version.as_deref().unwrap_or("")
    );
    println!(
        "Boot mode: {}",
        inventory.dmi.boot_mode.as_deref().unwrap_or("unavailable")
    );
    println!(
        "OS: {} {} (kernel {})",
        inventory.os.name.as_deref().unwrap_or("unavailable"),
        inventory.os.version.as_deref().unwrap_or(""),
        inventory.os.kernel.as_deref().unwrap_or("unavailable")
    );
    println!(
        "Session: {}",
        inventory
            .os
            .session_type
            .as_deref()
            .unwrap_or("unavailable")
    );
    println!(
        "Virtualization: {}",
        inventory
            .os
            .virtualization
            .as_deref()
            .unwrap_or("not detected")
    );
    println!(
        "Container: {}",
        inventory.os.container.as_deref().unwrap_or("not detected")
    );
    println!(
        "Sensor chips: {}",
        if inventory.sensor_chips.is_empty() {
            "none".to_string()
        } else {
            inventory.sensor_chips.join(", ")
        }
    );
    println!("PCI devices: {}", inventory.pci_devices.len());
    println!("USB devices: {}", inventory.usb_devices.len());
    println!(
        "Storage controllers: {}",
        inventory.storage_controllers.len()
    );
    println!(
        "Memory devices: {} ({})",
        inventory.memory_devices.devices.len(),
        inventory.memory_devices.availability
    );
    println!(
        "Uptime: {}",
        hardwarescope::model::Unit::Seconds.format(inventory.uptime_s)
    );
    println!(
        "Note: serial numbers, hostnames, usernames, MAC/IP addresses and personal paths are not collected."
    );
}

fn take_snapshot(interval_ms: u64, count: u32) -> hardwarescope::model::snapshot::Snapshot {
    let config = SamplingConfig::validated(interval_ms, 1, 1);
    let mut sampler = Sampler::new();
    let mut snapshot = sampler.sample(&config);
    for _ in 1..count.max(1) {
        std::thread::sleep(Duration::from_millis(interval_ms.clamp(250, 10_000)));
        snapshot = sampler.sample(&config);
    }
    snapshot
}

fn print_snapshot(interval: u64, count: u32, json: bool) {
    let snapshot = take_snapshot(interval, count);
    let metrics = flatten_snapshot(&snapshot, snapshot.sampled_at_ms);
    if json {
        let rows: Vec<serde_json::Value> = metrics
            .iter()
            .map(|metric| {
                serde_json::json!({
                    "id": metric.id,
                    "label": metric.label,
                    "device": metric.device,
                    "unit": metric.unit.symbol(),
                    "availability": metric.availability.as_str(),
                    "value": metric.value,
                    "source": metric.source,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into())
        );
        return;
    }
    println!("HardwareScope live snapshot ({} metrics)", metrics.len());
    for metric in metrics {
        let value = metric
            .value
            .map(|value| format!("{} {}", value, metric.unit.symbol()))
            .unwrap_or_else(|| metric.availability.as_str().to_string());
        println!("{:<44} {}", metric.id, value);
    }
}

fn print_metrics() {
    let snapshot = take_snapshot(1000, 2);
    let metrics = flatten_snapshot(&snapshot, snapshot.sampled_at_ms);
    println!("Metric categories exposed by the current hardware:");
    let mut categories: Vec<&str> = metrics
        .iter()
        .map(|metric| metric.id.split('.').nth(1).unwrap_or("other"))
        .collect();
    categories.sort_unstable();
    categories.dedup();
    for category in categories {
        println!("  {category}");
    }
    println!("\n{} metric identifiers:", metrics.len());
    for metric in metrics {
        println!("  {}", metric.id);
    }
}

fn interface_available(path: &str) -> bool {
    Path::new(path).exists()
}

fn print_collectors() {
    println!("Read-only collector interfaces:");
    for (path, label) in hardwarescope::doctor::COLLECTOR_INTERFACES {
        println!(
            "  {:<28} {:<32} {}",
            path,
            label,
            if interface_available(path) {
                "available"
            } else {
                "unavailable"
            }
        );
    }
    println!(
        "\nNVML library loading and GPU wake policy are handled by the GUI; this check does not wake a suspended GPU."
    );
}

fn print_doctor(
    json: bool,
    profile: Option<std::path::PathBuf>,
    database: Option<std::path::PathBuf>,
) -> i32 {
    let explicit_profile = profile.is_some();
    let report = match profile {
        Some(profile) => {
            let database = database.unwrap_or_else(|| profile.join("hardwarescope.sqlite3"));
            hardwarescope::doctor::build_report(&profile, &database)
        }
        None => hardwarescope::doctor::build_default_report(database.as_deref()),
    };
    if json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("could not render support report: {error}");
                return 1;
            }
        }
        return 0;
    }

    println!("HardwareScope {} support report", report.app.version);
    println!(
        "  build          desktop={} gpu-compute={} {}/{}",
        report.build.desktop_feature,
        report.build.gpu_compute_feature,
        report.build.os,
        report.build.architecture
    );
    println!(
        "  exchange       contract v{}.{} ({} bytes max)",
        report.app.exchange_contract_version,
        report.app.exchange_contract_minor,
        report.app.exchange_max_bytes
    );
    println!(
        "  settings       {}{}",
        report.settings.status,
        report
            .settings
            .error
            .as_deref()
            .map(|error| format!(" ({error})"))
            .unwrap_or_default()
    );
    if report.database.present {
        println!(
            "  database       {} bytes, schema {}, integrity {}, sessions {}",
            report.database.bytes,
            report
                .database
                .schema_version
                .map(|version| version.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            report.database.integrity,
            report
                .database
                .sessions
                .map(|sessions| sessions.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        );
        if let Some(detail) = &report.database.detail {
            println!("                 {detail}");
        }
    } else {
        println!("  database       not created yet");
    }
    let available = report
        .collectors
        .iter()
        .filter(|entry| entry.available)
        .count();
    println!(
        "  collectors     {}/{} interfaces available",
        available,
        report.collectors.len()
    );
    for entry in report.collectors.iter().filter(|entry| !entry.available) {
        println!(
            "                 unavailable: {} ({})",
            entry.path, entry.purpose
        );
    }
    println!(
        "  profile        {}",
        if explicit_profile {
            "explicit"
        } else {
            "active"
        }
    );
    println!("  known limitations:");
    for limitation in &report.limitations {
        println!("    - {limitation}");
    }
    0
}

fn print_smart(device: &str) -> i32 {
    use hardwarescope::model::Availability;
    let path = if device.starts_with("/dev/") {
        device.to_string()
    } else {
        format!("/dev/{device}")
    };
    let data = hardwarescope::platform::linux::smart::query_smart(&path);
    match serde_json::to_string_pretty(&data) {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("could not render health data: {error}");
            return 1;
        }
    }
    match data.availability {
        Availability::Available => 0,
        Availability::PermissionRestricted => {
            eprintln!("note: this device requires permission HardwareScope does not request");
            2
        }
        _ => 1,
    }
}

fn parse_scenario(value: &str) -> Result<SyntheticScenario, String> {
    SyntheticScenario::ALL
        .into_iter()
        .find(|scenario| scenario.name() == value)
        .ok_or_else(|| {
            format!(
                "unknown scenario {value}; expected one of: {}",
                SyntheticScenario::ALL
                    .iter()
                    .map(|scenario| scenario.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

fn run_replay(scenario: SyntheticScenario, compare: bool, json: bool) -> i32 {
    let session = scenario.replay();
    let analysis = session.rerun_anomalies(&std::collections::HashMap::new());
    let comparison = if compare {
        let mut candidate = std::collections::HashMap::new();
        for series in scenario.series() {
            let config = AnomalyConfig {
                min_duration_ms: 10_000,
                ..AnomalyConfig::default()
            };
            candidate.insert(series.metric_id, config);
        }
        Some(compare_detection(
            &session,
            &std::collections::HashMap::new(),
            &candidate,
        ))
    } else {
        None
    };
    if json {
        let value = serde_json::json!({
            "scenario": scenario.name(),
            "synthetic": true,
            "source": session.source().label(),
            "frames": session.frames().len(),
            "clock_discontinuities": session.clock_discontinuities(),
            "anomalies": analysis.anomalies.iter().map(|event| serde_json::json!({
                "id": event.id,
                "metric": event.metric,
                "at_ms": event.detected_at_ms,
                "method": event.method.label(),
                "score": event.score,
            })).collect::<Vec<_>>(),
            "recoveries": analysis.recoveries.len(),
            "comparison": comparison.as_ref().map(|result| serde_json::json!({
                "common": result.common.len(),
                "only_baseline": result.only_baseline.len(),
                "only_candidate": result.only_candidate.len(),
            })),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        println!("scenario: {} (synthetic)", scenario.name());
        println!("frames: {}", session.frames().len());
        println!("anomalies: {}", analysis.anomalies.len());
        for event in &analysis.anomalies {
            println!(
                "  {} {} score {:.2} at {}",
                event.metric,
                event.method.label(),
                event.score,
                event.detected_at_ms
            );
        }
        if let Some(result) = comparison {
            println!(
                "comparison: common {} · only baseline {} · only candidate {}",
                result.common.len(),
                result.only_baseline.len(),
                result.only_candidate.len()
            );
        }
    }
    0
}

fn run_hypothesis(command: HypothesisCommand) -> i32 {
    use hardwarescope::hypothesis::{
        EvidenceKind, EvidenceLink, Hypothesis, Relationship, count_links, derived_status,
    };
    let database = match &command {
        HypothesisCommand::List { database, .. }
        | HypothesisCommand::Show { database, .. }
        | HypothesisCommand::Add { database, .. }
        | HypothesisCommand::Link { database, .. }
        | HypothesisCommand::Delete { database, .. } => database.clone(),
    };
    let path = database.unwrap_or_else(hardwarescope::config::database_path);
    let mut storage = match hardwarescope::storage::Storage::open(&path) {
        Ok(storage) => storage,
        Err(error) => {
            eprintln!("hypothesis: {error}");
            return 2;
        }
    };
    match command {
        HypothesisCommand::List { incident, json, .. } => {
            let hypotheses = storage
                .hypotheses(incident.as_deref(), 1_000)
                .unwrap_or_default();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&hypotheses).unwrap_or_default()
                );
            } else {
                for hypothesis in hypotheses {
                    let counts = hypothesis.counts();
                    println!(
                        "{}\t{}\t{}\tincident={}\tsupport={} contradict={} context={}",
                        hypothesis.id,
                        hypothesis.status.as_str(),
                        hypothesis.title,
                        hypothesis.incident_id,
                        counts.supporting,
                        counts.contradicting,
                        counts.contextual
                    );
                }
            }
            0
        }
        HypothesisCommand::Show { id, json, .. } => match storage.load_hypothesis(&id) {
            Ok(Some(hypothesis)) => {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&hypothesis).unwrap_or_default()
                    );
                } else {
                    let counts = hypothesis.counts();
                    println!("hypothesis: {}", hypothesis.id);
                    println!("incident:   {}", hypothesis.incident_id);
                    println!("title:      {}", hypothesis.title);
                    println!(
                        "status:     {} (derived {})",
                        hypothesis.status.as_str(),
                        hypothesis.derived_status().as_str()
                    );
                    println!("author:     {}", hypothesis.author);
                    println!("statement:  {}", hypothesis.statement);
                    println!(
                        "evidence:   support={} contradict={} context={}",
                        counts.supporting, counts.contradicting, counts.contextual
                    );
                    for link in &hypothesis.links {
                        println!(
                            "  {}\t{}\t{}\t{}",
                            link.relationship.as_str(),
                            link.kind.as_str(),
                            link.reference,
                            link.label
                        );
                    }
                }
                0
            }
            Ok(None) => {
                eprintln!("hypothesis {id} was not found");
                2
            }
            Err(error) => {
                eprintln!("hypothesis: {error}");
                2
            }
        },
        HypothesisCommand::Add {
            incident,
            title,
            statement,
            author,
            links,
            ..
        } => {
            let mut parsed = Vec::new();
            for text in links {
                match parse_evidence_link(&text) {
                    Ok(link) => parsed.push(link),
                    Err(error) => {
                        eprintln!("hypothesis add: {error}");
                        return 2;
                    }
                }
            }
            let now = hardwarescope::fleet::protocol::now_ms();
            let random = hardwarescope::fleet::crypto::random_bytes(6)
                .map(|bytes| hardwarescope::fleet::crypto::hex_encode(&bytes))
                .unwrap_or_else(|_| "000000000000".into());
            let hypothesis = Hypothesis {
                format_version: hardwarescope::hypothesis::FORMAT_VERSION,
                id: format!("hyp_{now}_{random}"),
                incident_id: incident,
                title,
                statement,
                status: derived_status(&parsed),
                author,
                created_at_ms: now,
                updated_at_ms: now,
                links: parsed,
                notes: String::new(),
            };
            if let Err(error) = storage.save_hypothesis(&hypothesis) {
                eprintln!("hypothesis add: {error}");
                return 2;
            }
            let counts = count_links(&hypothesis.links);
            println!(
                "created {} status={} support={} contradict={} context={}",
                hypothesis.id,
                hypothesis.status.as_str(),
                counts.supporting,
                counts.contradicting,
                counts.contextual
            );
            0
        }
        HypothesisCommand::Link {
            id,
            kind,
            reference,
            relationship,
            label,
            note,
            ..
        } => {
            let Some(kind) = EvidenceKind::parse(&kind) else {
                eprintln!("hypothesis link: unknown evidence kind");
                return 2;
            };
            let Some(relationship) = Relationship::parse(&relationship) else {
                eprintln!(
                    "hypothesis link: relationship must be supporting, contradicting or contextual"
                );
                return 2;
            };
            let mut hypothesis = match storage.load_hypothesis(&id) {
                Ok(Some(hypothesis)) => hypothesis,
                Ok(None) => {
                    eprintln!("hypothesis {id} was not found");
                    return 2;
                }
                Err(error) => {
                    eprintln!("hypothesis: {error}");
                    return 2;
                }
            };
            let link = EvidenceLink {
                kind,
                reference,
                relationship,
                at_ms: None,
                label,
                note,
            };
            let now = hardwarescope::fleet::protocol::now_ms();
            if let Err(error) = hypothesis.add_link(link, now) {
                eprintln!("hypothesis link: {error}");
                return 2;
            }
            if let Err(error) = storage.save_hypothesis(&hypothesis) {
                eprintln!("hypothesis link: {error}");
                return 2;
            }
            println!(
                "updated {} status={}",
                hypothesis.id,
                hypothesis.status.as_str()
            );
            0
        }
        HypothesisCommand::Delete { id, .. } => match storage.delete_hypothesis(&id) {
            Ok(true) => {
                println!("deleted {id}");
                0
            }
            Ok(false) => {
                eprintln!("hypothesis {id} was not found");
                2
            }
            Err(error) => {
                eprintln!("hypothesis: {error}");
                2
            }
        },
    }
}

fn parse_evidence_link(text: &str) -> Result<hardwarescope::hypothesis::EvidenceLink, String> {
    use hardwarescope::hypothesis::{EvidenceKind, EvidenceLink, Relationship};
    let (left, relationship) = text
        .rsplit_once(':')
        .ok_or_else(|| format!("{text:?} is not kind:reference:relationship"))?;
    let (kind, reference) = left
        .split_once(':')
        .ok_or_else(|| format!("{text:?} is not kind:reference:relationship"))?;
    let kind =
        EvidenceKind::parse(kind).ok_or_else(|| format!("unknown evidence kind {kind:?}"))?;
    let relationship = Relationship::parse(relationship)
        .ok_or_else(|| format!("unknown relationship {relationship:?}"))?;
    if reference.is_empty() || reference.len() > 256 {
        return Err("evidence reference must be 1..=256 characters".into());
    }
    Ok(EvidenceLink {
        kind,
        reference: reference.into(),
        relationship,
        at_ms: None,
        label: String::new(),
        note: String::new(),
    })
}

fn run_campaign(command: CampaignCommand) -> i32 {
    use hardwarescope::campaign::{CampaignPlan, compare_campaign};
    let database = match &command {
        CampaignCommand::List { database, .. }
        | CampaignCommand::Show { database, .. }
        | CampaignCommand::Import { database, .. }
        | CampaignCommand::Compare { database, .. }
        | CampaignCommand::Delete { database, .. } => database.clone(),
    };
    let path = database.unwrap_or_else(hardwarescope::config::database_path);
    let mut storage = match hardwarescope::storage::Storage::open(&path) {
        Ok(storage) => storage,
        Err(error) => {
            eprintln!("campaign: {error}");
            return 2;
        }
    };
    match command {
        CampaignCommand::List { json, .. } => {
            let campaigns = storage.campaigns(1_000).unwrap_or_default();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&campaigns).unwrap_or_default()
                );
            } else {
                for campaign in campaigns {
                    let (done, total) = campaign.completion();
                    println!(
                        "{}\t{}\tsteps {done}/{total}\tremote={}\tcreated={}",
                        campaign.campaign_id,
                        campaign.name,
                        campaign.has_remote_steps(),
                        campaign.created_at_ms
                    );
                }
            }
            0
        }
        CampaignCommand::Show { id, json, .. } => match storage.load_campaign(&id) {
            Ok(Some(campaign)) => {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&campaign).unwrap_or_default()
                    );
                } else {
                    let (done, total) = campaign.completion();
                    println!("campaign: {}", campaign.campaign_id);
                    println!("name:     {}", campaign.name);
                    println!("steps:    {done}/{total} terminal");
                    println!("remote:   {}", campaign.has_remote_steps());
                    for step in &campaign.steps {
                        println!(
                            "  {}\t{}\t{:?}\t{} ms x {}\tprovenance={}",
                            step.step_id,
                            step.source.as_str(),
                            step.status,
                            step.intended.duration_ms,
                            step.intended.threads,
                            step.provenance
                        );
                    }
                }
                0
            }
            Ok(None) => {
                eprintln!("campaign {id} was not found");
                2
            }
            Err(error) => {
                eprintln!("campaign: {error}");
                2
            }
        },
        CampaignCommand::Import { file, json, .. } => {
            let metadata = match std::fs::metadata(&file) {
                Ok(metadata) => metadata,
                Err(error) => {
                    eprintln!("campaign import: {error}");
                    return 2;
                }
            };
            if metadata.len() > hardwarescope::campaign::MAX_CAMPAIGN_BYTES as u64 {
                eprintln!("campaign import: file exceeds the campaign size limit");
                return 2;
            }
            let bytes = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("campaign import: {error}");
                    return 2;
                }
            };
            let campaign: CampaignPlan = match serde_json::from_slice(&bytes) {
                Ok(campaign) => campaign,
                Err(error) => {
                    eprintln!("campaign import: {error}");
                    return 2;
                }
            };
            if let Err(error) = campaign.validate() {
                eprintln!("campaign import: {error}");
                return 2;
            }
            if let Err(error) = storage.save_campaign(&campaign) {
                eprintln!("campaign import: {error}");
                return 2;
            }
            if json {
                println!(
                    "{}",
                    serde_json::json!({"saved": true, "campaign_id": campaign.campaign_id})
                );
            } else {
                println!("saved campaign {}", campaign.campaign_id);
            }
            0
        }
        CampaignCommand::Compare { id, json, .. } => match storage.load_campaign(&id) {
            Ok(Some(campaign)) => {
                let comparisons = compare_campaign(&campaign);
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&comparisons).unwrap_or_default()
                    );
                } else {
                    for comparison in comparisons {
                        println!(
                            "{} vs {}: {}\tleft={:?}\tright={:?}\tdelta={:?}\t{}",
                            comparison.left_step,
                            comparison.right_step,
                            if comparison.comparable {
                                "comparable"
                            } else {
                                "incomparable"
                            },
                            comparison.left_throughput,
                            comparison.right_throughput,
                            comparison.relative_difference,
                            comparison
                                .reasons
                                .iter()
                                .map(|reason| reason.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        );
                    }
                }
                0
            }
            Ok(None) => {
                eprintln!("campaign {id} was not found");
                2
            }
            Err(error) => {
                eprintln!("campaign: {error}");
                2
            }
        },
        CampaignCommand::Delete { id, .. } => match storage.delete_campaign(&id) {
            Ok(true) => {
                println!("deleted {id}");
                0
            }
            Ok(false) => {
                eprintln!("campaign {id} was not found");
                2
            }
            Err(error) => {
                eprintln!("campaign: {error}");
                2
            }
        },
    }
}

fn run_evidence_sign(file: &Path, key_path: &Path, output: &Path, json: bool) -> i32 {
    use hardwarescope::evidence::EvidenceBundle;
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("evidence sign: {error}");
            return 2;
        }
    };
    let mut bundle = match EvidenceBundle::from_bytes(&bytes) {
        Ok(bundle) => bundle,
        Err(error) => {
            eprintln!("evidence sign: bundle is invalid: {error}");
            return 2;
        }
    };
    let key = match hardwarescope::fleet::benchmark_auth::load_signing_key(key_path) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("evidence sign: {error}");
            return 2;
        }
    };
    if let Err(error) = bundle.sign(&key, hardwarescope::model::unix_millis()) {
        eprintln!("evidence sign: {error}");
        return 2;
    }
    let encoded = match bundle.to_bytes() {
        Ok(encoded) => encoded,
        Err(error) => {
            eprintln!("evidence sign: {error}");
            return 2;
        }
    };
    if let Err(error) = std::fs::write(output, &encoded) {
        eprintln!("evidence sign: {error}");
        return 2;
    }
    let signature = bundle.signature.as_ref().unwrap();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "signed": true,
                "output": output.display().to_string(),
                "manifest_sha256": bundle.manifest.manifest_sha256,
                "signed_manifest_sha256": signature.signed_manifest_sha256,
                "public_key": signature.public_key,
                "note": "Signature validity does not establish observation accuracy or completeness."
            })
        );
    } else {
        println!("signed {}", output.display());
        println!("manifest:  {}", signature.signed_manifest_sha256);
        println!("public key: {}", signature.public_key);
        println!(
            "note: signature validity does not establish observation accuracy or completeness"
        );
    }
    0
}

fn run_evidence_verify(file: &Path, trusted_key: &str, json: bool) -> i32 {
    use hardwarescope::evidence::EvidenceBundle;
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("evidence verify: {error}");
            return 2;
        }
    };
    let bundle = match EvidenceBundle::from_bytes(&bytes) {
        Ok(bundle) => bundle,
        Err(error) => {
            eprintln!("evidence verify: content integrity failed: {error}");
            return 2;
        }
    };
    let trusted = match hardwarescope::fleet::benchmark_auth::parse_public_key(trusted_key) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("evidence verify: trusted key is invalid: {error}");
            return 2;
        }
    };
    let verification = bundle.verify_signature(&trusted);
    if json {
        println!(
            "{}",
            serde_json::json!({
                "content_integrity": "verified",
                "signature_state": verification.state.as_str(),
                "signer_fingerprint": verification.signer_fingerprint,
                "trusted_fingerprint": verification.trusted_fingerprint,
                "signed_manifest_sha256": verification.signed_manifest_sha256,
                "detail": verification.detail,
                "note": "Signature verification does not establish observation accuracy or evidence completeness."
            })
        );
    } else {
        println!("content integrity: verified");
        println!("signature:         {}", verification.state.as_str());
        println!("signer fingerprint:  {:?}", verification.signer_fingerprint);
        println!(
            "trusted fingerprint: {:?}",
            verification.trusted_fingerprint
        );
        println!("{}", verification.detail);
        println!(
            "note: signature verification does not establish observation accuracy or evidence completeness"
        );
    }
    if verification.state == hardwarescope::evidence::SignatureState::ValidTrusted {
        0
    } else {
        2
    }
}

/// Maximum metrics persisted by one `profile capture` run.
const MAX_CAPTURE_METRICS: usize = 128;

fn run_profile(command: ProfileCommand) -> i32 {
    use hardwarescope::model::Availability;
    use hardwarescope::profile::{
        BehavioralProfile, ProfileKey, ProfileObservation, classify_power, classify_workload,
    };
    use hardwarescope::storage::Storage;

    let open = |database: Option<std::path::PathBuf>| {
        let path = database.unwrap_or_else(hardwarescope::config::database_path);
        Storage::open(&path)
    };

    match command {
        ProfileCommand::Capture {
            database,
            count,
            interval,
            json,
        } => {
            let storage = match open(database) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("profile capture: {error}");
                    return 1;
                }
            };
            let config = SamplingConfig::validated(interval, 1, 1);
            let mut sampler = Sampler::new();
            let mut grouped: std::collections::BTreeMap<
                (String, String, String),
                Vec<ProfileObservation>,
            > = std::collections::BTreeMap::new();
            let mut last_snapshot = None;
            for index in 0..count.max(2) {
                if index > 0 {
                    std::thread::sleep(Duration::from_millis(interval.clamp(250, 10_000)));
                }
                let snapshot = sampler.sample(&config);
                for metric in flatten_snapshot(&snapshot, snapshot.sampled_at_ms) {
                    let component = metric
                        .device
                        .clone()
                        .unwrap_or_else(|| "system".to_string());
                    let value = if metric.availability == Availability::Available {
                        metric.value
                    } else {
                        None
                    };
                    grouped
                        .entry((
                            component,
                            metric.id.clone(),
                            metric.unit.symbol().to_string(),
                        ))
                        .or_default()
                        .push(ProfileObservation::new(metric.timestamp_ms, value));
                }
                last_snapshot = Some(snapshot);
            }
            let Some(snapshot) = last_snapshot else {
                eprintln!("profile capture: no sample was collected");
                return 1;
            };
            let workload = classify_workload(&snapshot);
            let power = classify_power(&snapshot);
            let total = grouped.len();
            let mut saved = 0usize;
            let mut failed = 0usize;
            let mut lifecycle: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            for ((component, metric, unit), observations) in
                grouped.into_iter().take(MAX_CAPTURE_METRICS)
            {
                let key = ProfileKey::new(component, metric, unit, workload, power);
                let baseline = storage
                    .latest_behavioral_profile(&key)
                    .ok()
                    .flatten()
                    .and_then(|row| storage.load_behavioral_profile(row.id).ok().flatten());
                let profile = BehavioralProfile::build(key, &observations, baseline.as_ref());
                match storage.save_behavioral_profile(&profile) {
                    Ok(_) => {
                        saved += 1;
                        *lifecycle.entry(profile.lifecycle.slug()).or_default() += 1;
                    }
                    Err(error) => {
                        failed += 1;
                        eprintln!("profile capture: {} failed: {error}", profile.key.metric_id);
                    }
                }
            }
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "saved": saved,
                        "failed": failed,
                        "skipped": total.saturating_sub(saved + failed),
                        "workload": workload.slug(),
                        "power": power.slug(),
                        "lifecycle": lifecycle,
                    })
                );
            } else {
                println!(
                    "saved {saved} profile(s), {failed} failed, {} skipped (limit {MAX_CAPTURE_METRICS}) · workload {} · power {}",
                    total.saturating_sub(saved + failed),
                    workload.slug(),
                    power.slug()
                );
                for (state, count) in lifecycle {
                    println!("  {state:<28} {count}");
                }
            }
            0
        }
        ProfileCommand::List {
            limit,
            database,
            json,
        } => {
            let storage = match open(database) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("profile list: {error}");
                    return 1;
                }
            };
            match storage.behavioral_profiles(limit) {
                Ok(rows) => {
                    if json {
                        let values: Vec<_> = rows
                            .iter()
                            .map(|row| {
                                serde_json::json!({
                                    "id": row.id,
                                    "key": row.key.label(),
                                    "revision": row.revision,
                                    "created_at_ms": row.created_at_ms,
                                    "lifecycle": row.lifecycle,
                                    "confidence": row.confidence,
                                    "valid_samples": row.valid_samples,
                                    "median": row.median,
                                    "mad": row.mad,
                                })
                            })
                            .collect();
                        println!("{}", serde_json::Value::Array(values));
                    } else if rows.is_empty() {
                        println!("no behavioral profiles stored");
                    } else {
                        for row in rows {
                            println!(
                                "{:>4}  {}  r{}  {}  {}  valid {}  median {}",
                                row.id,
                                row.key.label(),
                                row.revision,
                                row.lifecycle,
                                row.confidence,
                                row.valid_samples,
                                row.median
                                    .map(|value| format!("{value:.4}"))
                                    .unwrap_or_else(|| "-".to_string())
                            );
                        }
                    }
                    0
                }
                Err(error) => {
                    eprintln!("profile list: {error}");
                    1
                }
            }
        }
    }
}

fn run_trend(database: Option<std::path::PathBuf>, limit: u32, json: bool) -> i32 {
    use hardwarescope::storage::Storage;
    use hardwarescope::trends;

    let path = database.unwrap_or_else(hardwarescope::config::database_path);
    let mut built = Vec::new();
    if path.exists() {
        match Storage::open_read_only(&path) {
            Ok(storage) => {
                let keys = storage.behavioral_profile_keys(limit).unwrap_or_default();
                // Configuration markers are attached to every trend but only
                // from the latest two persisted snapshots, and only as
                // temporal associations.
                let configuration_diff = {
                    let rows = storage.configuration_snapshots(2).unwrap_or_default();
                    if rows.len() == 2 {
                        storage
                            .configuration_diff(rows[1].id, rows[0].id)
                            .unwrap_or(None)
                    } else {
                        None
                    }
                };
                for key in keys {
                    let revisions = storage
                        .behavioral_profile_revisions(&key, 1_000)
                        .unwrap_or_default();
                    let mut profiles = Vec::new();
                    for revision in revisions {
                        if let Ok(Some(profile)) = storage.load_behavioral_profile(revision.id) {
                            profiles.push(profile);
                        }
                    }
                    built.push(trends::build_trend(
                        &key,
                        &profiles,
                        configuration_diff.as_ref(),
                    ));
                }
            }
            Err(error) => eprintln!("trend: profile database unavailable: {error}"),
        }
    } else {
        eprintln!("trend: no profile database at the configured location");
    }

    if json {
        match serde_json::to_string_pretty(&built) {
            Ok(rendered) => println!("{rendered}"),
            Err(error) => {
                eprintln!("trend: could not render trends: {error}");
                return 1;
            }
        }
        return 0;
    }
    println!("Behavioral trends ({} keys)", built.len());
    for trend in &built {
        println!(
            "  {} · {} · {} · consecutive shifts {} · latest {}",
            trend.key.label(),
            trend.state.slug(),
            trend.direction.slug(),
            trend.consecutive_shift,
            trend
                .latest_median
                .map(|value| format!("{value:.3}"))
                .unwrap_or_else(|| "-".to_string())
        );
        for marker in &trend.configuration_markers {
            println!(
                "    association: {} {} at {} ({})",
                marker.component_id,
                marker.category.slug(),
                hardwarescope::model::format_unix_ms_utc(marker.at_ms),
                marker.note
            );
        }
    }
    0
}

fn load_profiles_for_cli(
    storage: &hardwarescope::storage::Storage,
    per_key: u32,
) -> Vec<hardwarescope::profile::BehavioralProfile> {
    let mut profiles = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in storage.behavioral_profiles(100).unwrap_or_default() {
        if !seen.insert(row.key.clone()) {
            continue;
        }
        for revision in storage
            .behavioral_profile_revisions(&row.key, per_key)
            .unwrap_or_default()
        {
            if let Ok(Some(profile)) = storage.load_behavioral_profile(revision.id) {
                profiles.push(profile);
            }
        }
    }
    profiles
}

fn run_timeline(
    database: Option<std::path::PathBuf>,
    from: Option<u64>,
    to: Option<u64>,
    limit: u32,
    json: bool,
) -> i32 {
    use hardwarescope::diagnosis::{self, EvidenceInput};
    use hardwarescope::storage::Storage;
    use hardwarescope::system_events::{self, BenchmarkMarker, TimelineInput};

    let now = hardwarescope::model::unix_millis();
    let mut profiles = Vec::new();
    let mut configuration = None;
    let mut benchmarks = Vec::new();
    let path = database.unwrap_or_else(hardwarescope::config::database_path);
    if path.exists() {
        match Storage::open_read_only(&path) {
            Ok(storage) => {
                profiles = load_profiles_for_cli(&storage, 50);
                let rows = storage.configuration_snapshots(2).unwrap_or_default();
                if rows.len() == 2 {
                    configuration = storage
                        .configuration_diff(rows[1].id, rows[0].id)
                        .unwrap_or(None);
                }
                for row in storage.recent_benchmarks(100).unwrap_or_default() {
                    benchmarks.push(BenchmarkMarker {
                        at_ms: row.created_at_ms,
                        workload: row.workload.clone(),
                        summary: format!("stored benchmark result {}", row.id),
                        result_id: Some(row.id),
                    });
                }
            }
            Err(error) => eprintln!("timeline: profile database unavailable: {error}"),
        }
    } else {
        eprintln!("timeline: no profile database at the configured location");
    }

    let snapshot = take_snapshot(1000, 1);
    let findings = diagnosis::evaluate(&EvidenceInput::new(&snapshot, &profiles)).findings;
    let events: Vec<_> = system_events::collect_boot_event(now).into_iter().collect();
    let mut input = TimelineInput::new(now);
    input.events = &events;
    input.findings = &findings;
    input.profiles = &profiles;
    input.configuration = configuration.as_ref();
    input.benchmarks = &benchmarks;
    input.range = match (from, to) {
        (Some(start), Some(end)) => Some((start.min(end), start.max(end))),
        _ => None,
    };
    let timeline = system_events::build_timeline(&input);

    if json {
        match serde_json::to_string_pretty(&timeline) {
            Ok(rendered) => println!("{rendered}"),
            Err(error) => {
                eprintln!("timeline: could not render timeline: {error}");
                return 1;
            }
        }
        return 0;
    }

    println!(
        "Diagnostic timeline: {} entries ({} .. {})",
        timeline.entries.len(),
        hardwarescope::model::format_unix_ms_utc(timeline.range_start_ms),
        hardwarescope::model::format_unix_ms_utc(timeline.range_end_ms)
    );
    let start = timeline
        .entries
        .len()
        .saturating_sub(limit.clamp(1, 1_000) as usize);
    for entry in &timeline.entries[start..] {
        println!(
            "  {} [{} · {} · {}] {} · {}",
            hardwarescope::model::format_unix_ms_utc(entry.at_ms),
            entry.kind.slug(),
            entry.certainty.slug(),
            entry.severity.label_key(),
            entry.title,
            entry.detail
        );
    }
    for note in &timeline.notes {
        println!("  note: {note}");
    }
    0
}

fn run_evaluate(json: bool) -> i32 {
    let report = hardwarescope::evaluation::evaluate_dataset();
    if json {
        match serde_json::to_string_pretty(&report) {
            Ok(rendered) => println!("{rendered}"),
            Err(error) => {
                eprintln!("evaluate: could not render report: {error}");
                return 1;
            }
        }
    } else {
        print!("{}", hardwarescope::evaluation::render_text(&report));
    }
    0
}

fn run_diagnose(database: Option<std::path::PathBuf>, json: bool) -> i32 {
    use hardwarescope::diagnosis::{self, EvidenceInput};
    use hardwarescope::profile::BehavioralProfile;
    use hardwarescope::storage::Storage;

    let path = database.unwrap_or_else(hardwarescope::config::database_path);
    let mut profiles: Vec<BehavioralProfile> = Vec::new();
    if path.exists() {
        match Storage::open_read_only(&path) {
            Ok(storage) => {
                let rows = storage.behavioral_profiles(100).unwrap_or_default();
                let mut seen = std::collections::BTreeSet::new();
                for row in rows {
                    if !seen.insert(row.key.clone()) {
                        continue;
                    }
                    let revisions = storage
                        .behavioral_profile_revisions(&row.key, 2)
                        .unwrap_or_default();
                    for revision in revisions {
                        if let Ok(Some(profile)) = storage.load_behavioral_profile(revision.id) {
                            profiles.push(profile);
                        }
                    }
                }
            }
            Err(error) => eprintln!("diagnose: profile database unavailable: {error}"),
        }
    } else {
        eprintln!(
            "diagnose: no profile database at the configured location; evaluating live observations only"
        );
    }

    let snapshot = take_snapshot(1000, 2);
    let report = diagnosis::evaluate(&EvidenceInput::new(&snapshot, &profiles));
    if json {
        match serde_json::to_string_pretty(&report) {
            Ok(rendered) => println!("{rendered}"),
            Err(error) => {
                eprintln!("diagnose: could not render report: {error}");
                return 1;
            }
        }
        return 0;
    }

    println!(
        "Evidence-based diagnostics (engine v{}, {} rules, {} profiles loaded)",
        report.engine_version,
        report.evaluated_rules,
        profiles.len()
    );
    if report.findings.is_empty() {
        println!("  no findings");
    }
    for finding in &report.findings {
        println!(
            "  finding [{}] {} · {} · confidence {}",
            finding.rule_id,
            finding.component,
            finding.category.slug(),
            finding.confidence.level.slug()
        );
        println!("    candidate: {}", finding.candidate.summary);
        for alternative in &finding.candidate.alternatives {
            println!("    alternative: {alternative}");
        }
        println!(
            "    evidence: {} supporting, {} contradicting, {} missing",
            finding.supporting.len(),
            finding.contradicting.len(),
            finding.missing.len()
        );
        for limitation in &finding.limitations {
            println!("    limitation: {limitation}");
        }
    }
    for abstention in &report.abstentions {
        println!(
            "  abstained [{}] {}",
            abstention.rule_id, abstention.rationale
        );
    }
    0
}

fn run_configuration(command: ConfigurationCommand) -> i32 {
    use hardwarescope::configuration::ConfigurationSnapshot;
    use hardwarescope::storage::Storage;

    let open = |database: Option<std::path::PathBuf>| {
        let path = database.unwrap_or_else(hardwarescope::config::database_path);
        Storage::open(&path)
    };

    match command {
        ConfigurationCommand::Capture { database, json } => {
            let storage = match open(database) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("configuration capture: {error}");
                    return 1;
                }
            };
            let inventory = collect_inventory();
            let snapshot = take_snapshot(1000, 2);
            let document = ConfigurationSnapshot::from_inventory(&inventory, &snapshot);
            match storage.save_configuration_snapshot(&document) {
                Ok(id) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "id": id,
                                "digest": document.digest().unwrap_or_default(),
                                "components": document.components.len(),
                                "observed_at_ms": document.observed_at_ms,
                            })
                        );
                    } else {
                        println!(
                            "saved configuration snapshot {id} ({} components, digest {})",
                            document.components.len(),
                            document.digest().unwrap_or_default()
                        );
                    }
                    0
                }
                Err(error) => {
                    eprintln!("configuration capture: {error}");
                    1
                }
            }
        }
        ConfigurationCommand::List {
            limit,
            database,
            json,
        } => match open(database).and_then(|storage| storage.configuration_snapshots(limit)) {
            Ok(rows) => {
                if json {
                    let values: Vec<_> = rows
                        .iter()
                        .map(|row| {
                            serde_json::json!({
                                "id": row.id,
                                "observed_at_ms": row.observed_at_ms,
                                "app_version": row.app_version,
                                "format_version": row.format_version,
                                "digest": row.digest,
                                "component_count": row.component_count,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::Value::Array(values));
                } else if rows.is_empty() {
                    println!("no configuration snapshots stored");
                } else {
                    for row in rows {
                        println!(
                            "{:>4}  {}  v{}  {:>4} components  {}",
                            row.id,
                            hardwarescope::model::format_unix_ms_utc(row.observed_at_ms),
                            row.format_version,
                            row.component_count,
                            row.digest
                        );
                    }
                }
                0
            }
            Err(error) => {
                eprintln!("configuration list: {error}");
                1
            }
        },
        ConfigurationCommand::Show { id, database, json } => {
            let storage = match open(database) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("configuration show: {error}");
                    return 1;
                }
            };
            match storage.load_configuration_snapshot(id) {
                Ok(Some(snapshot)) => {
                    if json {
                        match serde_json::to_string_pretty(&snapshot) {
                            Ok(rendered) => println!("{rendered}"),
                            Err(error) => {
                                eprintln!("configuration show: {error}");
                                return 1;
                            }
                        }
                    } else {
                        println!(
                            "snapshot {id} observed {}",
                            hardwarescope::model::format_unix_ms_utc(snapshot.observed_at_ms)
                        );
                        println!("  application {}", snapshot.app_version);
                        println!("  components  {}", snapshot.components.len());
                        for (key, attribute) in &snapshot.environment {
                            println!(
                                "  environment {key} = {} ({})",
                                attribute.value.as_deref().unwrap_or("unavailable"),
                                attribute.availability.as_str()
                            );
                        }
                        let mut kinds: std::collections::BTreeMap<&str, usize> =
                            std::collections::BTreeMap::new();
                        for component in &snapshot.components {
                            *kinds.entry(component.kind.slug()).or_default() += 1;
                        }
                        for (kind, count) in kinds {
                            println!("  {kind:<20} {count}");
                        }
                        if !snapshot.unavailable_subsystems.is_empty() {
                            println!(
                                "  unavailable {}",
                                snapshot
                                    .unavailable_subsystems
                                    .iter()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                        }
                    }
                    0
                }
                Ok(None) => {
                    eprintln!("configuration show: no snapshot with id {id}");
                    1
                }
                Err(error) => {
                    eprintln!("configuration show: {error}");
                    1
                }
            }
        }
        ConfigurationCommand::Diff {
            from,
            to,
            database,
            json,
        } => {
            let storage = match open(database) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("configuration diff: {error}");
                    return 1;
                }
            };
            match storage.configuration_diff(from, to) {
                Ok(Some(report)) => {
                    if json {
                        match serde_json::to_string_pretty(&report) {
                            Ok(rendered) => println!("{rendered}"),
                            Err(error) => {
                                eprintln!("configuration diff: {error}");
                                return 1;
                            }
                        }
                    } else if report.is_empty() {
                        println!("no differences between snapshots {from} and {to}");
                    } else {
                        println!(
                            "{} change(s) between {} and {}",
                            report.changes.len(),
                            hardwarescope::model::format_unix_ms_utc(report.from_observed_at_ms),
                            hardwarescope::model::format_unix_ms_utc(report.to_observed_at_ms)
                        );
                        for change in &report.changes {
                            println!(
                                "  [{}] {} {} {}{}",
                                change.category.slug(),
                                change.component_id,
                                match change.change {
                                    hardwarescope::configuration::ChangeKind::ComponentAdded =>
                                        "added",
                                    hardwarescope::configuration::ChangeKind::ComponentRemoved =>
                                        "removed",
                                    hardwarescope::configuration::ChangeKind::AttributeChanged =>
                                        "changed",
                                    hardwarescope::configuration::ChangeKind::AvailabilityChanged =>
                                        "availability",
                                },
                                change.attribute.as_deref().unwrap_or(""),
                                match change.certainty {
                                    hardwarescope::configuration::ChangeCertainty::Observed => "",
                                    hardwarescope::configuration::ChangeCertainty::Uncertain =>
                                        " (uncertain: subsystem unavailable)",
                                }
                            );
                        }
                    }
                    0
                }
                Ok(None) => {
                    eprintln!("configuration diff: snapshot id not found");
                    1
                }
                Err(error) => {
                    eprintln!("configuration diff: {error}");
                    1
                }
            }
        }
    }
}

fn run_backup(command: BackupCommand) -> i32 {
    use hardwarescope::backup;

    match command {
        BackupCommand::Inspect { directory, json } => match backup::inspect_backup(&directory) {
            Ok(inspection) => {
                if json {
                    match serde_json::to_string_pretty(&inspection) {
                        Ok(rendered) => println!("{rendered}"),
                        Err(error) => {
                            eprintln!("could not render inspection: {error}");
                            return 1;
                        }
                    }
                } else {
                    let manifest = &inspection.manifest;
                    println!("Backup {} v{}", manifest.format, manifest.version);
                    println!("  application   {}", manifest.app_version);
                    println!("  created_at_ms {}", manifest.created_at_ms);
                    println!(
                        "  database schema {}",
                        inspection
                            .database_schema_version
                            .map(|version| version.to_string())
                            .unwrap_or_else(|| "not included".to_string())
                    );
                    for file in &manifest.files {
                        println!("  {:<24} {} bytes  {}", file.name, file.bytes, file.sha256);
                    }
                    println!("  integrity     verified (content hashes and database check)");
                }
                0
            }
            Err(error) => {
                eprintln!("backup inspection failed: {error}");
                1
            }
        },
        BackupCommand::Create {
            profile,
            destination,
            json,
        } => {
            match backup::create_backup(&profile, &destination, hardwarescope::model::unix_millis())
            {
                Ok(manifest) => {
                    if json {
                        match serde_json::to_string_pretty(&manifest) {
                            Ok(rendered) => println!("{rendered}"),
                            Err(error) => {
                                eprintln!("could not render manifest: {error}");
                                return 1;
                            }
                        }
                    } else {
                        println!(
                            "Created backup with {} file(s) at the requested destination.",
                            manifest.files.len()
                        );
                    }
                    0
                }
                Err(error) => {
                    eprintln!("backup creation failed: {error}");
                    1
                }
            }
        }
        BackupCommand::Restore {
            backup: backup_dir,
            target,
            dry_run,
            json,
        } => {
            if dry_run {
                let active = hardwarescope::config::profile_dir();
                return match backup::verify_restore(&backup_dir, &target, Some(&active)) {
                    Ok(inspection) => {
                        if json {
                            match serde_json::to_string_pretty(&inspection) {
                                Ok(rendered) => println!("{rendered}"),
                                Err(error) => {
                                    eprintln!("could not render inspection: {error}");
                                    return 1;
                                }
                            }
                        } else {
                            println!(
                                "Dry run: backup is valid for restore (database schema {}).",
                                inspection
                                    .database_schema_version
                                    .map(|version| version.to_string())
                                    .unwrap_or_else(|| "not included".to_string())
                            );
                        }
                        0
                    }
                    Err(error) => {
                        eprintln!("backup verification failed: {error}");
                        1
                    }
                };
            }
            let active = hardwarescope::config::profile_dir();
            match backup::restore_backup(&backup_dir, &target, Some(&active)) {
                Ok(manifest) => {
                    if json {
                        match serde_json::to_string_pretty(&manifest) {
                            Ok(rendered) => println!("{rendered}"),
                            Err(error) => {
                                eprintln!("could not render manifest: {error}");
                                return 1;
                            }
                        }
                    } else {
                        println!(
                            "Restored {} file(s) into the requested isolated directory.",
                            manifest.files.len()
                        );
                    }
                    0
                }
                Err(error) => {
                    eprintln!("restore failed: {error}");
                    1
                }
            }
        }
    }
}

fn run_exchange(command: ExchangeCommand) -> i32 {
    use hardwarescope::exchange::observe;
    use hardwarescope::exchange::{convert_legacy_bytes, validate_bytes};

    match command {
        ExchangeCommand::Export {
            kind,
            output,
            interval,
            count,
            metrics,
        } => {
            let document = match kind.as_str() {
                "platform" => {
                    let inventory = collect_inventory();
                    match observe::platform_observation(
                        &inventory,
                        None,
                        &observe::PlatformExportOptions::default(),
                    ) {
                        Ok(document) => document,
                        Err(error) => {
                            eprintln!("exchange export: {error}");
                            return 2;
                        }
                    }
                }
                "telemetry" => {
                    let snapshot = take_snapshot(interval, count);
                    let flattened = flatten_snapshot(&snapshot, snapshot.sampled_at_ms);
                    let selected: Vec<_> = if metrics.is_empty() {
                        flattened
                    } else {
                        flattened
                            .into_iter()
                            .filter(|metric| {
                                metrics.iter().any(|wanted| {
                                    metric.id == *wanted || metric.id.starts_with(wanted)
                                })
                            })
                            .collect()
                    };
                    if selected.is_empty() {
                        eprintln!("exchange export: no metrics matched the selection");
                        return 2;
                    }
                    let total = selected.len();
                    let (selected, aggregation) = if total > 128 {
                        let mut sorted = selected;
                        sorted.sort_by(|left, right| left.id.cmp(&right.id));
                        sorted.truncate(128);
                        eprintln!(
                            "exchange export: warning: exporting 128 of {total} metrics (sorted by name); pass --metric <prefix> to choose"
                        );
                        (
                            sorted,
                            format!("exact_min_max_mean; bounded_128_of_{total}_sorted_by_name"),
                        )
                    } else {
                        (
                            selected,
                            "exact_min_max_mean_from_observed_samples".to_string(),
                        )
                    };
                    let mut used = std::collections::HashSet::new();
                    let aggregates: Vec<observe::TelemetryAggregate> = selected
                        .into_iter()
                        .map(|metric| {
                            let mut name = observe::exchange_metric_name(&metric.id);
                            if !used.insert(name.clone()) {
                                let digest = hardwarescope::fleet::crypto::sha256_hex(
                                    format!("{}:{}", metric.id, used.len()).as_bytes(),
                                );
                                name = format!("{}-{}", &name[..name.len().min(118)], &digest[..8]);
                                used.insert(name.clone());
                            }
                            observe::TelemetryAggregate::from_points(
                                &name,
                                observe::exchange_unit(metric.unit),
                                &[(snapshot.sampled_at_ms, metric.value)],
                            )
                        })
                        .collect();
                    let started = snapshot
                        .sampled_at_ms
                        .saturating_sub(interval.saturating_mul(count.max(1) as u64));
                    observe::telemetry_window_with_aggregation(
                        "hardwarescope-telemetry-export",
                        started,
                        snapshot.sampled_at_ms,
                        &aggregates,
                        &aggregation,
                    )
                }
                "benchmark" => {
                    use std::sync::Arc;
                    use std::sync::atomic::{AtomicBool, AtomicU8};
                    let config = hardwarescope::benchmark::BenchmarkConfig {
                        workload: hardwarescope::benchmark::Workload::CpuInteger,
                        duration: Duration::from_millis(500),
                        threads: 1,
                        ..Default::default()
                    };
                    let result = hardwarescope::benchmark::run_benchmark(
                        &config,
                        &hardwarescope::benchmark::BenchmarkLimits::default(),
                        Arc::new(AtomicBool::new(false)),
                        Arc::new(AtomicU8::new(0)),
                    );
                    observe::benchmark_metadata("hardwarescope-benchmark-export", &result)
                }
                "acpi" => {
                    let metadata = hardwarescope::exchange::firmware_metadata::collect();
                    match observe::acpi_observation(
                        &format!("hardwarescope-acpi-{}", hardwarescope::model::unix_millis()),
                        &metadata,
                        hardwarescope::model::unix_millis(),
                    ) {
                        Ok(document) => document,
                        Err(error) => {
                            eprintln!("exchange export: {error}");
                            return 2;
                        }
                    }
                }
                "smbios" => {
                    let metadata = hardwarescope::exchange::firmware_metadata::collect();
                    match observe::smbios_observation(
                        &format!(
                            "hardwarescope-smbios-{}",
                            hardwarescope::model::unix_millis()
                        ),
                        &metadata,
                        hardwarescope::model::unix_millis(),
                    ) {
                        Ok(document) => document,
                        Err(error) => {
                            eprintln!("exchange export: {error}");
                            return 2;
                        }
                    }
                }
                other => {
                    eprintln!(
                        "exchange export: unknown kind {other:?} (platform, telemetry, benchmark, acpi, smbios)"
                    );
                    return 2;
                }
            };
            let text = serde_json::to_string_pretty(&document).unwrap_or_default();
            // Validate before publishing. An invalid document is never
            // written as a successful export, and an existing file is not
            // replaced by invalid content.
            let outcome = validate_bytes(text.as_bytes());
            if !outcome.is_valid() {
                eprintln!(
                    "exchange export: produced document failed validation: {:?}",
                    outcome.errors
                );
                return 2;
            }
            let temporary = output.with_extension("tmp");
            if let Err(error) = std::fs::write(&temporary, &text) {
                eprintln!("exchange export: {error}");
                return 2;
            }
            if let Err(error) = std::fs::rename(&temporary, &output) {
                let _ = std::fs::remove_file(&temporary);
                eprintln!("exchange export: {error}");
                return 2;
            }
            println!(
                "wrote {} ({} bytes, sha256 {})",
                output.display(),
                text.len(),
                hardwarescope::exchange::document_digest(&document)
            );
            0
        }
        ExchangeCommand::Validate { file, json } => {
            let bytes = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("exchange validate: {error}");
                    return 2;
                }
            };
            let outcome = validate_bytes(&bytes);
            if json {
                let diagnostics: Vec<serde_json::Value> = outcome
                    .errors
                    .iter()
                    .chain(outcome.warnings.iter())
                    .take(200)
                    .map(|diagnostic| {
                        serde_json::json!({
                            "severity": diagnostic.severity.as_str(),
                            "code": diagnostic.code,
                            "field": diagnostic.field,
                            "message": diagnostic.message,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "valid": outcome.is_valid(),
                        "file": file.display().to_string(),
                        "diagnostics": diagnostics,
                        "digest": outcome.document.as_ref().map(|document| {
                            hardwarescope::exchange::document_digest(&document.raw)
                        }),
                    }))
                    .unwrap_or_default()
                );
            } else if outcome.is_valid() {
                let document = outcome.document.as_ref().unwrap();
                println!(
                    "valid: {} {} domain={} producer={} {}",
                    document.envelope.document_type.as_str(),
                    document.envelope.document_id,
                    document.envelope.observation_domain.as_str(),
                    document.envelope.producer.name,
                    document.envelope.producer.version
                );
                for warning in &outcome.warnings {
                    eprintln!(
                        "warning [{}] {}: {}",
                        warning.code, warning.field, warning.message
                    );
                }
            } else {
                for error in &outcome.errors {
                    eprintln!("error [{}] {}: {}", error.code, error.field, error.message);
                }
            }
            if outcome.is_valid() { 0 } else { 2 }
        }
        ExchangeCommand::Legacy { file, output } => {
            let bytes = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("exchange legacy: {error}");
                    return 2;
                }
            };
            let conversion = match convert_legacy_bytes(&bytes) {
                Ok(conversion) => conversion,
                Err(error) => {
                    eprintln!(
                        "exchange legacy: [{}] {}: {}",
                        error.code, error.field, error.message
                    );
                    return 2;
                }
            };
            let text = serde_json::to_string_pretty(&conversion.document).unwrap_or_default();
            if let Err(error) = std::fs::write(&output, text) {
                eprintln!("exchange legacy: {error}");
                return 2;
            }
            let outcome = validate_bytes(&std::fs::read(&output).unwrap_or_default());
            if !outcome.is_valid() {
                eprintln!(
                    "exchange legacy: converted document failed validation: {:?}",
                    outcome.errors
                );
                return 2;
            }
            println!(
                "converted {} to {} (original sha256 {})",
                file.display(),
                output.display(),
                conversion.original_sha256
            );
            0
        }
        ExchangeCommand::Capabilities => {
            println!("schema: {}", hardwarescope::exchange::SCHEMA);
            println!(
                "contract: {}.{}",
                hardwarescope::exchange::CONTRACT_VERSION,
                hardwarescope::exchange::CONTRACT_MINOR
            );
            println!(
                "limits: bytes={} depth={} nodes={} string={}",
                hardwarescope::exchange::MAX_BYTES,
                hardwarescope::exchange::MAX_DEPTH,
                hardwarescope::exchange::MAX_NODES,
                hardwarescope::exchange::MAX_STRING
            );
            println!(
                "document types: {}",
                hardwarescope::exchange::DocumentType::ALL
                    .iter()
                    .map(|kind| kind.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            );
            println!(
                "domains: {}",
                hardwarescope::exchange::ObservationDomain::ALL
                    .iter()
                    .map(|domain| domain.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            );
            println!("legacy input: {}", hardwarescope::exchange::LEGACY_SCHEMA);
            0
        }
        ExchangeCommand::Record { source, database } => {
            use hardwarescope::firmware::{FirmwareObservation, ObservationSource};
            let inventory = collect_inventory();
            let mut observation =
                FirmwareObservation::from_inventory(&inventory, inventory.collected_at_ms.max(1));
            if source != "local" {
                match ObservationSource::parse(&source) {
                    Some(parsed) => observation.source = parsed,
                    None => {
                        eprintln!("exchange record: unknown source {source:?}");
                        return 2;
                    }
                }
            }
            let path = database.unwrap_or_else(hardwarescope::config::database_path);
            let mut storage = match hardwarescope::storage::Storage::open(&path) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("exchange record: {error}");
                    return 2;
                }
            };
            match storage.record_firmware_observation(&observation) {
                Ok(true) => {
                    println!(
                        "recorded platform={} source={} firmware={} revision={} at {}",
                        observation.platform_identity,
                        observation.source.as_str(),
                        observation
                            .firmware_version
                            .as_deref()
                            .unwrap_or("unavailable"),
                        observation
                            .firmware_revision
                            .as_deref()
                            .unwrap_or("unavailable"),
                        observation.collected_at_ms
                    );
                    0
                }
                Ok(false) => {
                    println!("observation already recorded");
                    0
                }
                Err(error) => {
                    eprintln!("exchange record: {error}");
                    2
                }
            }
        }
        ExchangeCommand::Import {
            file,
            database,
            json,
        } => {
            let bytes = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("exchange import: {error}");
                    return 2;
                }
            };
            let outcome = validate_bytes(&bytes);
            if !outcome.is_valid() {
                for error in &outcome.errors {
                    eprintln!("error [{}] {}: {}", error.code, error.field, error.message);
                }
                return 2;
            }
            let document = outcome.document.unwrap();
            let path = database.unwrap_or_else(hardwarescope::config::database_path);
            let mut storage = match hardwarescope::storage::Storage::open(&path) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("exchange import: {error}");
                    return 2;
                }
            };
            let file_name = file
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "document.json".into());
            match storage.import_firmware_document(
                &document,
                &file_name,
                hardwarescope::model::unix_millis(),
            ) {
                Ok(hardwarescope::firmware::ImportOutcome::Imported(id)) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({"imported": true, "id": id, "duplicate": false})
                        );
                    } else {
                        println!(
                            "imported document {id} ({} {})",
                            document.envelope.document_type.as_str(),
                            document.envelope.document_id
                        );
                    }
                    0
                }
                Ok(hardwarescope::firmware::ImportOutcome::Duplicate(id)) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({"imported": false, "id": id, "duplicate": true})
                        );
                    } else {
                        println!("document already imported as {id}");
                    }
                    0
                }
                Err(error) => {
                    eprintln!("exchange import: {error}");
                    2
                }
            }
        }
        ExchangeCommand::History {
            platform,
            database,
            json,
        } => {
            let path = database.unwrap_or_else(hardwarescope::config::database_path);
            let storage = match hardwarescope::storage::Storage::open(&path) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("firmware history: {error}");
                    return 2;
                }
            };
            let revisions = storage
                .firmware_revisions(platform.as_deref())
                .unwrap_or_default();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&revisions).unwrap_or_default()
                );
            } else {
                for revision in revisions {
                    println!(
                        "{}\t{}\tfirst={}\tlast={}\tcount={}\tprevious={:?}\tuncertain={:?}..{:?}",
                        revision.platform_identity,
                        revision.revision_label,
                        revision.first_observed_ms,
                        revision.last_observed_ms,
                        revision.observation_count,
                        revision.previous_revision,
                        revision.transition_uncertain_start_ms,
                        revision.transition_uncertain_end_ms
                    );
                }
            }
            0
        }
        ExchangeCommand::Discrepancies {
            platform,
            database,
            json,
        } => {
            let path = database.unwrap_or_else(hardwarescope::config::database_path);
            let storage = match hardwarescope::storage::Storage::open(&path) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("firmware discrepancies: {error}");
                    return 2;
                }
            };
            let platforms = match platform {
                Some(platform) => vec![platform],
                None => storage.firmware_platforms().unwrap_or_default(),
            };
            let mut rows = Vec::new();
            for platform in platforms {
                for row in storage
                    .firmware_discrepancies(&platform)
                    .unwrap_or_default()
                {
                    rows.push(serde_json::json!({
                        "platform": platform, "field": row.field,
                        "local": row.local, "imported": row.imported,
                        "class": row.class.as_str(), "explanation": row.explanation,
                    }));
                }
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rows).unwrap_or_default()
                );
            } else {
                for row in &rows {
                    println!(
                        "{}\t{}\t{}\tlocal={:?}\timported={:?}\t{}",
                        row["platform"].as_str().unwrap_or(""),
                        row["field"].as_str().unwrap_or(""),
                        row["class"].as_str().unwrap_or(""),
                        row["local"].as_str(),
                        row["imported"].as_str(),
                        row["explanation"].as_str().unwrap_or("")
                    );
                }
            }
            0
        }
        ExchangeCommand::Imports {
            limit,
            database,
            json,
        } => {
            let path = database.unwrap_or_else(hardwarescope::config::database_path);
            let storage = match hardwarescope::storage::Storage::open(&path) {
                Ok(storage) => storage,
                Err(error) => {
                    eprintln!("firmware imports: {error}");
                    return 2;
                }
            };
            let imports = storage.firmware_imports(limit).unwrap_or_default();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&imports).unwrap_or_default()
                );
            } else {
                for document in imports {
                    println!(
                        "{}\t{}\t{}\t{}\t{}\t{}",
                        document.id,
                        document.document_type,
                        document.observation_domain,
                        document.platform_identity,
                        document.document_sha256,
                        document.file_name
                    );
                }
            }
            0
        }
    }
}

fn run_evidence(file: &Path, format: EvidenceFormat) -> i32 {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) => {
            eprintln!("cannot read {}: {error}", file.display());
            return 1;
        }
    };
    if !metadata.is_file()
        || metadata.len() > hardwarescope::evidence::MAX_COMPRESSED_BUNDLE_BYTES as u64
    {
        eprintln!("not a bounded regular evidence bundle: {}", file.display());
        return 1;
    }
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("cannot read {}: {error}", file.display());
            return 1;
        }
    };
    let bundle = match EvidenceBundle::from_bytes(&bytes) {
        Ok(bundle) => bundle,
        Err(error) => {
            eprintln!("invalid evidence bundle: {error}");
            return 1;
        }
    };
    match format {
        EvidenceFormat::Text => {
            println!("{}", bundle.render_text());
            println!("integrity: verified");
        }
        EvidenceFormat::Json => {
            let value = serde_json::json!({
                "format": bundle.manifest.format,
                "version": bundle.manifest.version,
                "created_at_ms": bundle.manifest.created_at_ms,
                "app_version": bundle.manifest.app_version,
                "schema_version": bundle.manifest.schema_version,
                "time_range": bundle.manifest.time_range,
                "series": bundle.manifest.series_count,
                "points": bundle.manifest.point_count,
                "timeline_events": bundle.manifest.timeline_events,
                "incidents": bundle.manifest.incidents,
                "anomalies": bundle.manifest.anomalies,
                "diagnoses": bundle.manifest.diagnoses,
                "payload_bytes": bundle.manifest.payload_bytes,
                "privacy": bundle.manifest.privacy,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
        }
        EvidenceFormat::Csv => print!("{}", bundle.render_csv()),
        EvidenceFormat::Html => print!("{}", bundle.render_html()),
    }
    0
}

/// Execute a headless command; returns the process exit code.
pub fn run(command: Command) -> i32 {
    match command {
        Command::Inventory { json } => print_inventory(json),
        Command::Snapshot {
            interval,
            count,
            json,
        } => print_snapshot(interval, count, json),
        Command::Metrics => print_metrics(),
        Command::Collectors => print_collectors(),
        Command::Doctor {
            json,
            profile,
            database,
        } => return print_doctor(json, profile, database),
        Command::Smart { device } => return print_smart(&device),
        Command::Replay {
            scenario,
            compare,
            json,
        } => return run_replay(scenario, compare, json),
        Command::Evidence { file, format } => return run_evidence(&file, format),
        Command::EvidenceSign {
            file,
            key,
            output,
            json,
        } => return run_evidence_sign(&file, &key, &output, json),
        Command::EvidenceVerify {
            file,
            trusted_key,
            json,
        } => return run_evidence_verify(&file, &trusted_key, json),
        Command::Profile { command } => return run_profile(command),
        Command::Trend {
            database,
            limit,
            json,
        } => return run_trend(database, limit, json),
        Command::Timeline {
            database,
            from,
            to,
            limit,
            json,
        } => return run_timeline(database, from, to, limit, json),
        Command::Evaluate { json } => return run_evaluate(json),
        Command::Diagnose { database, json } => return run_diagnose(database, json),
        Command::Configuration { command } => return run_configuration(command),
        Command::Backup { command } => return run_backup(command),
        Command::Exchange { command } => return run_exchange(command),
        Command::Campaign { command } => return run_campaign(command),
        Command::Hypothesis { command } => return run_hypothesis(command),
        Command::Acceptance { profile, step } => return run_acceptance(&profile, step),
    }
    0
}

/// Marker required inside a profile used by the acceptance mode.
pub const ACCEPTANCE_MARKER: &str = ".hardwarescope-acceptance";

/// The acceptance mode is deliberately narrow: it requires an explicit
/// environment gate and a marked profile, and only performs the fixed
/// operations below.
pub fn run_acceptance(profile: &std::path::Path, step: AcceptanceStep) -> i32 {
    if std::env::var("HARDWARESCOPE_ACCEPTANCE").as_deref() != Ok("1") {
        eprintln!("acceptance mode requires HARDWARESCOPE_ACCEPTANCE=1");
        return 2;
    }
    let profile = match std::fs::canonicalize(profile) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("invalid profile directory: {error}");
            return 2;
        }
    };
    if !profile.join(ACCEPTANCE_MARKER).is_file() {
        eprintln!("profile is not marked for acceptance testing");
        return 2;
    }
    let result = match step {
        AcceptanceStep::Write => write_acceptance(&profile),
        AcceptanceStep::Read => read_acceptance(&profile),
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("acceptance failed: {error}");
            1
        }
    }
}

fn write_acceptance(profile: &std::path::Path) -> Result<(), String> {
    use hardwarescope::config::{Language, Settings, ThemePreference};

    let settings = Settings {
        theme: ThemePreference::Light,
        language: Language::Romanian,
        favorite_sensors: vec!["acceptance.sensor".to_string()],
        hidden_sensors: vec!["acceptance.hidden".to_string()],
        recording_record_all: false,
        recording_metrics: vec!["cpu.usage.total".to_string()],
        ..Settings::default()
    };
    settings
        .save_to(&profile.join("settings.json"))
        .map_err(|error| error.to_string())?;

    let mut storage = hardwarescope::storage::Storage::open(&profile.join("hardwarescope.sqlite3"))
        .map_err(|error| error.to_string())?;
    let session = storage
        .start_session("acceptance", 1_000, 1_000)
        .map_err(|error| error.to_string())?;
    storage
        .insert_samples(
            session,
            &[
                hardwarescope::storage::SampleRow {
                    metric_id: "cpu.usage.total".to_string(),
                    timestamp_ms: 1_000,
                    value: Some(12.5),
                },
                hardwarescope::storage::SampleRow {
                    metric_id: "memory.used".to_string(),
                    timestamp_ms: 1_000,
                    value: Some(2_048.0),
                },
            ],
        )
        .map_err(|error| error.to_string())?;
    storage
        .finish_session(
            session,
            hardwarescope::storage::SessionStatus::Completed,
            2_000,
        )
        .map_err(|error| error.to_string())?;
    storage
        .save_benchmark(
            1_000,
            "cpu_integer",
            "{\"threads\":1}",
            "{\"throughput\":1.0}",
        )
        .map_err(|error| error.to_string())?;
    println!("acceptance write complete");
    Ok(())
}

fn read_acceptance(profile: &std::path::Path) -> Result<(), String> {
    use hardwarescope::config::{Language, Settings, ThemePreference};

    let settings = Settings::load_from(&profile.join("settings.json"));
    let storage =
        hardwarescope::storage::Storage::open_read_only(&profile.join("hardwarescope.sqlite3"))
            .map_err(|error| error.to_string())?;
    let sessions = storage.sessions().map_err(|error| error.to_string())?;
    let samples = storage
        .session_samples(sessions.first().map(|session| session.id).unwrap_or(0))
        .map_err(|error| error.to_string())?;
    let benchmarks = storage.benchmarks().map_err(|error| error.to_string())?;

    let checks = [
        ("theme", settings.theme == ThemePreference::Light),
        ("language", settings.language == Language::Romanian),
        (
            "favorite",
            settings.favorite_sensors == vec!["acceptance.sensor".to_string()],
        ),
        (
            "hidden",
            settings.hidden_sensors == vec!["acceptance.hidden".to_string()],
        ),
        (
            "selection",
            settings.recording_metrics == vec!["cpu.usage.total".to_string()],
        ),
        ("record_all", !settings.recording_record_all),
        (
            "session",
            sessions.len() == 1 && sessions[0].label == "acceptance",
        ),
        (
            "status",
            sessions.first().map(|session| session.status)
                == Some(hardwarescope::storage::SessionStatus::Completed),
        ),
        (
            "samples",
            samples.len() == 2 && samples[0].value == Some(12.5),
        ),
        (
            "benchmarks",
            benchmarks.len() == 1 && benchmarks[0].workload == "cpu_integer",
        ),
    ];
    let summary = serde_json::json!({
        "checks": checks.iter().map(|(name, passed)| serde_json::json!({"name": name, "passed": passed})).collect::<Vec<_>>(),
        "sessions": sessions.len(),
        "samples": samples.len(),
        "benchmarks": benchmarks.len(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).unwrap_or_default()
    );
    if checks.iter().all(|(_, passed)| *passed) {
        Ok(())
    } else {
        Err("one or more persisted values did not survive the restart".to_string())
    }
}
