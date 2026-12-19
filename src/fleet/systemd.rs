//! Optional read-only systemd service monitoring.
//!
//! Only explicitly configured units are queried. The agent runs
//! `systemctl show` with a fixed property list, a timeout and bounded output;
//! it never invokes start/stop/restart/enable/disable, never edits unit files
//! and never reads the journal. This is documented as an opt-in capability
//! because systemd exposes unit state primarily through a manager API rather
//! than a stable plain file.
//!
//! Unit names are validated, and no shell is involved, so configuration
//! cannot become command execution.

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::protocol::ServiceObservation;
use crate::model::availability::Availability;

/// Maximum bytes read from `systemctl show`.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
/// Properties requested from systemd.
pub const PROPERTIES: &[&str] = &[
    "Id",
    "LoadState",
    "ActiveState",
    "SubState",
    "ActiveEnterTimestampMonotonic",
    "InactiveEnterTimestampMonotonic",
    "MainPID",
    "MemoryCurrent",
    "CPUUsageNSec",
    "NRestarts",
    "Result",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemdReport {
    pub availability: Availability,
    pub detail: String,
    pub units: usize,
}

/// Validate a systemd unit name before it is passed as a separate argument.
pub fn valid_unit(unit: &str) -> bool {
    !unit.is_empty()
        && !unit.starts_with('-')
        && unit.len() <= 128
        && unit
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@' | b':'))
}

/// Parse `systemctl show` key=value output into one observation.
pub fn parse_show_output(
    requested_unit: &str,
    output: &str,
    now_ms: u64,
    boot_time_ms: Option<u64>,
) -> Option<ServiceObservation> {
    let mut properties = BTreeMap::new();
    for line in output.lines() {
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if PROPERTIES.contains(&key) {
                properties.insert(key.to_string(), value.trim().to_string());
            }
        }
    }
    let unit = properties
        .get("Id")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| requested_unit.to_string());
    if !valid_unit(&unit) {
        return None;
    }
    let load_state = properties.get("LoadState").cloned().unwrap_or_default();
    let active_state = properties.get("ActiveState").cloned().unwrap_or_default();
    let sub_state = properties.get("SubState").cloned().unwrap_or_default();
    if load_state.is_empty() || active_state.is_empty() {
        return None;
    }
    let result = properties
        .get("Result")
        .map(String::as_str)
        .unwrap_or("success");
    let failed = active_state == "failed" || (!result.is_empty() && result != "success");
    Some(ServiceObservation {
        unit,
        load_state,
        active_state,
        sub_state,
        active_enter_ms: monotonic_to_wall(
            properties.get("ActiveEnterTimestampMonotonic"),
            now_ms,
            boot_time_ms,
        ),
        inactive_enter_ms: monotonic_to_wall(
            properties.get("InactiveEnterTimestampMonotonic"),
            now_ms,
            boot_time_ms,
        ),
        main_pid: properties
            .get("MainPID")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|pid| *pid > 0),
        memory_bytes: properties
            .get("MemoryCurrent")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value != u64::MAX),
        cpu_nanoseconds: properties
            .get("CPUUsageNSec")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value != u64::MAX),
        n_restarts: properties
            .get("NRestarts")
            .and_then(|value| value.parse::<u64>().ok()),
        failed,
        observed_at_ms: now_ms,
    })
}

/// Convert a monotonic microsecond timestamp to wall-clock milliseconds.
fn monotonic_to_wall(
    value: Option<&String>,
    now_ms: u64,
    boot_time_ms: Option<u64>,
) -> Option<u64> {
    let micros: u64 = value?.parse().ok()?;
    if micros == 0 {
        return None;
    }
    let boot = boot_time_ms?;
    Some(boot.saturating_add(micros / 1_000).min(now_ms))
}

/// Read the system boot time in wall-clock milliseconds from `/proc/uptime`.
pub fn boot_time_ms(now_ms: u64) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    let uptime_s: f64 = text.split_whitespace().next()?.parse().ok()?;
    if !uptime_s.is_finite() || uptime_s < 0.0 {
        return None;
    }
    Some(now_ms.saturating_sub((uptime_s * 1000.0) as u64))
}

/// Collect the configured units. Bounded to 256 units and a per-unit timeout.
pub fn collect(units: &[String], timeout: Duration) -> (Vec<ServiceObservation>, SystemdReport) {
    if units.is_empty() {
        return (
            Vec::new(),
            SystemdReport {
                availability: Availability::Disabled,
                detail: "no units configured".into(),
                units: 0,
            },
        );
    }
    let now = super::protocol::now_ms();
    let boot = boot_time_ms(now);
    let mut observations = Vec::new();
    let mut failures = 0usize;
    let mut permission = false;
    for unit in units.iter().take(256) {
        if !valid_unit(unit) {
            failures += 1;
            continue;
        }
        match show_unit(unit, timeout) {
            Ok(output) => match parse_show_output(unit, &output, now, boot) {
                Some(observation) => observations.push(observation),
                None => failures += 1,
            },
            Err(ShowError::Permission) => permission = true,
            Err(_) => failures += 1,
        }
    }
    let availability = if permission {
        Availability::PermissionRestricted
    } else if failures > 0 {
        Availability::TemporarilyUnavailable
    } else {
        Availability::Available
    };
    let detail = if permission {
        "systemd manager access is denied".to_string()
    } else if failures > 0 {
        format!("{failures} unit query/queries failed")
    } else {
        format!("{} unit(s) observed read-only", observations.len())
    };
    let unit_count = observations.len();
    (
        observations,
        SystemdReport {
            availability,
            detail,
            units: unit_count,
        },
    )
}

enum ShowError {
    Unavailable,
    Permission,
    Timeout,
    Failed,
}

fn show_unit(unit: &str, timeout: Duration) -> Result<String, ShowError> {
    let property_list = PROPERTIES.join(",");
    let mut child = Command::new("systemctl")
        .arg("show")
        .arg("--no-pager")
        .arg(format!("--property={property_list}"))
        .arg(unit)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::PermissionDenied => ShowError::Permission,
            std::io::ErrorKind::NotFound => ShowError::Unavailable,
            _ => ShowError::Failed,
        })?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut output = String::new();
                if let Some(stdout) = child.stdout.take() {
                    let mut bytes = Vec::new();
                    let _ = stdout.take(MAX_OUTPUT_BYTES as u64).read_to_end(&mut bytes);
                    output = String::from_utf8_lossy(&bytes).to_string();
                }
                if !status.success() {
                    return Err(ShowError::Failed);
                }
                return Ok(output);
            }
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ShowError::Timeout);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Err(ShowError::Failed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
Id=nginx.service
LoadState=loaded
ActiveState=active
SubState=running
ActiveEnterTimestampMonotonic=5000000
InactiveEnterTimestampMonotonic=0
MainPID=4242
MemoryCurrent=1048576
CPUUsageNSec=123456
NRestarts=2
Result=success
Unexpected=ignored
";

    #[test]
    fn parses_bounded_properties() {
        let observation = parse_show_output("nginx.service", FIXTURE, 10_000, Some(9_000)).unwrap();
        assert_eq!(observation.unit, "nginx.service");
        assert_eq!(observation.active_state, "active");
        assert_eq!(observation.sub_state, "running");
        assert_eq!(observation.main_pid, Some(4242));
        assert_eq!(observation.memory_bytes, Some(1_048_576));
        assert_eq!(observation.n_restarts, Some(2));
        assert!(!observation.failed);
        assert_eq!(observation.active_enter_ms, Some(10_000));
    }

    #[test]
    fn failed_units_are_marked() {
        let output = "Id=broken.service\nLoadState=loaded\nActiveState=failed\nSubState=failed\nResult=exit-code\n";
        let observation = parse_show_output("broken.service", output, 10, Some(0)).unwrap();
        assert!(observation.failed);
    }

    #[test]
    fn malformed_or_missing_output_is_rejected() {
        assert!(parse_show_output("x.service", "garbage", 1, None).is_none());
        assert!(parse_show_output("x.service", "Id=x.service\n", 1, None).is_none());
    }

    #[test]
    fn unit_names_cannot_inject_arguments() {
        assert!(valid_unit("nginx.service"));
        assert!(valid_unit("getty@tty1.service"));
        for bad in [
            "",
            "nginx.service; rm -rf /",
            "--now",
            "unit with space",
            "$(id)",
            "`id`",
            "|sh",
        ] {
            assert!(!valid_unit(bad), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn monotonic_conversion_is_bounded_by_now() {
        let value = Some("999999999999".to_string());
        assert_eq!(
            monotonic_to_wall(value.as_ref(), 1_000, Some(0)),
            Some(1_000)
        );
        assert_eq!(monotonic_to_wall(value.as_ref(), 1_000, None), None);
    }

    #[test]
    fn empty_selection_is_disabled_not_an_error() {
        let (units, report) = collect(&[], Duration::from_millis(100));
        assert!(units.is_empty());
        assert_eq!(report.availability, Availability::Disabled);
    }
}
