//! Optional read-only storage health through trusted system tools.
//!
//! Primary: `smartctl -j -H -A -n standby,0 <device>` (never wakes a standby
//! drive). Fallback when smartctl is absent: `nvme smart-log -o json <device>`.
//!
//! Execution uses absolute trusted paths, explicit argument arrays, a cleared
//! environment, a bounded timeout, bounded output and our own child-process
//! cleanup. No self-test, no administrative command and no elevation is ever
//! requested.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::model::devices::{SmartAttribute, SmartData};
use crate::model::{Availability, unix_millis};
use crate::platform::linux::system::sanitize_text;

/// NVMe data units are 1000 × 512 bytes (NVMe specification).
pub const NVME_DATA_UNIT_BYTES: u64 = 512_000;
/// Maximum captured stdout/stderr per tool invocation.
pub const MAX_TOOL_OUTPUT: usize = 1024 * 1024;
/// Query timeout; SMART data should answer quickly or not at all.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(5);

fn smartctl_path() -> Option<PathBuf> {
    [
        "/usr/sbin/smartctl",
        "/usr/bin/smartctl",
        "/sbin/smartctl",
        "/bin/smartctl",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

fn nvme_path() -> Option<PathBuf> {
    ["/usr/sbin/nvme", "/usr/bin/nvme", "/sbin/nvme", "/bin/nvme"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

/// Refuse anything that is not an existing block device under `/dev`, with no
/// traversal components.
pub fn validate_block_device(device: &str) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt as _;
    let path = Path::new(device);
    if !path.starts_with("/dev") {
        return Err("device must be an absolute path under /dev".to_string());
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("device path may not contain '..'".to_string());
    }
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("cannot stat device: {error}"))?;
    if !metadata.file_type().is_block_device() {
        return Err("path is not a block device".to_string());
    }
    Ok(())
}

struct ToolOutput {
    status: Option<ExitStatus>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
    cancelled: bool,
}

fn read_bounded(mut reader: impl Read) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                // Keep reading after the cap so the child never blocks on a
                // full pipe, but stop growing our buffer.
                let remaining = MAX_TOOL_OUTPUT.saturating_sub(output.len());
                if remaining > 0 {
                    output.extend_from_slice(&buffer[..count.min(remaining)]);
                }
            }
        }
    }
    output
}

/// Terminate only the process group created for this child.
fn kill_child_group(child: &mut Child) {
    let pid = child.id() as i32;
    // SAFETY: the child was spawned with `process_group(0)`, so `-pid` names
    // exactly its own group. No unrelated process is signalled.
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn join_reader(
    receiver: std::sync::mpsc::Receiver<Vec<u8>>,
    handle: std::thread::JoinHandle<()>,
) -> Vec<u8> {
    match receiver.recv_timeout(Duration::from_millis(500)) {
        Ok(data) => {
            let _ = handle.join();
            data
        }
        // A descendant may still hold the inherited pipe. The reader thread
        // is detached rather than blocking application shutdown forever.
        Err(_) => Vec::new(),
    }
}

fn run_tool(
    tool: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> ToolOutput {
    use std::os::unix::process::CommandExt as _;

    let child = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .env("LC_ALL", "C")
        // Own process group so a timeout can terminate descendants too.
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            return ToolOutput {
                status: None,
                stdout: Vec::new(),
                stderr: error.to_string().into_bytes(),
                timed_out: false,
                cancelled: false,
            };
        }
    };
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    let stdout_handle = child.stdout.take().map(|pipe| {
        std::thread::spawn(move || {
            let _ = stdout_tx.send(read_bounded(pipe));
        })
    });
    let stderr_handle = child.stderr.take().map(|pipe| {
        std::thread::spawn(move || {
            let _ = stderr_tx.send(read_bounded(pipe));
        })
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            cancelled = true;
            kill_child_group(&mut child);
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_child_group(&mut child);
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };
    let stdout = stdout_handle
        .map(|handle| join_reader(stdout_rx, handle))
        .unwrap_or_default();
    let stderr = stderr_handle
        .map(|handle| join_reader(stderr_rx, handle))
        .unwrap_or_default();
    ToolOutput {
        status,
        stdout,
        stderr,
        timed_out,
        cancelled,
    }
}

fn field_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|field| {
        field
            .as_u64()
            .or_else(|| field.as_f64().map(|number| number as u64))
            .or_else(|| field.as_str().and_then(|text| text.trim().parse().ok()))
    })
}

fn nested_u64(value: &Value, path: &[&str]) -> Option<u64> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current
        .as_u64()
        .or_else(|| current.as_f64().map(|number| number as u64))
        .or_else(|| current.as_str().and_then(|text| text.trim().parse().ok()))
}

fn nested_bool(value: &Value, path: &[&str]) -> Option<bool> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_bool()
}

fn nested_string(value: &Value, path: &[&str]) -> Option<String> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str().map(sanitize_text)
}

fn looks_like_permission_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("permission denied")
        || lower.contains("operation not permitted")
        || lower.contains("must be root")
        || lower.contains("requires root")
}

fn looks_like_standby(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("standby") || lower.contains("sleep mode")
}

/// Interpret smartctl's exit-status bitmask. Non-zero is not automatically an
/// execution failure: several bits describe disk health.
pub fn interpret_exit_status(code: i32) -> Vec<&'static str> {
    let bits = [
        (1, "command line was invalid"),
        (2, "device open failed or SMART data was unavailable"),
        (4, "a SMART command failed"),
        (8, "the disk is failing"),
        (16, "a pre-fail attribute is below its threshold"),
        (32, "the overall health assessment failed"),
        (64, "the device error log contains records"),
        (128, "the self-test log contains errors"),
    ];
    bits.iter()
        .filter(|(bit, _)| code & bit != 0)
        .map(|(_, message)| *message)
        .collect()
}

/// Parse `smartctl -j` output. Exit status is interpreted separately from the
/// presence of valid JSON.
pub fn parse_smartctl_json(
    device: &str,
    json_text: &str,
    exit_code: Option<i32>,
    stderr: &str,
    now_ms: u64,
) -> SmartData {
    let mut data = SmartData {
        device: device.to_string(),
        queried_at_ms: now_ms,
        source: "smartctl -j -H -A -n standby,0".to_string(),
        ..Default::default()
    };
    let parsed: Option<Value> = serde_json::from_str(json_text).ok();
    let Some(json) = parsed else {
        data.error = Some(if stderr.trim().is_empty() {
            "smartctl returned no parseable output".to_string()
        } else {
            sanitize_text(stderr)
        });
        data.availability = if looks_like_permission_error(stderr) {
            Availability::PermissionRestricted
        } else if looks_like_standby(stderr) || exit_code.is_none() {
            Availability::TemporarilyUnavailable
        } else {
            Availability::InvalidReading
        };
        return data;
    };

    // smartctl reports permission and open errors as JSON messages with an
    // empty stderr, so both sources are inspected.
    let messages = json
        .get("smartctl")
        .and_then(|smartctl| smartctl.get("messages"))
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message.get("string").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    let combined_messages = format!("{stderr} {messages}");
    let exit_code = exit_code
        .or_else(|| nested_u64(&json, &["smartctl", "exit_status"]).map(|status| status as i32));
    data.transport = nested_string(&json, &["device", "type"]);
    data.health_passed = nested_bool(&json, &["smart_status", "passed"]);
    data.temperature_c = nested_u64(&json, &["temperature", "current"])
        .map(|value| value as f64)
        .or_else(|| {
            nested_u64(&json, &["nvme_smart_health_information_log", "temperature"])
                .map(|value| value as f64)
        });
    data.power_on_hours = nested_u64(&json, &["power_on_time", "hours"]).or_else(|| {
        nested_u64(
            &json,
            &["nvme_smart_health_information_log", "power_on_hours"],
        )
    });
    data.power_cycles = nested_u64(&json, &["power_cycle_count"]).or_else(|| {
        nested_u64(
            &json,
            &["nvme_smart_health_information_log", "power_cycles"],
        )
    });

    if let Some(log) = json.get("nvme_smart_health_information_log") {
        data.critical_warning = field_u64(log, "critical_warning");
        data.available_spare_percent = field_u64(log, "available_spare").map(|value| value as f64);
        data.available_spare_threshold_percent =
            field_u64(log, "available_spare_threshold").map(|value| value as f64);
        data.percentage_used = field_u64(log, "percentage_used").map(|value| value as f64);
        data.unsafe_shutdowns = field_u64(log, "unsafe_shutdowns");
        data.media_errors = field_u64(log, "media_errors");
        data.error_log_entries = field_u64(log, "num_err_log_entries");
        data.host_read_bytes = field_u64(log, "data_units_read")
            .map(|units| units.saturating_mul(NVME_DATA_UNIT_BYTES));
        data.host_written_bytes = field_u64(log, "data_units_written")
            .map(|units| units.saturating_mul(NVME_DATA_UNIT_BYTES));
    }

    if let Some(table) = json
        .get("ata_smart_attributes")
        .and_then(|attributes| attributes.get("table"))
        .and_then(Value::as_array)
    {
        for attribute in table.iter().take(64) {
            let id = attribute.get("id").and_then(Value::as_u64).unwrap_or(0) as u16;
            let raw = attribute.get("raw");
            let raw_value = raw.and_then(|raw| raw.get("value")).and_then(Value::as_u64);
            let raw_string = raw
                .and_then(|raw| raw.get("string"))
                .and_then(Value::as_str)
                .map(sanitize_text);
            let failing = attribute
                .get("when_failed")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty());
            match id {
                // Established ATA SMART attribute semantics only.
                5 => data.reallocated_sectors = raw_value,
                197 => data.pending_sectors = raw_value,
                198 => data.uncorrectable_sectors = raw_value,
                199 => data.interface_crc_errors = raw_value,
                _ => {}
            }
            data.attributes.push(SmartAttribute {
                id,
                name: attribute
                    .get("name")
                    .and_then(Value::as_str)
                    .map(sanitize_text)
                    .unwrap_or_default(),
                value: attribute.get("value").and_then(Value::as_u64),
                worst: attribute.get("worst").and_then(Value::as_u64),
                threshold: attribute.get("thresh").and_then(Value::as_u64),
                raw: raw_string,
                failing,
            });
        }
    }
    if let Some(count) = nested_u64(&json, &["ata_smart_error_log", "summary", "count"]) {
        data.error_log_entries = data.error_log_entries.or(Some(count));
    }

    let has_health_data = data.health_passed.is_some()
        || data.temperature_c.is_some()
        || data.power_on_hours.is_some()
        || data.power_cycles.is_some()
        || data.critical_warning.is_some()
        || data.percentage_used.is_some()
        || data.host_read_bytes.is_some()
        || data.host_written_bytes.is_some()
        || !data.attributes.is_empty();
    if has_health_data {
        data.availability = Availability::Available;
    } else {
        data.availability = if looks_like_permission_error(&combined_messages) {
            Availability::PermissionRestricted
        } else if looks_like_standby(&combined_messages)
            || exit_code.is_some_and(|code| code & 2 != 0)
        {
            Availability::TemporarilyUnavailable
        } else {
            Availability::InvalidReading
        };
        data.error = Some(if combined_messages.trim().is_empty() {
            "smartctl returned no SMART data".to_string()
        } else {
            sanitize_text(&combined_messages)
        });
    }

    if let Some(code) = exit_code {
        for note in interpret_exit_status(code) {
            data.notes.push(note.to_string());
        }
    }
    if let Some(warning) = data.critical_warning
        && warning != 0
    {
        data.notes
            .push(format!("NVMe critical warning bits set: 0x{warning:02x}"));
    }
    if let (Some(spare), Some(threshold)) = (
        data.available_spare_percent,
        data.available_spare_threshold_percent,
    ) && spare < threshold
    {
        data.notes
            .push("Available spare is below the device-reported threshold".to_string());
    }
    data
}

/// Parse `nvme smart-log -o json` output. It has no overall health verdict, so
/// none is invented.
pub fn parse_nvme_json(
    device: &str,
    json_text: &str,
    exit_code: Option<i32>,
    stderr: &str,
    now_ms: u64,
) -> SmartData {
    let mut data = SmartData {
        device: device.to_string(),
        queried_at_ms: now_ms,
        source: "nvme smart-log -o json".to_string(),
        ..Default::default()
    };
    let parsed: Option<Value> = serde_json::from_str(json_text).ok();
    let Some(json) = parsed else {
        data.error = Some(if stderr.trim().is_empty() {
            "nvme-cli returned no parseable output".to_string()
        } else {
            sanitize_text(stderr)
        });
        data.availability = if looks_like_permission_error(stderr) {
            Availability::PermissionRestricted
        } else {
            Availability::InvalidReading
        };
        return data;
    };
    data.availability = Availability::Available;
    data.transport = Some("nvme".to_string());
    data.critical_warning = field_u64(&json, "critical_warning");
    // nvme-cli reports temperature in Kelvin. Only accept a value clearly in
    // the Kelvin range; otherwise the unit is not established and the value is
    // left unavailable rather than misreported.
    data.temperature_c = field_u64(&json, "temperature").and_then(|value| {
        if value >= 200 {
            Some(value as f64 - 273.15)
        } else {
            None
        }
    });
    if field_u64(&json, "temperature").is_some() && data.temperature_c.is_none() {
        data.notes.push(
            "nvme-cli temperature was outside the expected Kelvin range and was not interpreted"
                .to_string(),
        );
    }
    data.available_spare_percent = field_u64(&json, "avail_spare").map(|value| value as f64);
    data.available_spare_threshold_percent =
        field_u64(&json, "spare_thresh").map(|value| value as f64);
    data.percentage_used = field_u64(&json, "percent_used").map(|value| value as f64);
    data.power_on_hours = field_u64(&json, "power_on_hours");
    data.power_cycles = field_u64(&json, "power_cycles");
    data.unsafe_shutdowns = field_u64(&json, "unsafe_shutdowns");
    data.media_errors = field_u64(&json, "media_errors");
    data.error_log_entries = field_u64(&json, "num_err_log_entries");
    data.host_read_bytes =
        field_u64(&json, "data_units_read").map(|units| units.saturating_mul(NVME_DATA_UNIT_BYTES));
    data.host_written_bytes = field_u64(&json, "data_units_written")
        .map(|units| units.saturating_mul(NVME_DATA_UNIT_BYTES));
    if let Some(code) = exit_code
        && code != 0
    {
        data.notes
            .push(format!("nvme-cli exited with status {code}"));
    }
    data.notes.push(
        "nvme-cli reports raw counters, not an overall health verdict; critical warning is shown as-is."
            .to_string(),
    );
    data
}

/// Query one block device. Returns a fully described result in every case.
pub fn query_smart(device: &str) -> SmartData {
    query_smart_with_cancel(device, None)
}

/// Cancellable SMART query used by the application worker.
pub fn query_smart_with_cancel(device: &str, cancel: Option<&AtomicBool>) -> SmartData {
    let now = unix_millis();
    if let Err(error) = validate_block_device(device) {
        return SmartData {
            device: device.to_string(),
            queried_at_ms: now,
            availability: Availability::Unsupported,
            error: Some(error),
            ..Default::default()
        };
    }
    if let Some(tool) = smartctl_path() {
        let output = run_tool(
            &tool,
            &["-j", "-H", "-A", "-n", "standby,0", device],
            TOOL_TIMEOUT,
            cancel,
        );
        if output.cancelled {
            return SmartData {
                device: device.to_string(),
                queried_at_ms: now,
                availability: Availability::TemporarilyUnavailable,
                error: Some("query cancelled".to_string()),
                ..Default::default()
            };
        }
        if output.timed_out {
            return SmartData {
                device: device.to_string(),
                queried_at_ms: now,
                availability: Availability::TemporarilyUnavailable,
                error: Some("smartctl timed out".to_string()),
                ..Default::default()
            };
        }
        let exit_code = output.status.and_then(|status| status.code());
        return parse_smartctl_json(
            device,
            &String::from_utf8_lossy(&output.stdout),
            exit_code,
            &String::from_utf8_lossy(&output.stderr),
            now,
        );
    }
    if let Some(tool) = nvme_path() {
        let output = run_tool(
            &tool,
            &["smart-log", "-o", "json", device],
            TOOL_TIMEOUT,
            cancel,
        );
        if output.cancelled {
            return SmartData {
                device: device.to_string(),
                queried_at_ms: now,
                availability: Availability::TemporarilyUnavailable,
                error: Some("query cancelled".to_string()),
                ..Default::default()
            };
        }
        if output.timed_out {
            return SmartData {
                device: device.to_string(),
                queried_at_ms: now,
                availability: Availability::TemporarilyUnavailable,
                error: Some("nvme-cli timed out".to_string()),
                ..Default::default()
            };
        }
        let exit_code = output.status.and_then(|status| status.code());
        return parse_nvme_json(
            device,
            &String::from_utf8_lossy(&output.stdout),
            exit_code,
            &String::from_utf8_lossy(&output.stderr),
            now,
        );
    }
    SmartData {
        device: device.to_string(),
        queried_at_ms: now,
        availability: Availability::Unsupported,
        error: Some("neither smartctl nor nvme-cli is installed".to_string()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NVME_HEALTHY: &str = include_str!("../../../tests/fixtures/smart/nvme_healthy.json");
    const NVME_DEGRADED: &str = include_str!("../../../tests/fixtures/smart/nvme_degraded.json");
    const SATA_HEALTHY: &str = include_str!("../../../tests/fixtures/smart/sata_healthy.json");
    const SATA_DEGRADED: &str = include_str!("../../../tests/fixtures/smart/sata_degraded.json");
    const NVME_CLI: &str = include_str!("../../../tests/fixtures/smart/nvme_cli.json");
    const NVME_PERMISSION: &str =
        include_str!("../../../tests/fixtures/smart/nvme_permission.json");

    #[test]
    fn healthy_nvme_is_parsed_with_documented_data_units() {
        let data = parse_smartctl_json("/dev/nvme0n1", NVME_HEALTHY, Some(0), "", 1);
        assert_eq!(data.availability, Availability::Available);
        assert_eq!(data.health_passed, Some(true));
        assert_eq!(data.transport.as_deref(), Some("nvme"));
        assert_eq!(data.temperature_c, Some(41.0));
        assert_eq!(data.power_on_hours, Some(1234));
        assert_eq!(data.power_cycles, Some(42));
        assert_eq!(data.available_spare_percent, Some(100.0));
        assert_eq!(data.percentage_used, Some(3.0));
        assert_eq!(data.media_errors, Some(0));
        assert_eq!(data.critical_warning, Some(0));
        // 1000 data units * 512000 bytes, not 1000 * 512 and not NAND writes.
        assert_eq!(data.host_written_bytes, Some(512_000_000));
        assert_eq!(data.host_read_bytes, Some(256_000_000));
    }

    #[test]
    fn degraded_nvme_keeps_data_and_reports_failure() {
        let data = parse_smartctl_json("/dev/nvme0n1", NVME_DEGRADED, Some(32 | 64), "", 1);
        assert_eq!(
            data.availability,
            Availability::Available,
            "failing disks still have data"
        );
        assert_eq!(data.health_passed, Some(false));
        assert_eq!(data.percentage_used, Some(87.0));
        assert_eq!(data.available_spare_percent, Some(5.0));
        assert_eq!(data.media_errors, Some(12));
        assert!(
            data.notes
                .iter()
                .any(|note| note.contains("health assessment failed"))
        );
        assert!(data.notes.iter().any(|note| note.contains("error log")));
        assert!(
            data.notes
                .iter()
                .any(|note| note.contains("below the device-reported threshold"))
        );
    }

    #[test]
    fn ata_attributes_use_established_ids_only() {
        let data = parse_smartctl_json("/dev/sda", SATA_HEALTHY, Some(0), "", 1);
        assert_eq!(data.health_passed, Some(true));
        assert_eq!(data.reallocated_sectors, Some(0));
        assert_eq!(data.pending_sectors, Some(0));
        assert_eq!(data.interface_crc_errors, Some(0));
        assert!(!data.attributes.is_empty());
        assert!(data.attributes.iter().any(|attribute| attribute.id == 194));
    }

    #[test]
    fn degraded_ata_attributes_are_mapped() {
        let data = parse_smartctl_json("/dev/sda", SATA_DEGRADED, Some(8 | 16), "", 1);
        assert_eq!(data.health_passed, Some(false));
        assert_eq!(data.reallocated_sectors, Some(8));
        assert_eq!(data.pending_sectors, Some(2));
        assert_eq!(data.uncorrectable_sectors, Some(1));
        assert_eq!(data.interface_crc_errors, Some(42));
        assert!(data.attributes.iter().any(|attribute| attribute.failing));
    }

    #[test]
    fn malformed_output_is_invalid_not_empty_success() {
        let data = parse_smartctl_json("/dev/sda", "not json", Some(0), "", 1);
        assert_eq!(data.availability, Availability::InvalidReading);
        assert!(data.health_passed.is_none());
        assert!(data.error.is_some());
    }

    #[test]
    fn permission_failures_are_distinguished_from_other_errors() {
        let denied = parse_smartctl_json(
            "/dev/nvme0n1",
            "",
            Some(2),
            "Smartctl open device: /dev/nvme0n1 failed: Permission denied",
            1,
        );
        assert_eq!(denied.availability, Availability::PermissionRestricted);
        assert_eq!(denied.health_passed, None);

        let standby = parse_smartctl_json("/dev/sda", "", Some(2), "Device is in STANDBY mode", 1);
        assert_eq!(standby.availability, Availability::TemporarilyUnavailable);

        let broken = parse_smartctl_json("/dev/sda", "", Some(2), "unknown failure", 1);
        assert_eq!(broken.availability, Availability::InvalidReading);
    }

    #[test]
    fn json_without_health_data_is_not_marked_available() {
        // Real smartctl shape when the device cannot be opened: valid JSON,
        // exit status 2, the reason only in JSON messages.
        let data = parse_smartctl_json("/dev/nvme0n1", NVME_PERMISSION, Some(2), "", 1);
        assert_eq!(data.availability, Availability::PermissionRestricted);
        assert!(data.health_passed.is_none());
        assert!(
            data.error
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .contains("permission")
        );
        // The embedded exit_status is used when the caller has no code.
        let again = parse_smartctl_json("/dev/nvme0n1", NVME_PERMISSION, None, "", 1);
        assert_eq!(again.availability, Availability::PermissionRestricted);
    }

    #[test]
    fn exit_status_bitmask_is_not_treated_as_plain_failure() {
        assert!(interpret_exit_status(0).is_empty());
        let bits = interpret_exit_status(2 | 8 | 64);
        assert_eq!(bits.len(), 3);
        assert!(bits[0].contains("device open"));
        assert!(bits[1].contains("failing"));
        assert!(bits[2].contains("error log"));
        // Bit 0 is a command-line error, distinct from disk health.
        assert!(interpret_exit_status(1)[0].contains("command line"));
    }

    #[test]
    fn nvme_cli_fallback_never_invents_a_health_verdict() {
        let data = parse_nvme_json("/dev/nvme0", NVME_CLI, Some(0), "", 1);
        assert_eq!(data.availability, Availability::Available);
        assert_eq!(data.health_passed, None);
        assert_eq!(data.percentage_used, Some(12.0));
        assert!(
            (data.temperature_c.unwrap() - 44.85).abs() < 1e-9,
            "318 K = 44.85 C"
        );
        assert_eq!(data.host_written_bytes, Some(2_000 * NVME_DATA_UNIT_BYTES));
        assert!(
            data.notes
                .iter()
                .any(|note| note.contains("not an overall health verdict"))
        );
    }

    #[test]
    fn bounded_output_discards_the_excess() {
        let data = vec![b'x'; MAX_TOOL_OUTPUT + 4096];
        let output = read_bounded(std::io::Cursor::new(data));
        assert_eq!(output.len(), MAX_TOOL_OUTPUT);
    }

    #[test]
    fn tool_timeout_kills_the_owned_process_group() {
        let started = Instant::now();
        let output = run_tool(
            Path::new("/bin/sleep"),
            &["10"],
            Duration::from_millis(100),
            None,
        );
        assert!(output.timed_out);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn tool_cancellation_is_honored() {
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let output = run_tool(
            Path::new("/bin/sleep"),
            &["10"],
            Duration::from_secs(5),
            Some(&cancel),
        );
        assert!(output.cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn successful_tool_output_is_captured() {
        let output = run_tool(
            Path::new("/bin/echo"),
            &["hello"],
            Duration::from_secs(2),
            None,
        );
        assert!(output.status.is_some());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }

    #[test]
    fn device_validation_refuses_unsafe_paths() {
        assert!(validate_block_device("/etc/passwd").is_err());
        assert!(validate_block_device("/dev/../etc/passwd").is_err());
        assert!(validate_block_device("/dev/definitely-not-a-device").is_err());
    }
}
