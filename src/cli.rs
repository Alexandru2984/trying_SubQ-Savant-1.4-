//! Minimal headless CLI reusing the same collectors as the GUI. It starts no
//! server and performs no network access.

use std::path::Path;
use std::time::Duration;

use clap::{Parser, Subcommand};
use hardwarescope::inventory::{Sampler, SamplingConfig, collect_inventory};
use hardwarescope::metrics::flatten_snapshot;
use hardwarescope::model::snapshot::Inventory;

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
    /// Query read-only SMART/NVMe health for one block device, e.g. `nvme0n1`.
    Smart {
        /// Device name or absolute /dev path.
        device: String,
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
    let checks = [
        ("/proc/stat", "CPU accounting"),
        ("/proc/meminfo", "memory"),
        ("/proc/diskstats", "storage activity"),
        ("/proc/net/dev", "network activity"),
        ("/proc/loadavg", "load average"),
        ("/sys/class/hwmon", "temperature/fan/voltage sensors"),
        ("/sys/class/thermal", "thermal zones"),
        ("/sys/class/drm", "graphics adapters"),
        ("/sys/class/powercap", "RAPL energy domains"),
        ("/sys/class/power_supply", "battery/AC"),
        ("/sys/class/dmi/id", "DMI firmware inventory"),
        ("/proc/pressure/memory", "memory pressure"),
        ("/proc/driver/nvidia", "NVIDIA driver (NVML)"),
    ];
    println!("Read-only collector interfaces:");
    for (path, label) in checks {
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
        Command::Smart { device } => return print_smart(&device),
    }
    0
}
