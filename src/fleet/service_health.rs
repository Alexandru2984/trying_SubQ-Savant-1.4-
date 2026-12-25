//! Bounded health checks for explicitly configured services.
//!
//! Only destinations written by the operator are ever contacted. There is no
//! port discovery, address-range scanning or arbitrary URL fetching, redirects
//! are never followed, timeouts are mandatory and response bodies are bounded
//! and never stored. HTTP bodies are only searched for an optional expected
//! substring; the body itself is discarded.

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::{ClientConnection, StreamOwned};

use super::net::{self, DeadlineStream};
use super::protocol::{ServiceCheckObservation, now_ms};

/// Maximum accepted response body.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// Maximum request line plus headers.
pub const MAX_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum HealthCheckError {
    #[error("target {0:?} is invalid: {1}")]
    InvalidTarget(String, String),
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("request failed: {0}")]
    Io(String),
    #[error("TLS failed: {0}")]
    Tls(String),
    #[error("response exceeded the configured bound")]
    TooLarge,
    #[error("response was malformed: {0}")]
    Malformed(String),
}

/// A parsed, validated check target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Target {
    /// `host:port` to connect to.
    fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// `Host` header value; the port is part of it unless it is the default.
    pub(crate) fn host_header(&self) -> String {
        match (self.scheme, self.port) {
            (Scheme::Http, 80) | (Scheme::Https, 443) => self.host.clone(),
            _ => self.authority(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
    Tcp,
}

/// Validate and parse a configured target without contacting it.
pub fn validate_target(target: &str) -> Result<Target, HealthCheckError> {
    let (scheme, rest) = if let Some(rest) = target.strip_prefix("http://") {
        (Scheme::Http, rest)
    } else if let Some(rest) = target.strip_prefix("https://") {
        (Scheme::Https, rest)
    } else if let Some(rest) = target.strip_prefix("tcp://") {
        (Scheme::Tcp, rest)
    } else {
        return Err(HealthCheckError::InvalidTarget(
            target.to_string(),
            "scheme must be http, https or tcp".into(),
        ));
    };
    if rest.contains('@') {
        return Err(HealthCheckError::InvalidTarget(
            target.to_string(),
            "credentials in URLs are not accepted".into(),
        ));
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.len() > 253 {
        return Err(HealthCheckError::InvalidTarget(
            target.to_string(),
            "host is empty".into(),
        ));
    }
    let (host, port) = if let Some((host, port)) = authority.rsplit_once(':') {
        let port: u16 = port.parse().map_err(|_| {
            HealthCheckError::InvalidTarget(target.to_string(), "invalid port".into())
        })?;
        (host, port)
    } else {
        (
            authority,
            match scheme {
                Scheme::Http => 80,
                Scheme::Https => 443,
                Scheme::Tcp => 0,
            },
        )
    };
    if scheme == Scheme::Tcp && port == 0 {
        return Err(HealthCheckError::InvalidTarget(
            target.to_string(),
            "tcp targets need an explicit port".into(),
        ));
    }
    if host.is_empty()
        || !host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
        })
    {
        return Err(HealthCheckError::InvalidTarget(
            target.to_string(),
            "host contains unsupported characters".into(),
        ));
    }
    if scheme != Scheme::Tcp && (path.contains('\r') || path.contains('\n') || path.len() > 1024) {
        return Err(HealthCheckError::InvalidTarget(
            target.to_string(),
            "path is invalid".into(),
        ));
    }
    Ok(Target {
        scheme,
        host: host.to_string(),
        port,
        path: path.to_string(),
    })
}

/// Run one bounded check.
pub fn check(
    name: &str,
    target: &str,
    expect_status: Option<u16>,
    expect_body_contains: Option<&str>,
    timeout_ms: u64,
) -> ServiceCheckObservation {
    let checked_at_ms = now_ms();
    let started = Instant::now();
    let result = run_check(target, expect_status, expect_body_contains, timeout_ms);
    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(status) => ServiceCheckObservation {
            name: name.to_string(),
            target: target.to_string(),
            ok: true,
            latency_ms: Some(latency_ms),
            status_code: status,
            detail: "ok".into(),
            checked_at_ms,
        },
        Err(error) => ServiceCheckObservation {
            name: name.to_string(),
            target: target.to_string(),
            ok: false,
            latency_ms: Some(latency_ms),
            status_code: None,
            detail: truncate(&error.to_string(), 240),
            checked_at_ms,
        },
    }
}

fn truncate(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_string();
    }
    let mut end = max;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn run_check(
    target: &str,
    expect_status: Option<u16>,
    expect_body_contains: Option<&str>,
    timeout_ms: u64,
) -> Result<Option<u16>, HealthCheckError> {
    let parsed = validate_target(target)?;
    let timeout = Duration::from_millis(timeout_ms.clamp(100, 60_000));
    if parsed.scheme == Scheme::Tcp {
        net::connect(&parsed.authority(), timeout)
            .map_err(|error| HealthCheckError::Connect(error.to_string()))?;
        return Ok(None);
    }
    http_check(&parsed, expect_status, expect_body_contains, timeout)
}

/// Send one HTTP request and return the status with, when `read_body` is set,
/// the bounded response body. `timeout` covers the whole exchange.
pub(crate) fn http_exchange(
    target: &Target,
    request: &[u8],
    read_body: bool,
    timeout: Duration,
) -> Result<(u16, String), HealthCheckError> {
    let started = Instant::now();
    let stream = net::connect(&target.authority(), timeout)
        .map_err(|error| HealthCheckError::Connect(error.to_string()))?;
    let left = timeout.saturating_sub(started.elapsed());
    let mut stream = DeadlineStream::new(stream, left, left);
    if target.scheme != Scheme::Https {
        return exchange(&mut stream, request, read_body);
    }
    let name = target.host.trim_matches(['[', ']']).to_string();
    let server_name = rustls::pki_types::ServerName::try_from(name)
        .map_err(|_| HealthCheckError::Tls("invalid server name".into()))?;
    let connection = ClientConnection::new(system_tls_config()?, server_name)
        .map_err(|error| HealthCheckError::Tls(error.to_string()))?;
    exchange(
        &mut StreamOwned::new(connection, stream),
        request,
        read_body,
    )
}

fn exchange<S: Read + Write>(
    stream: &mut S,
    request: &[u8],
    read_body: bool,
) -> Result<(u16, String), HealthCheckError> {
    stream
        .write_all(request)
        .and_then(|()| stream.flush())
        .map_err(|error| HealthCheckError::Io(error.to_string()))?;
    read_response(stream, read_body)
}

fn http_check(
    target: &Target,
    expect_status: Option<u16>,
    expect_body_contains: Option<&str>,
    timeout: Duration,
) -> Result<Option<u16>, HealthCheckError> {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: HardwareScope-agent\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        target.path,
        target.host_header()
    );
    let (status, body) = http_exchange(
        target,
        request.as_bytes(),
        expect_body_contains.is_some(),
        timeout,
    )?;
    let expected = expect_status.unwrap_or(0);
    let status_ok = if expected != 0 {
        status == expected
    } else {
        (200..400).contains(&status)
    };
    if !status_ok {
        return Err(HealthCheckError::Malformed(format!(
            "unexpected HTTP status {status}"
        )));
    }
    if let Some(needle) = expect_body_contains
        && !body.contains(needle)
    {
        return Err(HealthCheckError::Malformed(
            "expected response text was not found".into(),
        ));
    }
    Ok(Some(status))
}

#[allow(deprecated)] // See transport::server_config.
fn system_tls_config() -> Result<Arc<rustls::ClientConfig>, HealthCheckError> {
    let mut roots = rustls::RootCertStore::empty();
    let result = rustls_native_certs::load_native_certs();
    if result.certs.is_empty() {
        return Err(HealthCheckError::Tls(
            "no system CA certificates are available".into(),
        ));
    }
    for certificate in result.certs {
        let _ = roots.add(certificate);
    }
    Ok(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| HealthCheckError::Tls(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    ))
}

fn read_response<R: Read>(
    reader: &mut R,
    read_body: bool,
) -> Result<(u16, String), HealthCheckError> {
    let mut header = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        if header.len() > MAX_HEADER_BYTES {
            return Err(HealthCheckError::TooLarge);
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| HealthCheckError::Io(error.to_string()))?;
        if read == 0 {
            return Err(HealthCheckError::Malformed("connection closed".into()));
        }
        header.extend_from_slice(&buffer[..read]);
        if let Some(position) = find_double_crlf(&header) {
            let head = String::from_utf8_lossy(&header[..position]).to_string();
            let mut body = header[position + 4..].to_vec();
            let status = parse_status(&head)?;
            // Read at most the bounded remainder. A server may keep the
            // connection open, so this is skipped when nobody needs the body.
            while read_body && body.len() < MAX_BODY_BYTES {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => body.extend_from_slice(&buffer[..read]),
                }
            }
            body.truncate(MAX_BODY_BYTES);
            return Ok((status, String::from_utf8_lossy(&body).to_string()));
        }
    }
}

fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_status(head: &str) -> Result<u16, HealthCheckError> {
    let line = head.lines().next().unwrap_or_default();
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/") {
        return Err(HealthCheckError::Malformed(
            "missing HTTP status line".into(),
        ));
    }
    parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| HealthCheckError::Malformed("invalid HTTP status".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn targets_are_strictly_validated() {
        assert_eq!(
            validate_target("http://127.0.0.1:8080/health")
                .unwrap()
                .port,
            8080
        );
        assert_eq!(validate_target("https://example.com").unwrap().port, 443);
        assert_eq!(validate_target("tcp://127.0.0.1:5432").unwrap().port, 5432);
        for bad in [
            "ftp://example.com",
            "http://user:pass@example.com",
            "http://",
            "tcp://127.0.0.1",
            "http://example.com:99999",
            "http://example.com/\r\nX: y",
        ] {
            assert!(validate_target(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn tcp_check_succeeds_and_fails() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let _ = listener.accept();
        });
        let observation = check("db", &format!("tcp://127.0.0.1:{port}"), None, None, 2_000);
        assert!(observation.ok, "{:?}", observation);
        handle.join().unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        let observation = check(
            "db",
            &format!("tcp://127.0.0.1:{closed_port}"),
            None,
            None,
            500,
        );
        assert!(!observation.ok);
    }

    #[test]
    fn http_check_reads_bounded_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 1024];
            let _ = stream.read(&mut buffer);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nhealthy")
                .unwrap();
        });
        let observation = check(
            "web",
            &format!("http://127.0.0.1:{port}/health"),
            Some(200),
            Some("healthy"),
            2_000,
        );
        assert!(observation.ok, "{observation:?}");
        assert_eq!(observation.status_code, Some(200));
        handle.join().unwrap();
    }

    #[test]
    fn http_failures_are_reported_not_panicked() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 1024];
            let _ = stream.read(&mut buffer);
            stream.write_all(b"HTTP/1.1 503 Nope\r\n\r\n").unwrap();
        });
        let observation = check(
            "web",
            &format!("http://127.0.0.1:{port}/health"),
            Some(200),
            None,
            2_000,
        );
        assert!(!observation.ok);
        handle.join().unwrap();
    }
}
