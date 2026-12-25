//! Optional read-only Docker container monitoring.
//!
//! Only documented Docker Engine HTTP API `GET` endpoints are used over the
//! local Unix socket: `/containers/json` and `/containers/{id}/stats`. The
//! client never starts, stops or removes containers, never executes inside a
//! container, never inspects environment variables, mounts or secrets, and
//! never reads logs. Access to the Docker socket is a privileged capability
//! the operator grants explicitly; the agent never changes group membership.
//!
//! Note that a read-only socket mount is not by itself read-only: Docker's API
//! exposes mutating endpoints too. This client simply has no code path that
//! sends anything other than the two `GET` requests above.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::protocol::{ContainerObservation, now_ms};
use crate::model::availability::Availability;

/// Maximum bytes accepted from one Docker response.
pub const MAX_DOCKER_RESPONSE: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum DockerError {
    #[error("Docker socket is unavailable: {0}")]
    Unavailable(String),
    #[error("Docker socket access is denied: {0}")]
    Denied(String),
    #[error("Docker API request failed: {0}")]
    Request(String),
    #[error("Docker response is malformed: {0}")]
    Malformed(String),
}

/// Availability of Docker monitoring on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerReport {
    pub availability: Availability,
    pub detail: String,
    pub containers: usize,
}

/// Read-only Docker API client bound to one socket path.
#[derive(Debug, Clone)]
pub struct DockerClient {
    socket: PathBuf,
}

impl DockerClient {
    pub fn new(socket: &Path) -> Self {
        Self {
            socket: socket.to_path_buf(),
        }
    }

    fn get(&self, path: &str) -> Result<Vec<u8>, DockerError> {
        let mut stream = UnixStream::connect(&self.socket).map_err(|error| match error.kind() {
            std::io::ErrorKind::PermissionDenied => DockerError::Denied(error.to_string()),
            std::io::ErrorKind::NotFound => DockerError::Unavailable(error.to_string()),
            _ => DockerError::Unavailable(error.to_string()),
        })?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .and_then(|_| stream.set_write_timeout(Some(TIMEOUT)))
            .map_err(|error| DockerError::Request(error.to_string()))?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: docker\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| DockerError::Request(error.to_string()))?;
        let mut response = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let read = stream
                .read(&mut buffer)
                .map_err(|error| DockerError::Request(error.to_string()))?;
            if read == 0 {
                break;
            }
            if response.len() + read > MAX_DOCKER_RESPONSE {
                return Err(DockerError::Request(
                    "Docker response exceeded the size limit".into(),
                ));
            }
            response.extend_from_slice(&buffer[..read]);
        }
        parse_http_response(&response)
    }

    /// Collect container observations. Never fails the whole agent.
    pub fn collect(&self, max_containers: usize) -> (Vec<ContainerObservation>, DockerReport) {
        let body = match self.get("/containers/json") {
            Ok(body) => body,
            Err(error) => {
                let availability = match error {
                    DockerError::Denied(_) => Availability::PermissionRestricted,
                    DockerError::Unavailable(_) => Availability::Unsupported,
                    _ => Availability::TemporarilyUnavailable,
                };
                return (
                    Vec::new(),
                    DockerReport {
                        availability,
                        detail: error.to_string(),
                        containers: 0,
                    },
                );
            }
        };
        let values: Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                return (
                    Vec::new(),
                    DockerReport {
                        availability: Availability::InvalidReading,
                        detail: format!("Docker container list is malformed: {error}"),
                        containers: 0,
                    },
                );
            }
        };
        let Some(list) = values.as_array() else {
            return (
                Vec::new(),
                DockerReport {
                    availability: Availability::InvalidReading,
                    detail: "Docker container list is not an array".into(),
                    containers: 0,
                },
            );
        };
        let mut containers = Vec::new();
        let mut errors = 0usize;
        for entry in list.iter().take(max_containers.clamp(1, 1024)) {
            let Some(id) = entry.get("Id").and_then(Value::as_str) else {
                continue;
            };
            if !valid_container_id(id) {
                continue;
            }
            if let Some(mut observation) = parse_container(entry, id) {
                match self.get(&format!("/containers/{id}/stats?stream=false")) {
                    Ok(stats) => {
                        if let Ok(stats) = serde_json::from_slice::<Value>(&stats) {
                            apply_stats(&mut observation, &stats);
                        }
                    }
                    Err(_) => errors += 1,
                }
                containers.push(observation);
            }
        }
        let availability = if errors > 0 {
            Availability::TemporarilyUnavailable
        } else {
            Availability::Available
        };
        let detail = if errors > 0 {
            format!("{errors} container statistics request(s) failed")
        } else {
            format!("{} container(s) observed read-only", containers.len())
        };
        let container_count = containers.len();
        (
            containers,
            DockerReport {
                availability,
                detail,
                containers: container_count,
            },
        )
    }
}

fn valid_container_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Parse a Docker `/containers/json` entry without retaining labels or any
/// other identifying metadata.
pub fn parse_container(entry: &Value, id: &str) -> Option<ContainerObservation> {
    let name = entry
        .get("Names")
        .and_then(Value::as_array)
        .and_then(|names| names.first())
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_start_matches('/')
        .to_string();
    let image = entry
        .get("Image")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let state = entry
        .get("State")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let status = entry.get("Status").and_then(Value::as_str).unwrap_or("");
    let health = if status.contains("(healthy)") {
        Some("healthy".to_string())
    } else if status.contains("(unhealthy)") {
        Some("unhealthy".to_string())
    } else if status.contains("(health: starting)") {
        Some("starting".to_string())
    } else {
        None
    };
    if name.len() > 256 || image.len() > 256 || state.len() > 64 {
        return None;
    }
    Some(ContainerObservation {
        container_id: id.to_string(),
        name,
        image,
        state,
        health,
        restart_count: None,
        started_at_ms: None,
        cpu_percent: None,
        memory_bytes: None,
        memory_limit_bytes: None,
        network_rx_bytes: None,
        network_tx_bytes: None,
        block_read_bytes: None,
        block_write_bytes: None,
        observed_at_ms: now_ms(),
    })
}

/// Apply a bounded subset of the Docker stats response.
pub fn apply_stats(observation: &mut ContainerObservation, stats: &Value) {
    observation.cpu_percent = cpu_percent(stats);
    let memory = stats.get("memory_stats");
    observation.memory_bytes = memory
        .and_then(|value| value.get("usage"))
        .and_then(Value::as_u64)
        .map(|usage| {
            // Usage includes reclaimable page cache. Like the Docker CLI,
            // subtract the inactive file pages (cgroup v1, then v2 name).
            let stats = memory.and_then(|value| value.get("stats"));
            let reclaimable = ["total_inactive_file", "inactive_file", "cache"]
                .iter()
                .find_map(|name| stats?.get(name)?.as_u64())
                .unwrap_or(0);
            usage.saturating_sub(reclaimable)
        });
    observation.memory_limit_bytes = memory
        .and_then(|value| value.get("limit"))
        .and_then(Value::as_u64)
        .filter(|limit| *limit > 0);
    if let Some(networks) = stats.get("networks").and_then(Value::as_object) {
        let mut rx = 0u64;
        let mut tx = 0u64;
        for network in networks.values() {
            rx = rx.saturating_add(network.get("rx_bytes").and_then(Value::as_u64).unwrap_or(0));
            tx = tx.saturating_add(network.get("tx_bytes").and_then(Value::as_u64).unwrap_or(0));
        }
        observation.network_rx_bytes = Some(rx);
        observation.network_tx_bytes = Some(tx);
    }
    if let Some(entries) = stats
        .get("blkio_stats")
        .and_then(|value| value.get("io_service_bytes_recursive"))
        .and_then(Value::as_array)
    {
        let mut read = 0u64;
        let mut write = 0u64;
        for entry in entries {
            let op = entry.get("op").and_then(Value::as_str).unwrap_or("");
            let value = entry.get("value").and_then(Value::as_u64).unwrap_or(0);
            match op.to_ascii_lowercase().as_str() {
                "read" => read = read.saturating_add(value),
                "write" => write = write.saturating_add(value),
                _ => {}
            }
        }
        observation.block_read_bytes = Some(read);
        observation.block_write_bytes = Some(write);
    }
}

/// CPU percentage from cumulative counters, following Docker's documented
/// formula. Returns `None` on the first sample, where no delta exists.
pub fn cpu_percent(stats: &Value) -> Option<f64> {
    let cpu = stats.get("cpu_stats")?;
    let previous = stats.get("precpu_stats")?;
    let cpu_total = cpu.get("cpu_usage")?.get("total_usage")?.as_u64()?;
    let previous_total = previous.get("cpu_usage")?.get("total_usage")?.as_u64()?;
    let system = cpu.get("system_cpu_usage")?.as_u64()?;
    let previous_system = previous.get("system_cpu_usage")?.as_u64()?;
    let cpus = cpu
        .get("online_cpus")
        .and_then(Value::as_u64)
        .or_else(|| {
            cpu.get("cpu_usage")
                .and_then(|value| value.get("percpu_usage"))
                .and_then(Value::as_array)
                .map(|values| values.len() as u64)
        })
        .unwrap_or(1)
        .max(1);
    let cpu_delta = cpu_total.checked_sub(previous_total)?;
    let system_delta = system.checked_sub(previous_system)?;
    if system_delta == 0 || (previous_total == 0 && previous_system == 0) {
        return None;
    }
    let percent = cpu_delta as f64 / system_delta as f64 * cpus as f64 * 100.0;
    percent
        .is_finite()
        .then_some(percent.clamp(0.0, 100.0 * cpus as f64))
}

fn parse_http_response(response: &[u8]) -> Result<Vec<u8>, DockerError> {
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| DockerError::Malformed("missing header terminator".into()))?;
    let head = String::from_utf8_lossy(&response[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| DockerError::Malformed("invalid status line".into()))?;
    if !(200..300).contains(&status) {
        return Err(DockerError::Request(format!(
            "Docker API returned HTTP {status}"
        )));
    }
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let body = &response[split + 4..];
    if chunked {
        dechunk(body)
    } else {
        Ok(body.to_vec())
    }
}

fn dechunk(body: &[u8]) -> Result<Vec<u8>, DockerError> {
    let mut output = Vec::new();
    let mut position = 0usize;
    loop {
        let line_end = body
            .get(position..)
            .and_then(|rest| rest.windows(2).position(|window| window == b"\r\n"))
            .ok_or_else(|| DockerError::Malformed("truncated chunk header".into()))?
            + position;
        let size_text = String::from_utf8_lossy(&body[position..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("0").trim(), 16)
            .map_err(|_| DockerError::Malformed("invalid chunk size".into()))?;
        position = line_end + 2;
        if size == 0 {
            return Ok(output);
        }
        let chunk = position
            .checked_add(size)
            .and_then(|end| body.get(position..end))
            .ok_or_else(|| DockerError::Malformed("truncated chunk body".into()))?;
        output.extend_from_slice(chunk);
        position += size + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn container_list_parsing_keeps_no_labels() {
        let entry = json!({
            "Id": "abc123",
            "Names": ["/web"],
            "Image": "nginx:latest",
            "State": "running",
            "Status": "Up 2 hours (healthy)",
            "Labels": {"secret": "do-not-keep"}
        });
        let observation = parse_container(&entry, "abc123").unwrap();
        assert_eq!(observation.name, "web");
        assert_eq!(observation.health.as_deref(), Some("healthy"));
        let text = serde_json::to_string(&observation).unwrap();
        assert!(!text.contains("do-not-keep"));
    }

    #[test]
    fn cpu_percent_uses_deltas() {
        let stats = json!({
            "cpu_stats": {"cpu_usage": {"total_usage": 300}, "system_cpu_usage": 2000, "online_cpus": 2},
            "precpu_stats": {"cpu_usage": {"total_usage": 100}, "system_cpu_usage": 1000}
        });
        assert_eq!(cpu_percent(&stats), Some(40.0));
        let first = json!({
            "cpu_stats": {"cpu_usage": {"total_usage": 300}, "system_cpu_usage": 2000},
            "precpu_stats": {"cpu_usage": {"total_usage": 0}, "system_cpu_usage": 0}
        });
        assert_eq!(cpu_percent(&first), None);
    }

    #[test]
    fn stats_are_bounded_and_summed_correctly() {
        let mut observation = parse_container(
            &json!({"Id":"aa","Names":["/x"],"Image":"i","State":"running"}),
            "aa",
        )
        .unwrap();
        apply_stats(
            &mut observation,
            &json!({
                "memory_stats": {"usage": 1000, "limit": 2000, "stats": {"cache": 200}},
                "networks": {"eth0": {"rx_bytes": 10, "tx_bytes": 20}, "eth1": {"rx_bytes": 5, "tx_bytes": 6}},
                "blkio_stats": {"io_service_bytes_recursive": [
                    {"op": "Read", "value": 100}, {"op": "Write", "value": 200}
                ]}
            }),
        );
        assert_eq!(observation.memory_bytes, Some(800));
        assert_eq!(observation.memory_limit_bytes, Some(2000));
        assert_eq!(observation.network_rx_bytes, Some(15));
        assert_eq!(observation.network_tx_bytes, Some(26));
        assert_eq!(observation.block_read_bytes, Some(100));
        assert_eq!(observation.block_write_bytes, Some(200));
    }

    #[test]
    fn missing_socket_is_reported_unsupported() {
        let client = DockerClient::new(Path::new("/nonexistent/docker.sock"));
        let (containers, report) = client.collect(8);
        assert!(containers.is_empty());
        assert_eq!(report.availability, Availability::Unsupported);
    }

    #[test]
    fn chunked_responses_are_decoded() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nwiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(response).unwrap(), b"wikipedia");
    }

    #[test]
    fn truncated_chunked_responses_are_errors_not_panics() {
        for body in ["3\r\nabc", "3\r\nab", "ffffffffffffffff\r\nabc", "3", ""] {
            let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{body}");
            assert!(
                matches!(
                    parse_http_response(response.as_bytes()),
                    Err(DockerError::Malformed(_))
                ),
                "{body:?}"
            );
        }
    }

    #[test]
    fn reclaimable_page_cache_is_not_container_memory() {
        for (stats, expected) in [
            // cgroup v2
            (json!({"inactive_file": 300, "file": 500}), 700),
            // cgroup v1: hierarchical total wins over the local values
            (
                json!({"total_inactive_file": 400, "inactive_file": 1, "cache": 600}),
                600,
            ),
            (json!({}), 1000),
        ] {
            let mut observation = parse_container(
                &json!({"Id":"aa","Names":["/x"],"Image":"i","State":"running"}),
                "aa",
            )
            .unwrap();
            apply_stats(
                &mut observation,
                &json!({"memory_stats": {"usage": 1000, "stats": stats}}),
            );
            assert_eq!(observation.memory_bytes, Some(expected), "{stats}");
        }
    }

    #[test]
    fn error_statuses_are_rejected() {
        assert!(parse_http_response(b"HTTP/1.1 500 Oops\r\n\r\n").is_err());
    }
}
