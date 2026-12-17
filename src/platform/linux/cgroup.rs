//! Linux cgroup v2 resource usage for a process.
//!
//! Only documented read-only files are read: `memory.current`, `memory.max`,
//! `cpu.stat`, `io.stat` and the `*.pressure` files. Nothing is written and no
//! cgroup is created or modified.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::Availability;
use crate::platform::linux::memory::parse_pressure;
use crate::platform::linux::sysfs::read_attr;

/// Default cgroup v2 mount point.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuStat {
    pub usage_usec: Option<u64>,
    pub user_usec: Option<u64>,
    pub system_usec: Option<u64>,
    pub nr_periods: Option<u64>,
    pub nr_throttled: Option<u64>,
    pub throttled_usec: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CgroupInfo {
    /// Cgroup v2 path from `/proc/<pid>/cgroup`, e.g. `/user.slice/...`.
    pub path: Option<String>,
    pub memory_current_bytes: Option<u64>,
    /// `None` when the file reports `max`.
    pub memory_max_bytes: Option<u64>,
    pub cpu: CpuStat,
    pub io_read_bytes: Option<u64>,
    pub io_write_bytes: Option<u64>,
    pub memory_pressure_some_avg10: Option<f64>,
    pub cpu_pressure_some_avg10: Option<f64>,
    pub io_pressure_some_avg10: Option<f64>,
    pub availability: Availability,
}

/// Parse the unified (v2) line `0::/path` from `/proc/<pid>/cgroup`.
pub fn cgroup_path_from_proc(contents: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let rest = line.strip_prefix("0::")?;
        let path = rest.trim();
        (!path.is_empty()).then(|| path.to_string())
    })
}

/// `memory.max` is either a byte count or the literal `max`.
pub fn parse_memory_max(text: &str) -> Option<u64> {
    let text = text.trim();
    if text == "max" {
        None
    } else {
        text.parse().ok()
    }
}

pub fn parse_cpu_stat(contents: &str) -> CpuStat {
    let mut stat = CpuStat::default();
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let Some(key) = fields.next() else { continue };
        let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        match key {
            "usage_usec" => stat.usage_usec = Some(value),
            "user_usec" => stat.user_usec = Some(value),
            "system_usec" => stat.system_usec = Some(value),
            "nr_periods" => stat.nr_periods = Some(value),
            "nr_throttled" => stat.nr_throttled = Some(value),
            "throttled_usec" => stat.throttled_usec = Some(value),
            _ => {}
        }
    }
    stat
}

/// Sum `rbytes`/`wbytes` across every device line in `io.stat`.
pub fn parse_io_stat(contents: &str) -> (Option<u64>, Option<u64>) {
    let mut read = 0u64;
    let mut write = 0u64;
    let mut saw_read = false;
    let mut saw_write = false;
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let Some(_device) = fields.next() else {
            continue;
        };
        for field in fields {
            if let Some(value) = field
                .strip_prefix("rbytes=")
                .and_then(|v| v.parse::<u64>().ok())
            {
                read = read.saturating_add(value);
                saw_read = true;
            } else if let Some(value) = field
                .strip_prefix("wbytes=")
                .and_then(|v| v.parse::<u64>().ok())
            {
                write = write.saturating_add(value);
                saw_write = true;
            }
        }
    }
    (saw_read.then_some(read), saw_write.then_some(write))
}

/// Join a kernel-provided cgroup path under the mount point, rejecting any
/// non-normal component (`..`, absolute escapes, symlink-like segments).
pub fn safe_cgroup_path(root: &Path, relative: &str) -> Option<PathBuf> {
    let trimmed = relative.trim_start_matches('/');
    let candidate = Path::new(trimmed);
    if candidate
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    Some(root.join(candidate))
}

/// Read one cgroup directory. Missing files become `None`; a permission error
/// is reported as `permission_restricted` instead of pretending there is no
/// limit.
pub fn collect_cgroup(root: &Path, relative: &str) -> CgroupInfo {
    let Some(directory) = safe_cgroup_path(root, relative) else {
        return CgroupInfo {
            path: Some(relative.to_string()),
            availability: Availability::InvalidReading,
            ..CgroupInfo::default()
        };
    };
    if !directory.is_dir() {
        return CgroupInfo {
            path: Some(relative.to_string()),
            availability: Availability::Unsupported,
            ..CgroupInfo::default()
        };
    }
    let mut permission_denied = false;
    let mut read = |name: &str| -> Option<String> {
        match read_attr(directory.join(name)) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                permission_denied = true;
                None
            }
            Err(_) => None,
        }
    };

    let memory_current_bytes = read("memory.current").and_then(|text| text.parse().ok());
    let memory_max_bytes = read("memory.max").and_then(|text| parse_memory_max(&text));
    let cpu = read("cpu.stat")
        .map(|text| parse_cpu_stat(&text))
        .unwrap_or_default();
    let (io_read_bytes, io_write_bytes) = read("io.stat")
        .map(|text| parse_io_stat(&text))
        .unwrap_or((None, None));
    let memory_pressure_some_avg10 =
        read("memory.pressure").and_then(|text| parse_pressure(&text).0);
    let cpu_pressure_some_avg10 = read("cpu.pressure").and_then(|text| parse_pressure(&text).0);
    let io_pressure_some_avg10 = read("io.pressure").and_then(|text| parse_pressure(&text).0);

    CgroupInfo {
        path: Some(relative.to_string()),
        memory_current_bytes,
        memory_max_bytes,
        cpu,
        io_read_bytes,
        io_write_bytes,
        memory_pressure_some_avg10,
        cpu_pressure_some_avg10,
        io_pressure_some_avg10,
        availability: if permission_denied {
            Availability::PermissionRestricted
        } else {
            Availability::Available
        },
    }
}

/// Collect cgroup v2 information for one process.
pub fn collect_cgroup_for_pid(pid: u32) -> CgroupInfo {
    let contents = match std::fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        Ok(contents) => contents,
        Err(error) => {
            return CgroupInfo {
                availability: if error.kind() == std::io::ErrorKind::PermissionDenied {
                    Availability::PermissionRestricted
                } else {
                    Availability::DeviceDisconnected
                },
                ..CgroupInfo::default()
            };
        }
    };
    match cgroup_path_from_proc(&contents) {
        Some(path) => collect_cgroup(Path::new(CGROUP_ROOT), &path),
        None => CgroupInfo {
            availability: Availability::Unsupported,
            ..CgroupInfo::default()
        },
    }
}

/// Memory limit as a percentage of the current usage, when a numeric max exists.
pub fn memory_usage_percent(info: &CgroupInfo) -> Option<f64> {
    let current = info.memory_current_bytes? as f64;
    let maximum = info.memory_max_bytes? as f64;
    (maximum > 0.0).then_some((current / maximum * 100.0).clamp(0.0, 100.0))
}

/// Fraction of CPU periods that were throttled, 0-100.
pub fn cpu_throttle_percent(cpu: &CpuStat) -> Option<f64> {
    let periods = cpu.nr_periods? as f64;
    let throttled = cpu.nr_throttled? as f64;
    (periods > 0.0).then_some((throttled / periods * 100.0).clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, name: &str, value: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), value).unwrap();
    }

    #[test]
    fn proc_cgroup_uses_only_the_v2_line() {
        assert_eq!(
            cgroup_path_from_proc(
                "12:memory:/legacy\n0::/user.slice/user-1000.slice/session-2.scope\n"
            ),
            Some("/user.slice/user-1000.slice/session-2.scope".to_string())
        );
        assert_eq!(cgroup_path_from_proc("1:name=systemd:/x\n"), None);
        assert_eq!(cgroup_path_from_proc(""), None);
    }

    #[test]
    fn memory_max_distinguishes_max_from_a_number() {
        assert_eq!(parse_memory_max("max"), None);
        assert_eq!(parse_memory_max("8589934592"), Some(8_589_934_592));
        assert_eq!(parse_memory_max("garbage"), None);
    }

    #[test]
    fn cpu_stat_and_io_stat_are_parsed() {
        let cpu = parse_cpu_stat(
            "usage_usec 1000\nuser_usec 600\nsystem_usec 400\nnr_periods 10\nnr_throttled 2\nthrottled_usec 500\n",
        );
        assert_eq!(cpu.usage_usec, Some(1000));
        assert_eq!(cpu.user_usec, Some(600));
        assert_eq!(cpu.nr_throttled, Some(2));
        assert_eq!(cpu_throttle_percent(&cpu), Some(20.0));
        assert_eq!(cpu_throttle_percent(&CpuStat::default()), None);

        let (read, write) =
            parse_io_stat("8:0 rbytes=100 wbytes=200 rios=1\n8:16 rbytes=50 wbytes=25\n");
        assert_eq!(read, Some(150));
        assert_eq!(write, Some(225));
        assert_eq!(parse_io_stat("garbage"), (None, None));
    }

    #[test]
    fn unsafe_cgroup_paths_are_rejected() {
        let root = Path::new("/sys/fs/cgroup");
        assert_eq!(
            safe_cgroup_path(root, "/user.slice"),
            Some(root.join("user.slice"))
        );
        assert_eq!(safe_cgroup_path(root, "/../../etc"), None);
        assert_eq!(safe_cgroup_path(root, "/a/../b"), None);
    }

    #[test]
    fn fixture_collection_reads_supported_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cgroup = root.join("user.slice/demo.scope");
        write(&cgroup, "memory.current", "1048576\n");
        write(&cgroup, "memory.max", "8388608\n");
        write(
            &cgroup,
            "cpu.stat",
            "usage_usec 500\nnr_periods 4\nnr_throttled 1\n",
        );
        write(&cgroup, "io.stat", "8:0 rbytes=10 wbytes=20\n");
        write(
            &cgroup,
            "memory.pressure",
            "some avg10=1.25 avg60=0.5 avg300=0.1 total=9\nfull avg10=0.5 avg60=0.2 avg300=0.1 total=4\n",
        );
        let info = collect_cgroup(root, "/user.slice/demo.scope");
        assert_eq!(info.availability, Availability::Available);
        assert_eq!(info.memory_current_bytes, Some(1_048_576));
        assert_eq!(info.memory_max_bytes, Some(8_388_608));
        assert_eq!(info.cpu.usage_usec, Some(500));
        assert_eq!(info.io_read_bytes, Some(10));
        assert_eq!(info.io_write_bytes, Some(20));
        assert_eq!(info.memory_pressure_some_avg10, Some(1.25));
        assert_eq!(
            info.cpu_pressure_some_avg10, None,
            "absent file is not zero"
        );
        assert!((memory_usage_percent(&info).unwrap() - 12.5).abs() < 1e-9);
    }

    #[test]
    fn missing_cgroup_is_unsupported_not_zero() {
        let dir = tempfile::tempdir().unwrap();
        let info = collect_cgroup(dir.path(), "/does/not/exist");
        assert_eq!(info.availability, Availability::Unsupported);
        assert_eq!(info.memory_current_bytes, None);
        assert_eq!(memory_usage_percent(&info), None);
        let invalid = collect_cgroup(dir.path(), "/../escape");
        assert_eq!(invalid.availability, Availability::InvalidReading);
    }
}
