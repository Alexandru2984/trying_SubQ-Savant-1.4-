//! Optional, bounded outbound notification delivery.
//!
//! External delivery is disabled by default. The only channel implemented in
//! 0.9.0 is an operator-configured generic webhook. Destinations must be
//! explicit HTTPS endpoints (plain HTTP is allowed only for loopback unless an
//! operator deliberately opts in), redirects are never followed, timeouts and
//! response sizes are bounded, payloads contain no credentials and a secret is
//! read from a 0600 file and never written to logs or reports.
//!
//! Notifications are deduplicated by id, rate limited and their delivery status
//! is recorded. A notification that could not be sent waits and is tried again
//! with growing pauses until its alert leaves the 24-hour scan window.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::protocol::EventSeverity;
use super::service_health::{HealthCheckError, Scheme, Target, http_exchange, validate_target};
use crate::file_io::{PrivateFileError, read_private};

/// Maximum notification payload size.
pub const MAX_PAYLOAD_BYTES: usize = 32 * 1024;
/// Alert events older than this are not scanned for delivery.
const SCAN_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// Pause after a failed delivery. It doubles with every further failure.
const RETRY_PAUSE_MS: u64 = 30_000;
const MAX_RETRY_PAUSE_MS: u64 = 15 * 60 * 1000;
/// Maximum remembered delivered ids.
const MAX_DEDUP: usize = 10_000;
/// Maximum rate-limit window entries.
const MAX_RATE_ENTRIES: usize = 10_000;

/// Notification channel configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub webhook_url: Option<String>,
    /// File containing the webhook secret (0600). The secret is sent in a
    /// header and is never logged.
    #[serde(default)]
    pub secret_file: Option<PathBuf>,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "default_attempts")]
    pub max_attempts: u32,
    #[serde(default = "default_rate")]
    pub rate_limit_per_minute: u32,
    #[serde(default = "default_backoff")]
    pub retry_backoff_ms: u64,
    #[serde(default = "default_min_severity")]
    pub min_severity: EventSeverity,
    /// Required to allow plaintext HTTP to a non-loopback destination.
    #[serde(default)]
    pub allow_insecure_http: bool,
}

fn default_timeout() -> u64 {
    5_000
}
fn default_attempts() -> u32 {
    3
}
fn default_rate() -> u32 {
    30
}
fn default_backoff() -> u64 {
    500
}
fn default_min_severity() -> EventSeverity {
    EventSeverity::Warning
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_url: None,
            secret_file: None,
            timeout_ms: default_timeout(),
            max_attempts: default_attempts(),
            rate_limit_per_minute: default_rate(),
            retry_backoff_ms: default_backoff(),
            min_severity: default_min_severity(),
            allow_insecure_http: false,
        }
    }
}

impl NotificationConfig {
    /// Validate before starting the collector.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        let url = self.webhook_url.as_deref().ok_or_else(|| {
            "notifications.webhook_url is required when notifications are enabled".to_string()
        })?;
        let destination = parse_destination(url).map_err(|error| error.to_string())?;
        if destination.scheme == Scheme::Http
            && !is_loopback(&destination)
            && !self.allow_insecure_http
        {
            return Err(
                "plaintext HTTP notifications are only allowed to loopback unless allow_insecure_http is true"
                    .into(),
            );
        }
        if self.timeout_ms < 100 || self.timeout_ms > 30_000 {
            return Err("notifications.timeout_ms must be 100..=30000".into());
        }
        if self.max_attempts == 0 || self.max_attempts > 10 {
            return Err("notifications.max_attempts must be 1..=10".into());
        }
        if self.rate_limit_per_minute == 0 {
            return Err("notifications.rate_limit_per_minute must be positive".into());
        }
        if self.retry_backoff_ms > 60_000 {
            return Err("notifications.retry_backoff_ms must be at most one minute".into());
        }
        Ok(())
    }
}

/// One notification, derived from a local alert event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    /// Deduplication key, for example `alert-12-firing`.
    pub id: String,
    pub alert_event_id: i64,
    pub host_id: String,
    pub rule_id: String,
    pub state: String,
    pub severity: EventSeverity,
    pub title: String,
    pub message: String,
    pub timestamp_ms: u64,
}

impl Notification {
    pub fn payload(&self) -> Vec<u8> {
        let value = serde_json::json!({
            "format": "hardwarescope.notification",
            "version": 1,
            "id": self.id,
            "alert_event_id": self.alert_event_id,
            "host_id": self.host_id,
            "rule_id": self.rule_id,
            "state": self.state,
            "severity": severity_name(self.severity),
            "title": self.title,
            "message": self.message,
            "timestamp_ms": self.timestamp_ms,
        });
        serde_json::to_vec(&value).unwrap_or_default()
    }
}

fn severity_name(severity: EventSeverity) -> &'static str {
    match severity {
        EventSeverity::Info => "info",
        EventSeverity::Notice => "notice",
        EventSeverity::Warning => "warning",
        EventSeverity::Critical => "critical",
    }
}

fn parse_severity(value: &str) -> EventSeverity {
    match value {
        "critical" => EventSeverity::Critical,
        "warning" => EventSeverity::Warning,
        "notice" => EventSeverity::Notice,
        _ => EventSeverity::Info,
    }
}

/// Destination with path and query removed, safe to store in the outbox.
pub fn sanitized_destination(url: &str) -> String {
    match parse_destination(url) {
        Ok(destination) => format!(
            "{}://{}:{}",
            if destination.scheme == Scheme::Https {
                "https"
            } else {
                "http"
            },
            destination.host,
            destination.port
        ),
        Err(_) => "invalid".into(),
    }
}

/// Deliver notifications for alert events not yet seen in this process.
///
/// Returns the events handled in this pass. `seen` is pruned to the 24-hour
/// scan window, so it stays bounded on a long-running collector.
pub fn deliver_once(
    storage: &super::storage::FleetStorage,
    notifier: &mut Notifier,
    seen: &mut HashSet<(i64, bool)>,
    now: u64,
) -> Vec<(i64, DeliveryOutcome)> {
    // A failed scan must not look like an empty window: that would forget
    // what was already announced.
    let Ok(events) = storage.recent_alert_events(now.saturating_sub(SCAN_WINDOW_MS), 1_000) else {
        return Vec::new();
    };
    let current: HashSet<i64> = events.iter().map(|event| event.id).collect();
    seen.retain(|(id, _)| current.contains(id));
    let mut pending: Vec<_> = events
        .into_iter()
        .map(|event| ((event.id, event.ended_at_ms.is_some()), event))
        .filter(|(key, _)| !seen.contains(key))
        .collect();
    let keys: HashSet<(i64, bool)> = pending.iter().map(|(key, _)| *key).collect();
    notifier.waiting.retain(|key, _| keys.contains(key));
    // Oldest first. Alerts that failed before go last, so one that the
    // destination cannot handle does not block the others.
    pending.sort_by_key(|(key, _)| (notifier.waiting.get(key).copied().unwrap_or(0), key.0));
    let mut handled = Vec::new();
    for (key, event) in pending {
        let recovered = key.1;
        let notification = Notification {
            id: format!(
                "alert-{}-{}",
                event.id,
                if recovered { "recovered" } else { "firing" }
            ),
            alert_event_id: event.id,
            host_id: event.host_id.clone(),
            rule_id: event.rule_id.clone(),
            state: if recovered { "recovered" } else { "firing" }.into(),
            severity: parse_severity(&event.severity),
            title: if recovered {
                "Alert recovered".into()
            } else {
                "Alert firing".into()
            },
            message: event.message.clone(),
            // A late notification still tells when the alert changed.
            timestamp_ms: event.ended_at_ms.unwrap_or(event.started_at_ms),
        };
        let outcome = if now < notifier.hold_until_ms {
            DeliveryOutcome::Postponed
        } else {
            notifier.deliver(&notification)
        };
        match &outcome {
            DeliveryOutcome::RateLimited | DeliveryOutcome::Postponed => {
                if notifier.waiting.contains_key(&key) {
                    continue; // Already recorded as waiting.
                }
                notifier.waiting.insert(key, 0);
            }
            DeliveryOutcome::Failed { .. } => {
                *notifier.waiting.entry(key).or_insert(0) += 1;
                notifier.hold_until_ms = now.saturating_add(notifier.retry_pause_ms());
                notifier.consecutive_failures = notifier.consecutive_failures.saturating_add(1);
            }
            finished => {
                if matches!(finished, DeliveryOutcome::Delivered { .. }) {
                    notifier.consecutive_failures = 0;
                }
                seen.insert(key);
                notifier.waiting.remove(&key);
            }
        }
        let attempts = match &outcome {
            DeliveryOutcome::Delivered { attempts, .. }
            | DeliveryOutcome::Rejected { attempts, .. }
            | DeliveryOutcome::Failed { attempts, .. } => *attempts,
            _ => 0,
        };
        let error = match &outcome {
            DeliveryOutcome::Failed { error, .. } | DeliveryOutcome::Rejected { error, .. } => {
                Some(error.clone())
            }
            _ => None,
        };
        let destination = notifier
            .config()
            .webhook_url
            .as_deref()
            .map(sanitized_destination)
            .unwrap_or_default();
        let _ = storage.record_notification(
            event.id,
            "webhook",
            &destination,
            &String::from_utf8_lossy(&notification.payload()),
            outcome.status(),
            attempts,
            error.as_deref(),
            now,
        );
        handled.push((event.id, outcome));
    }
    handled
}

/// Alert states that need no notification after a start. Old events are marked
/// as seen, so a restart cannot produce a notification storm, except for those
/// still waiting for delivery when the collector stopped.
fn seen_at_start(storage: &super::storage::FleetStorage, now: u64) -> HashSet<(i64, bool)> {
    let undelivered = storage
        .undelivered_alert_events(now.saturating_sub(SCAN_WINDOW_MS))
        .unwrap_or_default();
    storage
        .recent_alert_events(0, 10_000)
        .unwrap_or_default()
        .into_iter()
        .filter(|event| !undelivered.contains(&event.id))
        .map(|event| (event.id, event.ended_at_ms.is_some()))
        .collect()
}

/// Background delivery loop. Bounded by a 24-hour scan, a notifier rate limit
/// and a stop flag shared with the collector.
pub fn notification_loop(
    storage: std::sync::Arc<super::storage::FleetStorage>,
    config: NotificationConfig,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    let mut notifier = Notifier::new(config);
    let mut seen = seen_at_start(&storage, super::protocol::now_ms());
    while !stop.load(Ordering::SeqCst) {
        let _ = deliver_once(
            &storage,
            &mut notifier,
            &mut seen,
            super::protocol::now_ms(),
        );
        for _ in 0..20 {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Delivery result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Disabled,
    Delivered {
        status: u16,
        attempts: u32,
    },
    Deduplicated,
    RateLimited,
    BelowSeverity,
    /// Not attempted: the destination failed a moment ago.
    Postponed,
    /// The destination will never accept this payload.
    Rejected {
        error: String,
        attempts: u32,
    },
    Failed {
        error: String,
        attempts: u32,
    },
}

impl DeliveryOutcome {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Delivered { .. } => "delivered",
            Self::Deduplicated => "deduplicated",
            Self::RateLimited => "rate_limited",
            Self::BelowSeverity => "below_severity",
            Self::Postponed => "postponed",
            Self::Rejected { .. } => "rejected",
            Self::Failed { .. } => "failed",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NotificationError {
    #[error("destination {0:?} is invalid: {1}")]
    InvalidDestination(String, String),
    #[error("secret file {0} could not be read: {1}")]
    SecretRead(String, std::io::Error),
    #[error("secret file {0} has insecure permissions {1:o}; expected 0600")]
    SecretPermissions(String, u32),
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("request failed: {0}")]
    Io(String),
    #[error("TLS failed: {0}")]
    Tls(String),
    #[error("webhook returned HTTP {0}")]
    Status(u16),
}

impl NotificationError {
    /// Whether the destination refused the payload itself. Other statuses, such
    /// as 401 or 404, end when the destination or its configuration is fixed.
    fn is_final(&self) -> bool {
        matches!(self, Self::Status(400 | 413 | 415 | 422))
    }
}

/// Notifier with bounded deduplication and rate limiting.
pub struct Notifier {
    config: NotificationConfig,
    delivered: HashSet<String>,
    delivered_order: VecDeque<String>,
    sent_at: VecDeque<Instant>,
    /// Alert states waiting for delivery, with their number of failures.
    waiting: HashMap<(i64, bool), u32>,
    consecutive_failures: u32,
    hold_until_ms: u64,
}

impl Notifier {
    pub fn new(config: NotificationConfig) -> Self {
        Self {
            config,
            delivered: HashSet::new(),
            delivered_order: VecDeque::new(),
            sent_at: VecDeque::new(),
            waiting: HashMap::new(),
            consecutive_failures: 0,
            hold_until_ms: 0,
        }
    }

    fn retry_pause_ms(&self) -> u64 {
        RETRY_PAUSE_MS
            .saturating_mul(1 << self.consecutive_failures.min(10))
            .min(MAX_RETRY_PAUSE_MS)
    }

    pub fn config(&self) -> &NotificationConfig {
        &self.config
    }

    /// Deliver one notification.
    pub fn deliver(&mut self, notification: &Notification) -> DeliveryOutcome {
        if !self.config.enabled {
            return DeliveryOutcome::Disabled;
        }
        if notification.severity < self.config.min_severity {
            return DeliveryOutcome::BelowSeverity;
        }
        if self.delivered.contains(&notification.id) {
            return DeliveryOutcome::Deduplicated;
        }
        let now = Instant::now();
        while self
            .sent_at
            .front()
            .is_some_and(|sent| now.duration_since(*sent) >= Duration::from_secs(60))
        {
            self.sent_at.pop_front();
        }
        if self.sent_at.len() >= self.config.rate_limit_per_minute as usize {
            return DeliveryOutcome::RateLimited;
        }
        let payload = notification.payload();
        if payload.len() > MAX_PAYLOAD_BYTES {
            return DeliveryOutcome::Rejected {
                error: "payload exceeds the size limit".into(),
                attempts: 0,
            };
        }
        self.sent_at.push_back(now);
        let mut last_error = String::new();
        for attempt in 1..=self.config.max_attempts {
            match send_once(&self.config, &payload) {
                Ok(status) => {
                    self.remember(notification.id.clone());
                    return DeliveryOutcome::Delivered {
                        status,
                        attempts: attempt,
                    };
                }
                Err(error) if error.is_final() => {
                    return DeliveryOutcome::Rejected {
                        error: error.to_string(),
                        attempts: attempt,
                    };
                }
                Err(error) => {
                    last_error = error.to_string();
                    if attempt < self.config.max_attempts {
                        std::thread::sleep(Duration::from_millis(
                            self.config.retry_backoff_ms.saturating_mul(attempt as u64),
                        ));
                    }
                }
            }
        }
        DeliveryOutcome::Failed {
            error: last_error,
            attempts: self.config.max_attempts,
        }
    }

    fn remember(&mut self, id: String) {
        if !self.delivered.insert(id.clone()) {
            return;
        }
        self.delivered_order.push_back(id);
        while self.delivered_order.len() > MAX_DEDUP {
            if let Some(oldest) = self.delivered_order.pop_front() {
                self.delivered.remove(&oldest);
            }
        }
        while self.sent_at.len() > MAX_RATE_ENTRIES {
            self.sent_at.pop_front();
        }
    }
}

impl From<HealthCheckError> for NotificationError {
    fn from(error: HealthCheckError) -> Self {
        match error {
            HealthCheckError::InvalidTarget(url, reason) => Self::InvalidDestination(url, reason),
            HealthCheckError::Connect(reason) => Self::Connect(reason),
            HealthCheckError::Tls(reason) => Self::Tls(reason),
            other => Self::Io(other.to_string()),
        }
    }
}

fn parse_destination(url: &str) -> Result<Target, NotificationError> {
    let target = validate_target(url)?;
    if target.scheme == Scheme::Tcp {
        return Err(NotificationError::InvalidDestination(
            url.into(),
            "scheme must be http or https".into(),
        ));
    }
    Ok(target)
}

fn is_loopback(target: &Target) -> bool {
    let host = target.host.trim_matches(['[', ']']);
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

fn send_once(config: &NotificationConfig, payload: &[u8]) -> Result<u16, NotificationError> {
    let url = config.webhook_url.as_deref().ok_or_else(|| {
        NotificationError::InvalidDestination(String::new(), "missing URL".into())
    })?;
    let destination = parse_destination(url)?;
    let secret = match &config.secret_file {
        Some(path) => Some(read_secret(path)?),
        None => None,
    };
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: HardwareScope-collector\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        destination.path,
        destination.host_header(),
        payload.len()
    );
    if let Some(secret) = secret {
        request.push_str(&format!("X-HardwareScope-Secret: {secret}\r\n"));
    }
    request.push_str("\r\n");
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(payload);

    let timeout = Duration::from_millis(config.timeout_ms);
    let (status, _) = http_exchange(&destination, &bytes, false, timeout)?;
    if !(200..300).contains(&status) {
        return Err(NotificationError::Status(status));
    }
    Ok(status)
}

fn read_secret(path: &Path) -> Result<String, NotificationError> {
    let secret = read_private(path, 4 * 1024).map_err(|error| {
        let path = path.display().to_string();
        match error {
            PrivateFileError::Io(error) => NotificationError::SecretRead(path, error),
            PrivateFileError::Permissions(mode) => NotificationError::SecretPermissions(path, mode),
        }
    })?;
    let secret = secret.trim().to_string();
    if secret.is_empty() || secret.len() > 512 || secret.contains('\r') || secret.contains('\n') {
        return Err(NotificationError::SecretRead(
            path.display().to_string(),
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "secret is empty or malformed",
            ),
        ));
    }
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    fn notification(id: &str) -> Notification {
        Notification {
            id: id.into(),
            alert_event_id: 1,
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            rule_id: "r_1".into(),
            state: "firing".into(),
            severity: EventSeverity::Warning,
            title: "High CPU".into(),
            message: "cpu.utilization is 95".into(),
            timestamp_ms: 1_000,
        }
    }

    /// Minimal local webhook. `responses` are returned in order.
    fn webhook(responses: Vec<&'static str>) -> (String, Receiver<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    if let Some(position) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..position]).to_string();
                        let length = head
                            .lines()
                            .find_map(|line| line.strip_prefix("Content-Length: "))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        while request.len() < position + 4 + length {
                            let read = stream.read(&mut buffer).unwrap_or(0);
                            if read == 0 {
                                break;
                            }
                            request.extend_from_slice(&buffer[..read]);
                        }
                        break;
                    }
                }
                let _ = sender.send(request);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (address, receiver)
    }

    fn config(address: &str) -> NotificationConfig {
        NotificationConfig {
            enabled: true,
            webhook_url: Some(format!("http://{address}/hook")),
            timeout_ms: 2_000,
            max_attempts: 3,
            retry_backoff_ms: 1,
            ..NotificationConfig::default()
        }
    }

    #[test]
    fn delivers_bounded_json_payload() {
        let (address, requests) = webhook(vec!["HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"]);
        let mut notifier = Notifier::new(config(&address));
        let outcome = notifier.deliver(&notification("alert-1-firing"));
        assert!(
            matches!(
                outcome,
                DeliveryOutcome::Delivered {
                    status: 200,
                    attempts: 1
                }
            ),
            "{outcome:?}"
        );
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        let text = String::from_utf8_lossy(&request);
        assert!(text.starts_with("POST /hook HTTP/1.1"));
        assert!(text.contains("hardwarescope.notification"));
        assert!(text.contains("alert-1-firing"));
        assert!(!text.contains("host_key"));
    }

    #[test]
    fn retries_then_succeeds_and_reports_failure() {
        let (address, _requests) =
            webhook(vec!["HTTP/1.1 500 Oops\r\n\r\n", "HTTP/1.1 200 OK\r\n\r\n"]);
        let mut notifier = Notifier::new(config(&address));
        let outcome = notifier.deliver(&notification("alert-2-firing"));
        assert!(
            matches!(outcome, DeliveryOutcome::Delivered { attempts: 2, .. }),
            "{outcome:?}"
        );

        let (address, _requests) = webhook(vec!["HTTP/1.1 500 Oops\r\n\r\n"; 3]);
        let mut notifier = Notifier::new(config(&address));
        let outcome = notifier.deliver(&notification("alert-3-firing"));
        assert!(
            matches!(outcome, DeliveryOutcome::Failed { attempts: 3, .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn deduplicates_and_rate_limits() {
        let (address, _requests) = webhook(vec!["HTTP/1.1 200 OK\r\n\r\n"; 2]);
        let mut settings = config(&address);
        settings.rate_limit_per_minute = 2;
        let mut notifier = Notifier::new(settings);
        assert!(matches!(
            notifier.deliver(&notification("a")),
            DeliveryOutcome::Delivered { .. }
        ));
        assert_eq!(
            notifier.deliver(&notification("a")),
            DeliveryOutcome::Deduplicated
        );
        assert!(matches!(
            notifier.deliver(&notification("b")),
            DeliveryOutcome::Delivered { .. }
        ));
        assert_eq!(
            notifier.deliver(&notification("c")),
            DeliveryOutcome::RateLimited
        );
    }

    #[test]
    fn disabled_and_low_severity_never_contact_the_network() {
        let mut notifier = Notifier::new(NotificationConfig::default());
        assert_eq!(
            notifier.deliver(&notification("a")),
            DeliveryOutcome::Disabled
        );

        let (address, _requests) = webhook(vec![]);
        let mut settings = config(&address);
        settings.min_severity = EventSeverity::Critical;
        let mut notifier = Notifier::new(settings);
        assert_eq!(
            notifier.deliver(&notification("a")),
            DeliveryOutcome::BelowSeverity
        );
        assert!(matches!(
            notifier.deliver(&Notification {
                severity: EventSeverity::Critical,
                ..notification("b")
            }),
            DeliveryOutcome::Failed { .. }
        ));
    }

    #[test]
    fn insecure_remote_http_is_rejected_unless_explicitly_allowed() {
        let mut settings = NotificationConfig {
            enabled: true,
            webhook_url: Some("http://example.com/hook".into()),
            ..NotificationConfig::default()
        };
        assert!(settings.validate().is_err());
        settings.allow_insecure_http = true;
        assert!(settings.validate().is_ok());
        settings.webhook_url = Some("https://example.com/hook".into());
        settings.allow_insecure_http = false;
        assert!(settings.validate().is_ok());
        settings.webhook_url = Some("ftp://example.com".into());
        assert!(settings.validate().is_err());
    }

    #[test]
    fn alert_events_are_delivered_once_with_recorded_status() {
        use hardwarescope_fleet_test_support::*;
        let storage = storage_with_alert(1_000);
        let (address, requests) =
            webhook(vec!["HTTP/1.1 200 OK\r\n\r\n", "HTTP/1.1 200 OK\r\n\r\n"]);
        let mut notifier = Notifier::new(config(&address));
        let mut seen = HashSet::new();
        let handled = deliver_once(&storage, &mut notifier, &mut seen, 2_000);
        assert_eq!(handled.len(), 1);
        assert!(matches!(handled[0].1, DeliveryOutcome::Delivered { .. }));
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        let text = String::from_utf8_lossy(&request);
        assert!(text.contains("Alert firing"));
        // Repeating the scan does not deliver again.
        assert!(deliver_once(&storage, &mut notifier, &mut seen, 3_000).is_empty());
        let history = storage.notification_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].status, "delivered");
        assert!(!history[0].destination.contains("/hook"));

        // Recovery is a separate notification for the same event.
        storage.close_alert_event(1, 12.0, 4_000).unwrap();
        let handled = deliver_once(&storage, &mut notifier, &mut seen, 5_000);
        assert_eq!(handled.len(), 1);
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(String::from_utf8_lossy(&request).contains("Alert recovered"));
        assert_eq!(storage.notification_history(10).unwrap().len(), 2);
    }

    #[test]
    fn recovery_of_a_long_running_alert_is_announced() {
        use hardwarescope_fleet_test_support::*;
        let storage = storage_with_alert(1_000);
        let (address, _requests) = webhook(vec!["HTTP/1.1 200 OK\r\n\r\n"; 2]);
        let mut notifier = Notifier::new(config(&address));
        let mut seen = HashSet::new();
        assert_eq!(
            deliver_once(&storage, &mut notifier, &mut seen, 2_000).len(),
            1
        );
        // Still open after the scan window: nothing new, and nothing kept.
        let later = 2_000 + 2 * SCAN_WINDOW_MS;
        assert!(deliver_once(&storage, &mut notifier, &mut seen, later).is_empty());
        assert!(seen.is_empty());

        storage.close_alert_event(1, 12.0, later).unwrap();
        let handled = deliver_once(&storage, &mut notifier, &mut seen, later + 1);
        assert_eq!(handled.len(), 1);
        assert!(matches!(handled[0].1, DeliveryOutcome::Delivered { .. }));
        assert!(deliver_once(&storage, &mut notifier, &mut seen, later + 2).is_empty());
    }

    #[test]
    fn a_failed_notification_is_sent_when_the_destination_returns() {
        use hardwarescope_fleet_test_support::*;
        let storage = storage_with_alert(1_000);
        let mut settings = config("http://127.0.0.1:9/hook");
        settings.max_attempts = 1;
        let mut notifier = Notifier::new(settings);
        let mut seen = HashSet::new();
        let first = deliver_once(&storage, &mut notifier, &mut seen, 2_000);
        assert!(matches!(first[0].1, DeliveryOutcome::Failed { .. }));
        // Nothing is sent or recorded again during the pause.
        assert!(deliver_once(&storage, &mut notifier, &mut seen, 3_000).is_empty());
        assert_eq!(storage.notification_history(10).unwrap().len(), 1);

        let (address, requests) = webhook(vec!["HTTP/1.1 200 OK\r\n\r\n"]);
        notifier.config = config(&address);
        let later = 2_000 + RETRY_PAUSE_MS;
        let second = deliver_once(&storage, &mut notifier, &mut seen, later);
        assert!(matches!(second[0].1, DeliveryOutcome::Delivered { .. }));
        requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(deliver_once(&storage, &mut notifier, &mut seen, later + 1).is_empty());
        assert!(notifier.waiting.is_empty());
    }

    #[test]
    fn a_rate_limited_notification_is_sent_later() {
        use hardwarescope_fleet_test_support::*;
        let storage = storage_with_alert(1_000);
        let (address, _requests) = webhook(vec!["HTTP/1.1 200 OK\r\n\r\n"]);
        let mut settings = config(&address);
        settings.rate_limit_per_minute = 1;
        let mut notifier = Notifier::new(settings);
        notifier.sent_at.push_back(Instant::now());
        let mut seen = HashSet::new();
        let first = deliver_once(&storage, &mut notifier, &mut seen, 2_000);
        assert_eq!(first[0].1, DeliveryOutcome::RateLimited);
        assert!(deliver_once(&storage, &mut notifier, &mut seen, 3_000).is_empty());
        // The minute passed.
        notifier.sent_at.clear();
        let second = deliver_once(&storage, &mut notifier, &mut seen, 4_000);
        assert!(matches!(second[0].1, DeliveryOutcome::Delivered { .. }));
        assert_eq!(storage.notification_history(10).unwrap().len(), 2);
    }

    #[test]
    fn a_refused_payload_is_not_repeated() {
        use hardwarescope_fleet_test_support::*;
        let storage = storage_with_alert(1_000);
        let (address, _requests) = webhook(vec!["HTTP/1.1 400 Bad Request\r\n\r\n"]);
        let mut notifier = Notifier::new(config(&address));
        let mut seen = HashSet::new();
        let outcome = deliver_once(&storage, &mut notifier, &mut seen, 2_000)
            .remove(0)
            .1;
        assert!(
            matches!(outcome, DeliveryOutcome::Rejected { attempts: 1, .. }),
            "{outcome:?}"
        );
        let later = 2_000 + MAX_RETRY_PAUSE_MS;
        assert!(deliver_once(&storage, &mut notifier, &mut seen, later).is_empty());
    }

    #[test]
    fn a_restart_resumes_only_undelivered_notifications() {
        use hardwarescope_fleet_test_support::*;
        let storage = storage_with_alert(1_000);
        // Notifications were never attempted: an old alert stays silent.
        assert_eq!(seen_at_start(&storage, 2_000).len(), 1);
        let record = |status| {
            storage
                .record_notification(1, "webhook", "", "{}", status, 1, None, 2_000)
                .unwrap()
        };
        for status in ["failed", "rate_limited", "postponed"] {
            record(status);
            assert!(seen_at_start(&storage, 3_000).is_empty(), "{status}");
        }
        for status in ["delivered", "rejected", "below_severity"] {
            record(status);
            assert_eq!(seen_at_start(&storage, 3_000).len(), 1, "{status}");
        }
    }

    #[test]
    fn retry_pauses_grow_to_a_limit() {
        let mut notifier = Notifier::new(NotificationConfig::default());
        assert_eq!(notifier.retry_pause_ms(), RETRY_PAUSE_MS);
        notifier.consecutive_failures = 1;
        assert_eq!(notifier.retry_pause_ms(), 2 * RETRY_PAUSE_MS);
        notifier.consecutive_failures = u32::MAX;
        assert_eq!(notifier.retry_pause_ms(), MAX_RETRY_PAUSE_MS);
    }

    /// Small local helpers for the notification integration test.
    mod hardwarescope_fleet_test_support {
        use super::super::*;
        use crate::fleet::alerts::{AlertRule, AlertScope, Comparison, Evidence};
        use crate::fleet::protocol::HostRegistration;
        use crate::fleet::storage::FleetStorage;

        pub fn storage_with_alert(now: u64) -> FleetStorage {
            let storage = FleetStorage::in_memory().unwrap();
            let host_id = "h_0123456789abcdef0123456789abcdef";
            storage
                .upsert_host(
                    &HostRegistration {
                        display_name: "host".into(),
                        ..Default::default()
                    },
                    host_id,
                    1,
                    now,
                )
                .unwrap();
            let rule = AlertRule {
                rule_id: "r_1".into(),
                name: "High CPU".into(),
                enabled: true,
                scope: AlertScope::All,
                metric: "cpu.utilization".into(),
                comparison: Comparison::Above,
                threshold: 80.0,
                min_duration_ms: 0,
                hysteresis: 5.0,
                cooldown_ms: 0,
                severity: EventSeverity::Warning,
                description: String::new(),
            };
            storage.save_alert_rule(&rule).unwrap();
            let evidence = Evidence {
                metric: "cpu.utilization".into(),
                value: 95.0,
                threshold: 80.0,
                comparison: Comparison::Above,
                breached_since_ms: now,
                evaluated_at_ms: now,
                samples: vec![95.0],
            };
            storage
                .open_alert_event(&rule, host_id, &evidence, now)
                .unwrap();
            storage
        }
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path().join("secret");
        std::fs::write(&path, "top-secret\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            read_secret(&path),
            Err(NotificationError::SecretPermissions(..))
        ));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_secret(&path).unwrap(), "top-secret");
    }
}
