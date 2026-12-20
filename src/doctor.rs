//! Bounded, privacy-conscious local support report.
//!
//! The report answers "what is this build, what can it read on this machine,
//! and is the local profile healthy?" without spawning tools, reading
//! credentials or exporting host-identifying paths. It is a diagnostic
//! snapshot, not a hardware certification: an interface being present does not
//! mean every metric behind it is available.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{self, Settings};
use crate::exchange;
use crate::storage::Storage;

/// Read-only kernel/userspace interfaces examined by the collectors.
///
/// The same list backs `hardwarescope collectors` and the support report so
/// the two cannot drift.
pub const COLLECTOR_INTERFACES: &[(&str, &str)] = &[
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
    ("/var/run/docker.sock", "Docker read-only API (optional)"),
];

/// Known capability limits that are expected on some machines and are not
/// application failures.
pub const KNOWN_LIMITATIONS: &[&str] = &[
    "Privileged ACPI/SMBIOS collection is not requested; restricted data is reported as unavailable.",
    "SMART/NVMe health needs device permissions and is optional; it is never obtained by weakening permissions.",
    "NVIDIA telemetry needs the driver and is opt-in so a suspended GPU is not woken.",
    "Docker monitoring needs read access to the Docker socket and is opt-in.",
    "Multi-machine HA acceptance requires an authorized deployment environment and is not performed locally.",
    "Licensing, production signing and public distribution are owner decisions and are not part of this build.",
];

#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub exchange_schema: &'static str,
    pub exchange_contract_version: u32,
    pub exchange_contract_minor: u32,
    pub exchange_max_bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildInfo {
    pub desktop_feature: bool,
    pub gpu_compute_feature: bool,
    pub os: &'static str,
    pub architecture: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectorStatus {
    pub path: &'static str,
    pub purpose: &'static str,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsInfo {
    /// `missing`, `valid` or `invalid`.
    pub status: &'static str,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatabaseInfo {
    pub present: bool,
    pub bytes: u64,
    pub schema_version: Option<u32>,
    /// `ok`, `missing`, `error` or `unsupported`.
    pub integrity: &'static str,
    pub detail: Option<String>,
    pub sessions: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SupportReport {
    pub app: AppInfo,
    pub build: BuildInfo,
    pub settings: SettingsInfo,
    pub database: DatabaseInfo,
    pub collectors: Vec<CollectorStatus>,
    pub limitations: Vec<&'static str>,
}

fn settings_info(profile: &Path) -> SettingsInfo {
    let path = profile.join("settings.json");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SettingsInfo {
                status: "missing",
                error: None,
            };
        }
        Err(error) => {
            return SettingsInfo {
                status: "invalid",
                error: Some(error.to_string()),
            };
        }
    };
    if !metadata.is_file() {
        return SettingsInfo {
            status: "invalid",
            error: Some("settings path is not a regular file".to_string()),
        };
    }
    if metadata.len() > 4 * 1024 * 1024 {
        return SettingsInfo {
            status: "invalid",
            error: Some("settings file is larger than the allowed 4 MiB".to_string()),
        };
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return SettingsInfo {
                status: "invalid",
                error: Some(error.to_string()),
            };
        }
    };
    match serde_json::from_slice::<Settings>(&bytes) {
        Ok(mut settings) => {
            settings.validate();
            SettingsInfo {
                status: "valid",
                error: None,
            }
        }
        Err(error) => SettingsInfo {
            status: "invalid",
            error: Some(error.to_string()),
        },
    }
}

fn database_info(path: &Path) -> DatabaseInfo {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => {
            return DatabaseInfo {
                present: false,
                bytes: 0,
                schema_version: None,
                integrity: "missing",
                detail: None,
                sessions: None,
            };
        }
    };
    match Storage::open_read_only(path) {
        Ok(storage) => {
            let schema = storage.schema_version().ok();
            let (integrity, detail) = match storage.integrity_check() {
                Ok(()) => ("ok", None),
                Err(error) => ("error", Some(error.to_string())),
            };
            let sessions = storage
                .sessions_page(1, 0, &crate::storage::SessionFilter::default())
                .ok()
                .map(|page| page.total);
            DatabaseInfo {
                present: true,
                bytes: storage.usage_bytes(),
                schema_version: schema,
                integrity,
                detail,
                sessions,
            }
        }
        Err(error) => DatabaseInfo {
            present: true,
            bytes: metadata.len(),
            schema_version: None,
            integrity: "unsupported",
            detail: Some(error.to_string()),
            sessions: None,
        },
    }
}

/// Build the support report for an explicit profile and database path.
///
/// Nothing outside those two paths is read, and neither path is included in
/// the report.
pub fn build_report(profile: &Path, database: &Path) -> SupportReport {
    SupportReport {
        app: AppInfo {
            name: "HardwareScope",
            version: crate::VERSION,
            exchange_schema: exchange::SCHEMA,
            exchange_contract_version: exchange::CONTRACT_VERSION,
            exchange_contract_minor: exchange::CONTRACT_MINOR,
            exchange_max_bytes: exchange::MAX_BYTES,
        },
        build: BuildInfo {
            desktop_feature: cfg!(feature = "desktop"),
            gpu_compute_feature: cfg!(feature = "gpu-compute"),
            os: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
        },
        settings: settings_info(profile),
        database: database_info(database),
        collectors: COLLECTOR_INTERFACES
            .iter()
            .map(|(path, purpose)| CollectorStatus {
                path,
                purpose,
                available: Path::new(path).exists(),
            })
            .collect(),
        limitations: KNOWN_LIMITATIONS.to_vec(),
    }
}

/// Build a report for the active profile directory.
pub fn build_default_report(database: Option<&Path>) -> SupportReport {
    let profile = config::profile_dir();
    let database = database
        .map(PathBuf::from)
        .unwrap_or_else(config::database_path);
    build_report(&profile, &database)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_profile_is_reported_without_failure() {
        let dir = tempfile::tempdir().unwrap();
        let report = build_report(dir.path(), &dir.path().join("absent.sqlite3"));
        assert_eq!(report.app.version, crate::VERSION);
        assert_eq!(report.settings.status, "missing");
        assert!(!report.database.present);
        assert_eq!(report.database.integrity, "missing");
        assert!(!report.collectors.is_empty());
        assert!(
            report
                .collectors
                .iter()
                .all(|entry| entry.path.starts_with('/'))
        );
        // The report must not leak the profile location.
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains(&dir.path().display().to_string()));
    }

    #[test]
    fn valid_profile_reports_schema_integrity_and_sessions() {
        let dir = tempfile::tempdir().unwrap();
        Settings::default()
            .save_to(&dir.path().join("settings.json"))
            .unwrap();
        let database = dir.path().join("hardwarescope.sqlite3");
        {
            let mut storage = Storage::open(&database).unwrap();
            storage.start_session("doctor", 1_000, 1_000).unwrap();
        }
        let report = build_report(dir.path(), &database);
        assert_eq!(report.settings.status, "valid");
        assert!(report.database.present);
        assert_eq!(
            report.database.schema_version,
            Some(crate::storage::SCHEMA_VERSION)
        );
        assert_eq!(report.database.integrity, "ok");
        assert_eq!(report.database.sessions, Some(1));
        assert!(report.database.bytes > 0);
    }

    #[test]
    fn corrupt_settings_and_database_are_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{not json").unwrap();
        let database = dir.path().join("hardwarescope.sqlite3");
        std::fs::write(&database, b"not a database").unwrap();
        let report = build_report(dir.path(), &database);
        assert_eq!(report.settings.status, "invalid");
        assert!(report.settings.error.is_some());
        assert!(report.database.present);
        assert_eq!(report.database.integrity, "unsupported");
        assert!(report.database.schema_version.is_none());
    }

    #[test]
    fn future_schema_is_rejected_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("future.sqlite3");
        {
            let _storage = Storage::open(&database).unwrap();
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection.pragma_update(None, "user_version", 99).unwrap();
        }
        let report = build_report(dir.path(), &database);
        assert_eq!(report.database.integrity, "unsupported");
        assert!(report.database.detail.unwrap().contains("99"));
    }
}
