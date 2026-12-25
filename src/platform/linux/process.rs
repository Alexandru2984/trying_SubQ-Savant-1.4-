//! Read-only process monitoring from `/proc/<pid>/stat` and `/proc/<pid>/io`.
//!
//! Command lines, environment blocks and process memory are never read.
//! CPU percentages use a per-core scale (100% = one fully busy logical CPU,
//! so a multi-threaded process can exceed 100%).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::model::snapshot::ProcessSample;
use crate::platform::linux::cpu::USER_HZ;
use crate::platform::linux::page_size;
use crate::platform::linux::sysfs::read_text;

/// Parsed subset of `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedStat {
    pub name: String,
    pub state: String,
    pub ppid: u32,
    pub utime_ticks: u64,
    pub stime_ticks: u64,
    pub threads: u32,
    pub starttime_ticks: u64,
    pub virtual_bytes: u64,
    pub rss_pages: u64,
}

/// Parse `/proc/<pid>/stat`.
///
/// The process name is wrapped in parentheses and may itself contain spaces or
/// parentheses, so fields are counted from the last `)`.
pub fn parse_stat(contents: &str) -> Option<ParsedStat> {
    let open = contents.find('(')?;
    let close = contents.rfind(')')?;
    if close <= open {
        return None;
    }
    let name = contents[open + 1..close].to_string();
    let rest: Vec<&str> = contents[close + 1..].split_whitespace().collect();
    // rest[0] is field 3 (state); index = field - 3.
    let field = |number: usize| rest.get(number - 3).copied();
    Some(ParsedStat {
        name,
        state: field(3)?.to_string(),
        ppid: field(4)?.parse().ok()?,
        utime_ticks: field(14)?.parse().ok()?,
        stime_ticks: field(15)?.parse().ok()?,
        threads: field(20)?.parse().ok()?,
        starttime_ticks: field(22)?.parse().ok()?,
        virtual_bytes: field(23)?.parse().ok()?,
        rss_pages: field(24)?.parse().ok()?,
    })
}

/// Human-readable process state, or the raw kernel letter.
pub fn state_name(state: &str) -> String {
    match state {
        "R" => "running",
        "S" => "sleeping",
        "D" => "disk sleep",
        "Z" => "zombie",
        "T" => "stopped",
        "t" => "tracing stop",
        "I" => "idle",
        "X" | "x" => "dead",
        "W" => "paging",
        "P" => "parked",
        other => other,
    }
    .to_string()
}

/// Remove control characters from a process name.
pub fn sanitize_process_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// Read `/proc/<pid>/io` read/write byte counters where permitted.
fn read_io(pid: u32) -> (Option<u64>, Option<u64>) {
    let Ok(contents) = std::fs::read_to_string(format!("/proc/{pid}/io")) else {
        return (None, None);
    };
    let mut read = None;
    let mut write = None;
    for line in contents.lines() {
        if let Some(value) = line.strip_prefix("read_bytes:") {
            read = value.trim().parse().ok();
        } else if let Some(value) = line.strip_prefix("write_bytes:") {
            write = value.trim().parse().ok();
        }
    }
    (read, write)
}

/// Stateful process sampler.
#[derive(Debug, Default)]
pub struct ProcessCollector {
    // Keyed by pid and start time, because the kernel reuses pids.
    previous: HashMap<(u32, u64), u64>,
    previous_io: HashMap<(u32, u64), (u64, u64)>,
}

impl ProcessCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&mut self, elapsed: Duration) -> Vec<ProcessSample> {
        let pages = page_size();
        let seconds = elapsed.as_secs_f64();
        let mut processes = Vec::new();
        let mut alive = HashSet::new();

        let Ok(entries) = std::fs::read_dir("/proc") else {
            return processes;
        };
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(contents) = read_text(format!("/proc/{pid}/stat")) else {
                continue; // Process disappeared between listing and reading.
            };
            let Some(stat) = parse_stat(&contents) else {
                continue;
            };
            let key = (pid, stat.starttime_ticks);
            alive.insert(key);
            let ticks = stat.utime_ticks.saturating_add(stat.stime_ticks);
            let cpu_percent = self.previous.insert(key, ticks).and_then(|previous| {
                if seconds <= 0.0 || ticks < previous {
                    return None;
                }
                Some((ticks - previous) as f64 / USER_HZ / seconds * 100.0)
            });
            let (read_bytes, write_bytes) = read_io(pid);
            let (read_rate, write_rate) = match (read_bytes, write_bytes) {
                (Some(read), Some(write)) => match self.previous_io.get(&key).copied() {
                    Some((previous_read, previous_write))
                        if seconds > 0.0 && read >= previous_read && write >= previous_write =>
                    {
                        (
                            Some((read - previous_read) as f64 / seconds),
                            Some((write - previous_write) as f64 / seconds),
                        )
                    }
                    _ => (None, None),
                },
                _ => (None, None),
            };
            if let (Some(read), Some(write)) = (read_bytes, write_bytes) {
                self.previous_io.insert(key, (read, write));
            }
            processes.push(ProcessSample {
                pid,
                ppid: Some(stat.ppid),
                name: sanitize_process_name(&stat.name),
                cpu_percent,
                rss_bytes: Some(stat.rss_pages.saturating_mul(pages)),
                virtual_bytes: Some(stat.virtual_bytes),
                threads: Some(stat.threads),
                state: Some(state_name(&stat.state)),
                start_time_s: Some(stat.starttime_ticks as f64 / USER_HZ),
                read_bytes,
                write_bytes,
                read_bytes_per_sec: read_rate,
                write_bytes_per_sec: write_rate,
            });
        }
        self.previous.retain(|key, _| alive.contains(key));
        self.previous_io.retain(|key, _| alive.contains(key));
        processes.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(0.0)
                .total_cmp(&a.cpu_percent.unwrap_or(0.0))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        processes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_with_parentheses_in_name() {
        // Fields: pid (name) state ppid ... utime stime ... threads starttime vsize rss
        let stat = "1234 (my (weird) proc) S 1 1234 1234 0 -1 4194560 100 0 0 0 12 34 0 0 20 0 5 0 999 1048576 42";
        let parsed = parse_stat(stat).unwrap();
        assert_eq!(parsed.name, "my (weird) proc");
        assert_eq!(parsed.state, "S");
        assert_eq!(parsed.ppid, 1);
        assert_eq!(parsed.utime_ticks, 12);
        assert_eq!(parsed.stime_ticks, 34);
        assert_eq!(parsed.threads, 5);
        assert_eq!(parsed.starttime_ticks, 999);
        assert_eq!(parsed.virtual_bytes, 1_048_576);
        assert_eq!(parsed.rss_pages, 42);
    }

    #[test]
    fn a_process_name_that_is_not_utf8_does_not_hide_the_process() {
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::process::CommandExt as _;

        let directory = tempfile::tempdir().unwrap();
        let program = directory
            .path()
            .join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        std::os::unix::fs::symlink("/bin/sleep", &program).unwrap();
        let mut child = std::process::Command::new(&program)
            .arg0("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let processes = ProcessCollector::new().sample(Duration::ZERO);
        let found = processes.iter().any(|process| process.pid == child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found);
    }

    #[test]
    fn malformed_stat_is_rejected() {
        assert!(parse_stat("").is_none());
        assert!(parse_stat("1234 no parens").is_none());
        assert!(parse_stat("1234 (short) S").is_none());
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(sanitize_process_name("evil\u{0}\nname"), "evilname");
        assert_eq!(sanitize_process_name(""), "unknown");
    }

    #[test]
    fn state_mapping_keeps_unknown_letters() {
        assert_eq!(state_name("R"), "running");
        assert_eq!(state_name("Z"), "zombie");
        assert_eq!(state_name("?"), "?");
    }
}
