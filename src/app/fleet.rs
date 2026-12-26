//! Desktop fleet view state.
//!
//! The desktop opens the collector database strictly read-only. It never
//! migrates, writes or deletes collector data, and the whole application stays
//! usable when no collector is configured.

use std::path::{Path, PathBuf};

use hardwarescope::fleet::alerts::AlertEventRow;
use hardwarescope::fleet::correlate::{
    self, ClockQuality, CorrelationFinding, CorrelationWindow, HostObservation,
};
use hardwarescope::fleet::evidence::{ExportOptions, InfrastructureEvidence};
use hardwarescope::fleet::protocol::now_ms;
use hardwarescope::fleet::report;
use hardwarescope::fleet::storage::{
    AnomalyRow, ContainerRow, FleetStorage, HostSummary, PowerReading, ServiceCheckRow, ServiceRow,
    StoredEvent,
};
use hardwarescope::history::SeriesPoint;

/// Aggregated counters shown at the top of the fleet workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetTotals {
    pub hosts: usize,
    pub online: usize,
    pub disconnected: usize,
    pub open_alerts: usize,
    pub containers: usize,
    pub failed_services: usize,
}

/// Fleet workspace state.
#[derive(Debug, Default)]
pub struct FleetUi {
    pub database_path: Option<PathBuf>,
    pub hosts: Vec<HostSummary>,
    pub selected: Option<String>,
    pub events: Vec<StoredEvent>,
    pub alerts: Vec<AlertEventRow>,
    pub containers: Vec<ContainerRow>,
    pub services: Vec<ServiceRow>,
    pub checks: Vec<ServiceCheckRow>,
    /// Newest power readings of the selected host.
    pub power: Vec<PowerReading>,
    pub error: Option<String>,
    pub loaded_at_ms: u64,
    /// Remote investigation for the selected host, when opened.
    pub benchmarks: Vec<hardwarescope::fleet::storage::BenchmarkRequestRow>,
    pub benchmark_result: Option<String>,
    pub selected_benchmark: Option<String>,
    pub benchmark_workload: usize,
    pub benchmark_duration: usize,
    pub benchmark_threads: usize,
    pub management_address: Option<String>,
    pub management_server_name: String,
    pub management_ca_certificate: Option<PathBuf>,
    pub management_token_file: Option<PathBuf>,
    pub management_message: Option<String>,
    pub management_pending: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Optional owner grant file and public key for read-only verification.
    pub grant_file: Option<PathBuf>,
    pub owner_public_key: Option<String>,
    pub investigation: Option<RemoteInvestigation>,
}

/// Workloads offered by the bounded remote benchmark form. GPU workloads are
/// deliberately absent.
pub const BENCHMARK_WORKLOADS: [&str; 5] = [
    "cpu_integer",
    "cpu_float",
    "memory_copy",
    "memory_latency",
    "compression_zstd",
];
pub const BENCHMARK_DURATIONS_MS: [u64; 3] = [1_000, 5_000, 30_000];
pub const BENCHMARK_THREADS: [u32; 3] = [1, 2, 4];

/// Owner-grant verification counts for the visible benchmark requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GrantSummary {
    pub valid: usize,
    pub no_grant: usize,
    pub invalid: usize,
    pub not_configured: usize,
    pub file_error: usize,
}

/// Classification of the age of the newest telemetry observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFreshness {
    /// The host has never delivered telemetry.
    Never,
    /// The newest observation is within the stale window.
    Fresh,
    /// The newest observation is older than the stale window.
    Stale,
}

/// Power sources without a reading in this time before the last telemetry are
/// not listed.
const POWER_WINDOW_MS: u64 = 10 * 60 * 1_000;

/// Human-readable age plus an explicit freshness classification.
///
/// A timestamp in the future (wall-clock skew) is never reported as a negative
/// age; it is clamped to "now" and stays `Fresh`.
pub fn data_freshness(
    now_ms: u64,
    last_ms: Option<u64>,
    stale_after_ms: u64,
) -> (String, DataFreshness) {
    let Some(last) = last_ms else {
        return ("never".to_string(), DataFreshness::Never);
    };
    let age = now_ms.saturating_sub(last);
    let label = if age < 1_000 {
        format!("{age} ms ago")
    } else if age < 60_000 {
        format!("{} s ago", age / 1_000)
    } else if age < 3_600_000 {
        format!("{} min ago", age / 60_000)
    } else if age < 86_400_000 {
        format!("{} h ago", age / 3_600_000)
    } else {
        format!("{} d ago", age / 86_400_000)
    };
    let state = if age > stale_after_ms {
        DataFreshness::Stale
    } else {
        DataFreshness::Fresh
    };
    (label, state)
}

/// Qualitative summary of a host's state, derived only from collector data
/// HardwareScope already receives. It is not a hardware health score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostDiagnosticLevel {
    Healthy,
    Attention,
    Unknown,
}

impl HostDiagnosticLevel {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Attention => "attention",
            Self::Unknown => "unknown",
        }
    }
}

/// Bounded local diagnostic summary with explicit reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDiagnosticSummary {
    pub level: HostDiagnosticLevel,
    pub reasons: Vec<String>,
}

/// Summarize availability, telemetry freshness and collector-reported counts.
///
/// Every reason is derived from already authorized data; no new remote
/// information is collected and no arbitrary health score is invented.
pub fn host_diagnostic_summary(
    availability: hardwarescope::fleet::storage::AgentAvailability,
    last_telemetry_ms: Option<u64>,
    open_alerts: u64,
    failed_services: u64,
    now_ms: u64,
    stale_after_ms: u64,
) -> HostDiagnosticSummary {
    use hardwarescope::fleet::storage::AgentAvailability;

    let mut reasons = Vec::new();
    let mut attention = false;
    match availability {
        AgentAvailability::Online => {}
        AgentAvailability::Delayed => {
            reasons.push("agent contact delayed".to_string());
            attention = true;
        }
        AgentAvailability::TemporarilyDisconnected => {
            reasons.push("agent temporarily disconnected".to_string());
            attention = true;
        }
        AgentAvailability::Unreachable => {
            reasons.push("agent unreachable".to_string());
            attention = true;
        }
        AgentAvailability::Unknown => {
            reasons.push("no authenticated contact yet".to_string());
            return HostDiagnosticSummary {
                level: HostDiagnosticLevel::Unknown,
                reasons,
            };
        }
        AgentAvailability::Disabled => {
            reasons.push("host disabled".to_string());
            attention = true;
        }
        AgentAvailability::Revoked => {
            reasons.push("host revoked".to_string());
            attention = true;
        }
    }
    if open_alerts > 0 {
        reasons.push(format!("{open_alerts} open alert(s)"));
        attention = true;
    }
    if failed_services > 0 {
        reasons.push(format!("{failed_services} failed service(s)"));
        attention = true;
    }
    let (age, freshness) = data_freshness(now_ms, last_telemetry_ms, stale_after_ms);
    match freshness {
        DataFreshness::Never => {
            reasons.push("no telemetry yet".to_string());
            attention = true;
        }
        DataFreshness::Stale => {
            reasons.push(format!("telemetry {age}"));
            attention = true;
        }
        DataFreshness::Fresh => {}
    }
    if !attention {
        reasons.push("recent contact and telemetry, no open alerts".to_string());
    }
    HostDiagnosticSummary {
        level: if attention {
            HostDiagnosticLevel::Attention
        } else {
            HostDiagnosticLevel::Healthy
        },
        reasons,
    }
}

/// Human-readable lifecycle progress derived only from stored timestamps.
/// Fine-grained workload progress is not reported by the agent.
pub fn benchmark_progress(
    row: &hardwarescope::fleet::storage::BenchmarkRequestRow,
    now_ms: u64,
) -> String {
    match row.status.as_str() {
        "pending" => {
            if row.expires_at_ms <= now_ms {
                "queued · expired".to_string()
            } else {
                format!("queued · expires in {} ms", row.expires_at_ms - now_ms)
            }
        }
        "running" => {
            let started = row.started_at_ms.unwrap_or(row.issued_at_ms);
            format!(
                "running · {} ms elapsed of {} ms requested",
                now_ms.saturating_sub(started),
                row.duration_ms
            )
        }
        "interrupted" => match row.started_at_ms {
            Some(started) => format!(
                "interrupted · ran {} ms of {} ms requested",
                row.completed_at_ms
                    .unwrap_or(now_ms)
                    .saturating_sub(started),
                row.duration_ms
            ),
            None => "interrupted".to_string(),
        },
        "completed" => "completed".to_string(),
        "failed" => "failed".to_string(),
        "rejected" => "rejected".to_string(),
        "cancelled" => "cancelled".to_string(),
        "expired" => "expired".to_string(),
        other => format!("state {other}"),
    }
}

/// Selectable investigation ranges.
pub const RANGE_CHOICES: [(u64, &str); 4] = [
    (15 * 60 * 1000, "15m"),
    (60 * 60 * 1000, "1h"),
    (6 * 60 * 60 * 1000, "6h"),
    (24 * 60 * 60 * 1000, "24h"),
];

/// Exact statistics for one comparison window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowStats {
    pub count: u64,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Before/during/after comparison around an anchor time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteComparison {
    pub anchor_ms: u64,
    pub window_ms: u64,
    pub before: WindowStats,
    pub during: WindowStats,
    pub after: WindowStats,
}

/// State of one remote investigation.
#[derive(Debug, Clone, Default)]
pub struct RemoteInvestigation {
    pub host_id: String,
    pub from_ms: u64,
    pub to_ms: u64,
    pub range_ms: u64,
    pub metrics: Vec<String>,
    pub metric: Option<String>,
    pub series: Vec<SeriesPoint>,
    pub anomalies: Vec<AnomalyRow>,
    pub alerts: Vec<AlertEventRow>,
    pub events: Vec<StoredEvent>,
    pub comparison: Option<RemoteComparison>,
    /// Index into `series` for step replay.
    pub replay_position: Option<usize>,
    pub replay_playing: bool,
    pub replay_elapsed_ms: u64,
    pub replay_anchor: Option<usize>,
    pub correlations: Vec<hardwarescope::fleet::correlate::CorrelationFinding>,
    pub clock_quality: hardwarescope::fleet::correlate::ClockQuality,
    pub message: Option<String>,
}

impl RemoteInvestigation {
    /// Current replay sample.
    pub fn replay_sample(&self) -> Option<&SeriesPoint> {
        self.series.get(self.replay_position?)
    }

    pub fn chart_points(&self) -> Vec<SeriesPoint> {
        self.series.clone()
    }

    /// Advance timed replay by elapsed wall time. Stops at the last sample.
    pub fn advance_replay(&mut self, elapsed_ms: u64) {
        if !self.replay_playing || self.series.is_empty() {
            return;
        }
        let anchor = self.replay_anchor.unwrap_or(0);
        self.replay_elapsed_ms = self.replay_elapsed_ms.saturating_add(elapsed_ms);
        let base = self
            .series
            .get(anchor)
            .map(|point| point.at_ms)
            .unwrap_or(0);
        let target = base.saturating_add(self.replay_elapsed_ms);
        let mut position = self.replay_position.unwrap_or(anchor);
        while position + 1 < self.series.len() && self.series[position + 1].at_ms <= target {
            position += 1;
        }
        self.replay_position = Some(position);
        if position + 1 >= self.series.len() {
            self.replay_playing = false;
        }
    }
}

/// Locale key describing what the collector can honestly say about the
/// local-owner grant for a benchmark request state. The collector never sees
/// the signature or the owner key.
pub fn grant_display_key(status: &str) -> &'static str {
    match status {
        "pending" => "fleet.grant_pending",
        "running" => "fleet.grant_verified",
        "completed" | "failed" => "fleet.grant_ran",
        "rejected" => "fleet.grant_rejected",
        "interrupted" => "fleet.grant_interrupted",
        "cancelled" | "expired" => "fleet.grant_not_run",
        _ => "fleet.grant_unknown",
    }
}

/// Exact statistics over `[start, end)`.
pub fn window_stats(series: &[SeriesPoint], start: u64, end: u64) -> WindowStats {
    let mut stats = WindowStats::default();
    let mut sum = 0.0;
    for point in series {
        if point.at_ms < start || point.at_ms >= end {
            continue;
        }
        let Some(value) = point.value.filter(|value| value.is_finite()) else {
            continue;
        };
        stats.count += 1;
        sum += value;
        stats.min = Some(stats.min.map_or(value, |min| min.min(value)));
        stats.max = Some(stats.max.map_or(value, |max| max.max(value)));
    }
    if stats.count > 0 {
        stats.mean = Some(sum / stats.count as f64);
    }
    stats
}

/// Build a before/during/after comparison around `anchor`.
pub fn compare_windows(series: &[SeriesPoint], anchor: u64, window: u64) -> RemoteComparison {
    let window = window.max(1);
    RemoteComparison {
        anchor_ms: anchor,
        window_ms: window,
        before: window_stats(series, anchor.saturating_sub(window), anchor),
        during: window_stats(series, anchor, anchor.saturating_add(window)),
        after: window_stats(
            series,
            anchor.saturating_add(window),
            anchor.saturating_add(window * 2),
        ),
    }
}

/// Load evidence-based correlations across every registered host. Findings keep
/// their evidence class; temporal coincidence is never reported as causation.
pub fn load_correlations(
    storage: &FleetStorage,
    from_ms: u64,
    to_ms: u64,
    now: u64,
) -> (Vec<CorrelationFinding>, ClockQuality) {
    let hosts = storage.hosts(1_000, None).unwrap_or_default();
    let mut observations = Vec::new();
    let mut qualities = Vec::new();
    for host in hosts.iter().take(200) {
        if let Ok(quality) = storage.host_clock_quality(&host.host_id) {
            qualities.push(quality);
        }
        for event in storage
            .events(&host.host_id, Some(from_ms), 1_000)
            .unwrap_or_default()
            .into_iter()
            .filter(|event| event.timestamp_ms <= to_ms)
        {
            observations.push(HostObservation {
                host_id: host.host_id.clone(),
                kind: event.kind,
                metric: None,
                timestamp_ms: event.timestamp_ms,
                value: None,
                severity: event.severity,
                message: event.message,
            });
        }
        for alert in storage
            .alert_history(&host.host_id, 500)
            .unwrap_or_default()
            .into_iter()
            .filter(|alert| alert.started_at_ms <= to_ms)
        {
            observations.push(HostObservation {
                host_id: host.host_id.clone(),
                kind: if alert.ended_at_ms.is_some() {
                    "alert_recovered".into()
                } else {
                    "alert_firing".into()
                },
                metric: None,
                timestamp_ms: alert.started_at_ms,
                value: alert.value,
                severity: alert.severity,
                message: alert.message,
            });
        }
        for anomaly in storage
            .anomalies(&host.host_id, from_ms, to_ms, 500)
            .unwrap_or_default()
        {
            observations.push(HostObservation {
                host_id: host.host_id.clone(),
                kind: "anomaly".into(),
                metric: Some(anomaly.metric),
                timestamp_ms: anomaly.timestamp_ms,
                value: Some(anomaly.value),
                severity: "warning".into(),
                message: format!(
                    "anomaly value {:.3}, expected {:.3} ({})",
                    anomaly.value, anomaly.expected, anomaly.method
                ),
            });
        }
        if matches!(
            storage.availability(&host.host_id, now, 15_000, 60_000),
            Ok(hardwarescope::fleet::storage::AgentAvailability::Unreachable)
        ) {
            observations.push(HostObservation {
                host_id: host.host_id.clone(),
                kind: "host_unreachable".into(),
                metric: None,
                timestamp_ms: now,
                value: None,
                severity: "warning".into(),
                message:
                    "no recent authenticated contact; this does not prove the host is powered off"
                        .into(),
            });
        }
    }
    let clock_quality = if !qualities.is_empty()
        && qualities
            .iter()
            .all(|quality| *quality == ClockQuality::Synchronized)
    {
        ClockQuality::Synchronized
    } else if qualities.contains(&ClockQuality::Unsynchronized) {
        ClockQuality::Unsynchronized
    } else {
        ClockQuality::Unknown
    };
    (
        correlate::correlate(
            &observations,
            &[],
            clock_quality,
            CorrelationWindow::default(),
        ),
        clock_quality,
    )
}

impl FleetUi {
    pub fn new(database_path: Option<PathBuf>) -> Self {
        Self {
            database_path,
            ..Self::default()
        }
    }

    /// Configure the optional management endpoint used for typed benchmark
    /// submission and cancellation.
    pub fn configure_management(
        &mut self,
        address: Option<String>,
        server_name: Option<String>,
        ca_certificate: Option<PathBuf>,
        token_file: Option<PathBuf>,
    ) {
        self.management_address = address;
        self.management_server_name = server_name.unwrap_or_else(|| "localhost".to_string());
        self.management_ca_certificate = ca_certificate;
        self.management_token_file = token_file;
    }

    /// Configure the optional read-only owner grant view.
    pub fn configure_authorization(
        &mut self,
        grant_file: Option<PathBuf>,
        owner_public_key: Option<String>,
    ) {
        self.grant_file = grant_file;
        self.owner_public_key = owner_public_key;
    }

    /// Grant status for one request, verified against the configured owner
    /// public key. Never creates a grant.
    pub fn grant_status_for(
        &self,
        request_id: &str,
    ) -> hardwarescope::fleet::benchmark_auth::GrantStatus {
        hardwarescope::fleet::benchmark_auth::grant_status(
            request_id,
            self.grant_file.as_deref(),
            self.owner_public_key.as_deref(),
        )
    }

    /// Typed request that the current form would submit.
    pub fn benchmark_preview(&self) -> Option<hardwarescope::fleet::management::ManagementRequest> {
        use hardwarescope::fleet::management::ManagementRequest;
        let host_id = self.selected.clone()?;
        Some(ManagementRequest::SubmitBenchmark {
            host_id,
            workload: BENCHMARK_WORKLOADS
                .get(self.benchmark_workload)
                .unwrap_or(&BENCHMARK_WORKLOADS[0])
                .to_string(),
            duration_ms: BENCHMARK_DURATIONS_MS
                .get(self.benchmark_duration)
                .copied()
                .unwrap_or(BENCHMARK_DURATIONS_MS[0]),
            threads: BENCHMARK_THREADS
                .get(self.benchmark_threads)
                .copied()
                .unwrap_or(BENCHMARK_THREADS[0]),
            storage_file_bytes: 0,
            ttl_ms: 900_000,
        })
    }

    /// Submit the typed request on a worker thread. This queues a request; it
    /// never authorizes execution.
    pub fn submit_benchmark(&mut self) {
        let Some(request) = self.benchmark_preview() else {
            self.management_message = Some("Select a host first.".into());
            return;
        };
        self.spawn_management(request);
    }

    /// Cancel the selected queued request (best effort; running jobs cannot be
    /// stopped remotely).
    pub fn cancel_selected_benchmark(&mut self) {
        let Some(request_id) = self.selected_benchmark.clone() else {
            self.management_message = Some("Select a benchmark request first.".into());
            return;
        };
        let status = self
            .benchmarks
            .iter()
            .find(|row| row.request_id == request_id)
            .map(|row| row.status.clone())
            .unwrap_or_default();
        match status.as_str() {
            "pending" => {}
            "running" => {
                self.management_message = Some(
                    "Running work cannot be stopped remotely; cancellation only affects queued requests."
                        .into(),
                );
                return;
            }
            other if !other.is_empty() => {
                self.management_message = Some(format!(
                    "Request is already terminal ({other}); nothing to cancel."
                ));
                return;
            }
            _ => {
                self.management_message =
                    Some("Request state is unknown; refresh before cancelling.".into());
                return;
            }
        }
        self.spawn_management(
            hardwarescope::fleet::management::ManagementRequest::CancelBenchmark { request_id },
        );
    }

    /// Selected benchmark row, if any.
    pub fn selected_benchmark_row(
        &self,
    ) -> Option<&hardwarescope::fleet::storage::BenchmarkRequestRow> {
        let selected = self.selected_benchmark.as_ref()?;
        self.benchmarks
            .iter()
            .find(|row| &row.request_id == selected)
    }

    /// Counts of request lifecycle states currently visible.
    pub fn benchmark_state_counts(&self) -> std::collections::BTreeMap<String, usize> {
        let mut counts = std::collections::BTreeMap::new();
        for row in &self.benchmarks {
            *counts.entry(row.status.clone()).or_insert(0) += 1;
        }
        counts
    }

    /// Counts of owner-grant verification results for visible requests.
    pub fn grant_summary(&self) -> GrantSummary {
        use hardwarescope::fleet::benchmark_auth::GrantStatus;
        let mut summary = GrantSummary::default();
        for row in &self.benchmarks {
            match self.grant_status_for(&row.request_id) {
                GrantStatus::Valid => summary.valid += 1,
                GrantStatus::NoGrant => summary.no_grant += 1,
                GrantStatus::InvalidSignature => summary.invalid += 1,
                GrantStatus::NotConfigured => summary.not_configured += 1,
                GrantStatus::FileError => summary.file_error += 1,
            }
        }
        summary
    }

    fn spawn_management(&mut self, request: hardwarescope::fleet::management::ManagementRequest) {
        use hardwarescope::fleet::management::ManagementClient;
        let (Some(address), Some(ca), Some(token)) = (
            self.management_address.clone(),
            self.management_ca_certificate.clone(),
            self.management_token_file.clone(),
        ) else {
            self.management_message =
                Some("Management endpoint is not configured in Settings.".into());
            return;
        };
        let client = ManagementClient {
            address,
            server_name: self.management_server_name.clone(),
            ca_certificate: ca,
            token_file: token,
            timeout: std::time::Duration::from_secs(10),
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.management_pending = Some(receiver);
        self.management_message = Some("Contacting the collector…".into());
        std::thread::spawn(move || {
            let result = client
                .call(&request)
                .map(|response| response.message)
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
    }

    /// Drain a finished management call. Returns true when state changed.
    pub fn poll_management(&mut self) -> bool {
        let Some(receiver) = &self.management_pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(message)) => {
                self.management_pending = None;
                self.management_message = Some(message);
                self.reload();
                true
            }
            Ok(Err(error)) => {
                self.management_pending = None;
                self.management_message = Some(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.management_pending = None;
                self.management_message = Some("Management worker exited.".into());
                true
            }
        }
    }

    /// Reload hosts and the selected host's details from the collector
    /// database. Errors are reported in the UI instead of panicking.
    pub fn reload(&mut self) {
        self.error = None;
        self.hosts.clear();
        self.events.clear();
        self.alerts.clear();
        self.containers.clear();
        self.services.clear();
        self.checks.clear();
        self.power.clear();
        self.benchmarks.clear();
        self.benchmark_result = None;
        let Some(path) = self.database_path.clone() else {
            self.error = Some("No collector database is configured.".into());
            return;
        };
        if !path.exists() {
            self.error = Some(format!(
                "Collector database {} does not exist.",
                path.display()
            ));
            return;
        }
        let storage = match FleetStorage::open_read_only(&path) {
            Ok(storage) => storage,
            Err(error) => {
                self.error = Some(format!("Collector database could not be opened: {error}"));
                return;
            }
        };
        self.loaded_at_ms = now_ms();
        match storage.host_summaries(self.loaded_at_ms, 15_000, 60_000) {
            Ok(hosts) => self.hosts = hosts,
            Err(error) => {
                self.error = Some(format!("Host list could not be read: {error}"));
                return;
            }
        }
        if self
            .selected
            .as_ref()
            .is_none_or(|selected| !self.hosts.iter().any(|host| &host.host.host_id == selected))
        {
            self.selected = self.hosts.first().map(|host| host.host.host_id.clone());
        }
        self.reload_details(&storage);
        if self.investigation.is_some() {
            let still_exists = self.investigation.as_ref().is_some_and(|investigation| {
                self.hosts
                    .iter()
                    .any(|host| host.host.host_id == investigation.host_id)
            });
            if still_exists {
                self.reload_investigation();
            } else {
                self.investigation = None;
            }
        }
    }

    fn reload_details(&mut self, storage: &FleetStorage) {
        let Some(selected) = self.selected.clone() else {
            return;
        };
        self.events = storage.events(&selected, None, 200).unwrap_or_default();
        self.alerts = storage.alert_history(&selected, 100).unwrap_or_default();
        self.containers = storage.containers(&selected).unwrap_or_default();
        self.services = storage.services(&selected).unwrap_or_default();
        self.checks = storage.service_checks(&selected).unwrap_or_default();
        // Relative to the last telemetry, so a host that is offline still shows
        // what it measured.
        self.power = self
            .selected_summary()
            .and_then(|host| host.host.last_telemetry_ms)
            .and_then(|last| {
                storage
                    .latest_power(&selected, last.saturating_sub(POWER_WINDOW_MS))
                    .ok()
            })
            .unwrap_or_default();
        self.benchmarks = storage
            .benchmark_requests(Some(&selected), 100)
            .unwrap_or_default();
        if let Some(request) = &self.selected_benchmark {
            self.benchmark_result = storage.benchmark_result(request).unwrap_or_default();
        }
    }

    /// Open the remote investigation for the selected host with a one-hour
    /// default range. Reuses the same stored telemetry as the host details.
    pub fn open_investigation(&mut self) {
        let Some(host) = self.selected.clone() else {
            return;
        };
        let now = if self.loaded_at_ms > 0 {
            self.loaded_at_ms
        } else {
            now_ms()
        };
        let range = RANGE_CHOICES[1].0;
        self.investigation = Some(RemoteInvestigation {
            host_id: host,
            from_ms: now.saturating_sub(range),
            to_ms: now,
            range_ms: range,
            ..RemoteInvestigation::default()
        });
        self.reload_investigation();
    }

    /// Close the remote investigation.
    pub fn close_investigation(&mut self) {
        self.investigation = None;
    }

    /// Change the investigation time range.
    pub fn set_investigation_range(&mut self, range_ms: u64) {
        let Some(investigation) = &mut self.investigation else {
            return;
        };
        let now = investigation.to_ms.max(now_ms());
        investigation.range_ms = range_ms;
        investigation.from_ms = now.saturating_sub(range_ms);
        investigation.to_ms = now;
        self.reload_investigation();
    }

    /// Select a metric and reload its series.
    pub fn select_investigation_metric(&mut self, metric: &str) {
        if let Some(investigation) = &mut self.investigation {
            investigation.metric = Some(metric.to_string());
            investigation.replay_position = None;
        }
        self.reload_investigation();
    }

    /// Reload investigation data from the collector database.
    pub fn reload_investigation(&mut self) {
        let Some(path) = self.database_path.clone() else {
            return;
        };
        let storage = match FleetStorage::open_read_only(&path) {
            Ok(storage) => storage,
            Err(error) => {
                if let Some(investigation) = &mut self.investigation {
                    investigation.message =
                        Some(format!("Collector database could not be opened: {error}"));
                }
                return;
            }
        };
        let reference_now = self.loaded_at_ms.max(now_ms());
        let Some(investigation) = &mut self.investigation else {
            return;
        };
        investigation.metrics = storage
            .metric_names(&investigation.host_id)
            .unwrap_or_default();
        if investigation
            .metric
            .as_ref()
            .is_none_or(|metric| !investigation.metrics.contains(metric))
        {
            investigation.metric = investigation
                .metrics
                .iter()
                .find(|metric| metric.as_str() == report::metrics::CPU_UTILIZATION)
                .cloned()
                .or_else(|| investigation.metrics.first().cloned());
        }
        investigation.series = match &investigation.metric {
            Some(metric) => storage
                .query_samples(&hardwarescope::fleet::storage::SampleQuery {
                    host_id: investigation.host_id.clone(),
                    metric: Some(metric.clone()),
                    from_ms: Some(investigation.from_ms),
                    to_ms: Some(investigation.to_ms),
                    limit: hardwarescope::fleet::storage::MAX_QUERY_SAMPLES,
                })
                .unwrap_or_default()
                .into_iter()
                .map(|sample| SeriesPoint {
                    at_ms: sample.timestamp_ms,
                    value: sample.value,
                })
                .collect(),
            None => Vec::new(),
        };
        investigation.anomalies = storage
            .anomalies(
                &investigation.host_id,
                investigation.from_ms,
                investigation.to_ms,
                500,
            )
            .unwrap_or_default();
        investigation.alerts = storage
            .alert_history(&investigation.host_id, 500)
            .unwrap_or_default()
            .into_iter()
            .filter(|alert| alert.started_at_ms <= investigation.to_ms)
            .collect();
        investigation.events = storage
            .events(&investigation.host_id, Some(investigation.from_ms), 500)
            .unwrap_or_default()
            .into_iter()
            .filter(|event| event.timestamp_ms <= investigation.to_ms)
            .collect();
        let (correlations, clock_quality) = load_correlations(
            &storage,
            investigation.from_ms,
            investigation.to_ms,
            reference_now,
        );
        investigation.correlations = correlations;
        investigation.clock_quality = clock_quality;
        if let Some(position) = investigation.replay_position {
            investigation.replay_position = if investigation.series.is_empty() {
                None
            } else {
                Some(position.min(investigation.series.len() - 1))
            };
        }
        if let Some(comparison) = &investigation.comparison {
            investigation.comparison = Some(compare_windows(
                &investigation.series,
                comparison.anchor_ms,
                comparison.window_ms,
            ));
        }
    }

    /// Anchor a before/during/after comparison on a timestamp.
    pub fn set_investigation_anchor(&mut self, anchor_ms: u64) {
        if let Some(investigation) = &mut self.investigation {
            investigation.comparison = Some(compare_windows(
                &investigation.series,
                anchor_ms,
                investigation.range_ms / 12,
            ));
        }
    }

    /// Step the replay cursor.
    pub fn replay_step(&mut self, forward: bool) {
        let Some(investigation) = &mut self.investigation else {
            return;
        };
        if investigation.series.is_empty() {
            return;
        }
        let next = match investigation.replay_position {
            None => {
                if forward {
                    0
                } else {
                    investigation.series.len() - 1
                }
            }
            Some(position) => {
                if forward {
                    (position + 1).min(investigation.series.len() - 1)
                } else {
                    position.saturating_sub(1)
                }
            }
        };
        investigation.replay_position = Some(next);
    }

    /// Toggle timed replay. Playback follows the stored sample timestamps.
    pub fn toggle_replay(&mut self) {
        let Some(investigation) = &mut self.investigation else {
            return;
        };
        if investigation.replay_playing {
            investigation.replay_playing = false;
            return;
        }
        if investigation.series.is_empty() {
            return;
        }
        let anchor = investigation.replay_position.unwrap_or(0);
        investigation.replay_position = Some(anchor);
        investigation.replay_anchor = Some(anchor);
        investigation.replay_elapsed_ms = 0;
        investigation.replay_playing = true;
    }

    /// Advance timed replay by elapsed wall time. Stops at the last sample.
    pub fn replay_tick(&mut self, elapsed_ms: u64) {
        if let Some(investigation) = &mut self.investigation {
            investigation.advance_replay(elapsed_ms);
        }
    }

    /// Export the current investigation as an infrastructure evidence bundle.
    pub fn export_investigation_evidence(
        &mut self,
        directory: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let directory =
            directory.ok_or_else(|| "No export directory is configured.".to_string())?;
        let Some(investigation) = &self.investigation else {
            return Err("No remote investigation is open.".into());
        };
        let path = self
            .database_path
            .clone()
            .ok_or_else(|| "No collector database is configured.".to_string())?;
        let storage = FleetStorage::open_read_only(&path).map_err(|error| error.to_string())?;
        let bundle = InfrastructureEvidence::export(
            &storage,
            &ExportOptions {
                hosts: vec![investigation.host_id.clone()],
                from_ms: investigation.from_ms,
                to_ms: investigation.to_ms,
                max_samples_per_host: 10_000,
            },
            now_ms(),
        )
        .map_err(|error| error.to_string())?;
        let output = directory.join(format!(
            "fleet-evidence-{}-{}-{}.json",
            investigation.host_id, investigation.from_ms, investigation.to_ms
        ));
        bundle.save(&output).map_err(|error| error.to_string())?;
        bundle.verify().map_err(|error| error.to_string())?;
        if let Some(investigation) = &mut self.investigation {
            investigation.message = Some(format!(
                "Exported {} (integrity sha256 {})",
                output.display(),
                bundle.integrity.manifest_sha256
            ));
        }
        Ok(output)
    }

    /// Select one host and reload its details. A different host closes any
    /// open investigation so evidence cannot be associated with the wrong host.
    pub fn select(&mut self, host_id: &str) {
        if self.selected.as_deref() != Some(host_id) {
            self.investigation = None;
        }
        self.selected = Some(host_id.to_string());
        if let Some(path) = &self.database_path
            && let Ok(storage) = FleetStorage::open_read_only(path)
        {
            self.reload_details(&storage);
        }
    }

    /// Select one benchmark request and load its bounded result summary.
    pub fn select_benchmark(&mut self, request_id: &str) {
        self.selected_benchmark = Some(request_id.to_string());
        self.benchmark_result = self
            .database_path
            .as_ref()
            .and_then(|path| FleetStorage::open_read_only(path).ok())
            .and_then(|storage| storage.benchmark_result(request_id).ok().flatten());
    }

    pub fn selected_summary(&self) -> Option<&HostSummary> {
        let selected = self.selected.as_ref()?;
        self.hosts
            .iter()
            .find(|host| &host.host.host_id == selected)
    }

    pub fn totals(&self) -> FleetTotals {
        let mut totals = FleetTotals {
            hosts: self.hosts.len(),
            ..FleetTotals::default()
        };
        for host in &self.hosts {
            match host.availability {
                hardwarescope::fleet::storage::AgentAvailability::Online => totals.online += 1,
                hardwarescope::fleet::storage::AgentAvailability::Revoked
                | hardwarescope::fleet::storage::AgentAvailability::Disabled
                | hardwarescope::fleet::storage::AgentAvailability::Unknown => {}
                _ => totals.disconnected += 1,
            }
            totals.open_alerts += host.open_alerts as usize;
            totals.containers += host.containers as usize;
            totals.failed_services += host.failed_services as usize;
        }
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::fleet::protocol::{HostRegistration, MetricSample, TelemetryBatch};
    use hardwarescope::model::availability::Availability;
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    const HOST: &str = "h_12121212121212121212121212121212";
    const HOST_B: &str = "h_34343434343434343434343434343434";

    fn database(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("fleet.db");
        let storage = FleetStorage::open(&path).unwrap();
        let now = now_ms();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "edge-1".into(),
                    group: "prod".into(),
                    ..Default::default()
                },
                HOST,
                1,
                now.saturating_sub(100_000),
            )
            .unwrap();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "edge-2".into(),
                    group: "prod".into(),
                    ..Default::default()
                },
                HOST_B,
                1,
                now.saturating_sub(100_000),
            )
            .unwrap();
        for index in 0..5u64 {
            let timestamp = now.saturating_sub(5_000).saturating_add(index * 1_000);
            storage
                .ingest_batch(
                    &TelemetryBatch {
                        batch_id: format!("b_{index}"),
                        host_id: HOST.into(),
                        agent_instance_id: "i_1".into(),
                        session_id: "s_1".into(),
                        boot_id: "boot-1".into(),
                        sequence: index + 1,
                        collected_at_ms: timestamp,
                        samples: vec![MetricSample {
                            metric: "cpu.utilization".into(),
                            device: None,
                            labels: BTreeMap::new(),
                            unit: "percent".into(),
                            value: Some(10.0 + index as f64 * 10.0),
                            availability: Availability::Available,
                            source: "test".into(),
                            timestamp_ms: timestamp,
                        }],
                        events: vec![hardwarescope::fleet::protocol::HostEvent {
                            kind: "test_event".into(),
                            severity: hardwarescope::fleet::protocol::EventSeverity::Info,
                            timestamp_ms: timestamp,
                            device: None,
                            message: format!("event {index}"),
                            details: BTreeMap::new(),
                        }],
                        anomalies: if index == 2 {
                            vec![hardwarescope::fleet::protocol::AnomalyObservation {
                                metric: "cpu.utilization".into(),
                                timestamp_ms: timestamp,
                                value: 30.0,
                                expected: 10.0,
                                deviation: 3.0,
                                method: "z_score".into(),
                            }]
                        } else {
                            Vec::new()
                        },
                        collector_health: Vec::new(),
                        containers: Vec::new(),
                        services: Vec::new(),
                        service_checks: Vec::new(),
                    },
                    "hash",
                    timestamp + 100,
                )
                .unwrap();
        }
        // Ingestion records the current time as last contact, so mark the
        // simulated hosts as long-silent afterwards.
        storage
            .mark_seen(HOST, now.saturating_sub(200_000))
            .unwrap();
        storage
            .mark_seen(HOST_B, now.saturating_sub(200_000))
            .unwrap();
        let job = hardwarescope::fleet::protocol::BenchmarkJob {
            request_id: "req_gui_1".into(),
            workload: "cpu_integer".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            issued_at_ms: now.saturating_sub(2_000),
            expires_at_ms: now.saturating_add(600_000),
            nonce: "nonce_gui_1".into(),
        };
        storage.enqueue_benchmark_request(HOST, &job).unwrap();
        storage
            .complete_benchmark_request(
                &job.request_id,
                HOST,
                "completed",
                Some("{\"throughput_ops_per_sec\":1234.5}"),
                None,
                now,
            )
            .unwrap();
        path
    }

    #[test]
    fn loads_hosts_read_only_and_selects_the_first() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        assert_eq!(fleet.error, None);
        assert_eq!(fleet.hosts.len(), 2);
        assert_eq!(fleet.selected.as_deref(), Some(HOST));
        assert_eq!(fleet.totals().hosts, 2);
        assert_eq!(fleet.selected_summary().unwrap().samples, 5);
    }

    #[test]
    fn missing_or_invalid_database_is_reported() {
        let mut fleet = FleetUi::default();
        fleet.reload();
        assert!(fleet.error.is_some());

        let directory = TempDir::new().unwrap();
        let mut fleet = FleetUi::new(Some(directory.path().join("absent.db")));
        fleet.reload();
        assert!(fleet.error.unwrap().contains("does not exist"));
    }

    #[test]
    fn unreadable_database_is_reported_not_panicked() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("garbage.db");
        std::fs::write(&path, b"not a database").unwrap();
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        assert!(fleet.error.is_some());
    }

    #[test]
    fn switching_selection_reloads_details() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        fleet.select(HOST);
        assert_eq!(fleet.selected.as_deref(), Some(HOST));
        assert_eq!(fleet.events.len(), 5);
        fleet.open_investigation();
        assert!(fleet.investigation.is_some());
        // Switching host closes the investigation instead of mixing evidence.
        fleet.select(HOST_B);
        assert!(fleet.investigation.is_none());
    }

    #[test]
    fn window_comparison_is_exact() {
        let series: Vec<SeriesPoint> = (0..10)
            .map(|index| SeriesPoint {
                at_ms: index * 1_000,
                value: Some(index as f64),
            })
            .collect();
        let comparison = compare_windows(&series, 5_000, 2_000);
        assert_eq!(comparison.before.count, 2);
        assert_eq!(comparison.before.mean, Some(3.5));
        assert_eq!(comparison.during.count, 2);
        assert_eq!(comparison.during.mean, Some(5.5));
        assert_eq!(comparison.after.count, 2);
        assert_eq!(comparison.after.mean, Some(7.5));
        // Missing values are not counted as zero.
        let with_gap = vec![
            SeriesPoint {
                at_ms: 0,
                value: Some(1.0),
            },
            SeriesPoint {
                at_ms: 1_000,
                value: None,
            },
            SeriesPoint {
                at_ms: 2_000,
                value: Some(3.0),
            },
        ];
        let stats = window_stats(&with_gap, 0, 3_000);
        assert_eq!(stats.count, 2);
        assert_eq!(stats.mean, Some(2.0));
        assert_eq!(stats.min, Some(1.0));
        assert_eq!(stats.max, Some(3.0));
    }

    #[test]
    fn remote_investigation_loads_series_anomalies_events_and_replay() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        fleet.open_investigation();
        let investigation = fleet.investigation.as_ref().unwrap();
        assert_eq!(investigation.host_id, HOST);
        assert_eq!(investigation.metric.as_deref(), Some("cpu.utilization"));
        assert_eq!(investigation.metrics, vec!["cpu.utilization".to_string()]);
        assert_eq!(investigation.series.len(), 5);
        assert_eq!(investigation.anomalies.len(), 1);
        assert_eq!(investigation.events.len(), 5);

        let anchor = investigation.series[2].at_ms;
        fleet.set_investigation_anchor(anchor);
        let comparison = fleet
            .investigation
            .as_ref()
            .unwrap()
            .comparison
            .clone()
            .unwrap();
        assert_eq!(comparison.anchor_ms, anchor);
        assert!(comparison.during.count >= 1);

        fleet.replay_step(true);
        fleet.replay_step(true);
        fleet.replay_step(false);
        assert_eq!(
            fleet.investigation.as_ref().unwrap().replay_position,
            Some(0)
        );
        for _ in 0..10 {
            fleet.replay_step(true);
        }
        assert_eq!(
            fleet.investigation.as_ref().unwrap().replay_position,
            Some(4)
        );

        fleet.set_investigation_range(15 * 60 * 1000);
        assert_eq!(fleet.investigation.as_ref().unwrap().range_ms, 900_000);
    }

    #[test]
    fn investigation_evidence_export_is_verified_and_requires_a_directory() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        fleet.open_investigation();
        assert!(fleet.export_investigation_evidence(None).is_err());
        let output = fleet
            .export_investigation_evidence(Some(directory.path()))
            .unwrap();
        assert!(output.exists());
        let bundle = InfrastructureEvidence::load(&output).unwrap();
        assert_eq!(bundle.hosts.len(), 1);
        assert_eq!(bundle.hosts[0].host_id, HOST);
    }

    #[test]
    fn clock_quality_is_negotiated_and_classified() {
        use hardwarescope::fleet::correlate::ClockQuality;
        use hardwarescope::fleet::protocol::AgentClockQuality;

        let storage = FleetStorage::in_memory().unwrap();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "clock".into(),
                    ..Default::default()
                },
                HOST,
                1,
                1_000,
            )
            .unwrap();
        assert_eq!(
            storage.host_clock_quality(HOST).unwrap(),
            ClockQuality::Unknown
        );
        storage
            .record_clock_quality(HOST, AgentClockQuality::Synchronized, Some(120), 2_000)
            .unwrap();
        assert_eq!(
            storage.host_clock_quality(HOST).unwrap(),
            ClockQuality::Synchronized
        );
        storage
            .record_clock_quality(HOST, AgentClockQuality::Synchronized, Some(120_000), 3_000)
            .unwrap();
        assert_eq!(
            storage.host_clock_quality(HOST).unwrap(),
            ClockQuality::Unsynchronized
        );
        storage
            .record_clock_quality(HOST, AgentClockQuality::Unsynchronized, None, 4_000)
            .unwrap();
        assert_eq!(
            storage.host_clock_quality(HOST).unwrap(),
            ClockQuality::Unsynchronized
        );
    }

    #[test]
    fn cross_host_correlation_is_surfaced() {
        use hardwarescope::fleet::correlate::EvidenceClass;
        use hardwarescope::fleet::storage::AgentAvailability;

        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let storage = FleetStorage::open_read_only(&path).unwrap();
        let now = now_ms();
        assert_eq!(
            storage.availability(HOST, now, 15_000, 60_000).unwrap(),
            AgentAvailability::Unreachable
        );
        let (findings, clock) = load_correlations(&storage, now - 3_600_000, now, now);
        assert_eq!(clock, ClockQuality::Unknown);
        let cross_host = findings
            .iter()
            .find(|finding| {
                finding.relation == EvidenceClass::CrossHostTemporalCorrelation
                    && finding.hosts.len() == 2
            })
            .expect("cross-host temporal correlation");
        assert!(cross_host.summary.contains("does not prove"));
    }

    #[test]
    fn benchmark_requests_and_results_are_visible_read_only() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        assert_eq!(fleet.benchmarks.len(), 1);
        assert_eq!(fleet.benchmarks[0].status, "completed");
        fleet.select_benchmark("req_gui_1");
        assert!(
            fleet
                .benchmark_result
                .as_deref()
                .unwrap()
                .contains("throughput_ops_per_sec")
        );
    }

    #[test]
    fn fleet_reload_state_cost_is_bounded() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("fleet.db");
        {
            let storage = FleetStorage::open(&path).unwrap();
            let now = now_ms();
            for index in 0..100u64 {
                let host = format!("h_{index:032x}");
                storage
                    .upsert_host(
                        &HostRegistration {
                            display_name: format!("sim-{index}"),
                            group: "simulated".into(),
                            ..Default::default()
                        },
                        &host,
                        1,
                        now,
                    )
                    .unwrap();
                for sequence in 0..5u64 {
                    storage
                        .ingest_batch(
                            &TelemetryBatch {
                                batch_id: format!("b_{index}_{sequence}"),
                                host_id: host.clone(),
                                agent_instance_id: "i_1".into(),
                                session_id: "s_1".into(),
                                boot_id: "boot".into(),
                                sequence,
                                collected_at_ms: now + sequence,
                                samples: vec![MetricSample {
                                    metric: "cpu.utilization".into(),
                                    device: None,
                                    labels: BTreeMap::new(),
                                    unit: "percent".into(),
                                    value: Some(sequence as f64),
                                    availability: Availability::Available,
                                    source: "test".into(),
                                    timestamp_ms: now + sequence,
                                }],
                                events: Vec::new(),
                                anomalies: Vec::new(),
                                collector_health: Vec::new(),
                                containers: Vec::new(),
                                services: Vec::new(),
                                service_checks: Vec::new(),
                            },
                            "hash",
                            now + sequence,
                        )
                        .unwrap();
                }
            }
        }
        let mut fleet = FleetUi::new(Some(path));
        let started = std::time::Instant::now();
        fleet.reload();
        let reload = started.elapsed();
        let select_started = std::time::Instant::now();
        let host = fleet.hosts[0].host.host_id.clone();
        fleet.select(&host);
        fleet.open_investigation();
        let investigation = select_started.elapsed();
        println!(
            "fleet_state hosts={} reload_ms={} select_and_investigation_ms={}",
            fleet.hosts.len(),
            reload.as_millis(),
            investigation.as_millis()
        );
        assert_eq!(fleet.hosts.len(), 100);
        assert!(reload.as_secs() < 10, "reload took {reload:?}");
        assert!(
            investigation.as_secs() < 10,
            "investigation took {investigation:?}"
        );
    }

    #[test]
    fn grant_display_is_derived_from_lifecycle_not_claimed() {
        assert_eq!(grant_display_key("pending"), "fleet.grant_pending");
        assert_eq!(grant_display_key("running"), "fleet.grant_verified");
        assert_eq!(grant_display_key("completed"), "fleet.grant_ran");
        assert_eq!(grant_display_key("rejected"), "fleet.grant_rejected");
        assert_eq!(grant_display_key("cancelled"), "fleet.grant_not_run");
        assert_eq!(grant_display_key("weird"), "fleet.grant_unknown");
    }

    #[test]
    fn data_freshness_is_explicit_and_never_negative() {
        assert_eq!(
            data_freshness(10_000, None, 60_000),
            ("never".into(), DataFreshness::Never)
        );
        assert_eq!(
            data_freshness(10_500, Some(10_000), 60_000),
            ("500 ms ago".into(), DataFreshness::Fresh)
        );
        assert_eq!(
            data_freshness(70_000, Some(10_000), 60_000),
            ("1 min ago".into(), DataFreshness::Fresh)
        );
        assert_eq!(
            data_freshness(70_001, Some(10_000), 60_000),
            ("1 min ago".into(), DataFreshness::Stale)
        );
        assert_eq!(
            data_freshness(3_610_000, Some(10_000), 60_000),
            ("1 h ago".into(), DataFreshness::Stale)
        );
        assert_eq!(
            data_freshness(86_410_000, Some(10_000), 60_000),
            ("1 d ago".into(), DataFreshness::Stale)
        );
        // Clock skew: a future timestamp is clamped, not reported negatively.
        assert_eq!(
            data_freshness(10_000, Some(20_000), 60_000),
            ("0 ms ago".into(), DataFreshness::Fresh)
        );
    }

    #[test]
    fn host_diagnostic_summary_is_qualitative_and_reasoned() {
        use hardwarescope::fleet::storage::AgentAvailability;

        let healthy =
            host_diagnostic_summary(AgentAvailability::Online, Some(9_000), 0, 0, 10_000, 60_000);
        assert_eq!(healthy.level, HostDiagnosticLevel::Healthy);
        assert_eq!(healthy.reasons.len(), 1);

        let stale = host_diagnostic_summary(
            AgentAvailability::Online,
            Some(1_000),
            0,
            0,
            100_000,
            60_000,
        );
        assert_eq!(stale.level, HostDiagnosticLevel::Attention);
        assert!(
            stale
                .reasons
                .iter()
                .any(|reason| reason.contains("telemetry"))
        );

        let unreachable =
            host_diagnostic_summary(AgentAvailability::Unreachable, None, 2, 1, 100_000, 60_000);
        assert_eq!(unreachable.level, HostDiagnosticLevel::Attention);
        assert!(unreachable.reasons.len() >= 4);

        let unknown =
            host_diagnostic_summary(AgentAvailability::Unknown, None, 0, 0, 100_000, 60_000);
        assert_eq!(unknown.level, HostDiagnosticLevel::Unknown);
        assert_eq!(unknown.reasons, vec!["no authenticated contact yet"]);
    }

    #[test]
    fn benchmark_progress_and_cancel_are_state_aware() {
        use hardwarescope::fleet::storage::BenchmarkRequestRow;
        let row = BenchmarkRequestRow {
            request_id: "req_state".into(),
            host_id: HOST.into(),
            workload: "cpu_integer".into(),
            duration_ms: 5_000,
            threads: 1,
            status: "running".into(),
            issued_at_ms: 1_000,
            expires_at_ms: 60_000,
            completed_at_ms: None,
            error: None,
            started_at_ms: Some(1_000),
            updated_at_ms: Some(2_000),
        };
        assert_eq!(
            benchmark_progress(&row, 4_000),
            "running · 3000 ms elapsed of 5000 ms requested"
        );
        let mut interrupted = row.clone();
        interrupted.status = "interrupted".into();
        interrupted.completed_at_ms = Some(2_500);
        assert_eq!(
            benchmark_progress(&interrupted, 10_000),
            "interrupted · ran 1500 ms of 5000 ms requested"
        );
        let mut pending = row.clone();
        pending.status = "pending".into();
        pending.started_at_ms = None;
        assert_eq!(
            benchmark_progress(&pending, 30_000),
            "queued · expires in 30000 ms"
        );

        let mut fleet = FleetUi {
            benchmarks: vec![row],
            selected_benchmark: Some("req_state".into()),
            ..FleetUi::default()
        };
        fleet.cancel_selected_benchmark();
        assert!(
            fleet
                .management_message
                .as_deref()
                .unwrap()
                .contains("cannot be stopped remotely")
        );
        assert!(fleet.management_pending.is_none());
        fleet.benchmarks[0].status = "completed".into();
        fleet.management_message = None;
        fleet.cancel_selected_benchmark();
        assert!(
            fleet
                .management_message
                .as_deref()
                .unwrap()
                .contains("already terminal")
        );
    }

    #[test]
    fn grant_summary_uses_real_signature_verification() {
        use hardwarescope::fleet::benchmark_auth::{
            BenchmarkGrant, append_grant, generate_owner_key, load_signing_key,
        };
        use hardwarescope::fleet::protocol::BenchmarkJob;

        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        fleet.configure_authorization(None, None);
        assert_eq!(fleet.grant_summary().not_configured, 1);

        let key_path = directory.path().join("owner.key");
        let public = generate_owner_key(&key_path).unwrap();
        let grant_path = directory.path().join("grants.json");
        let row = &fleet.benchmarks[0];
        let job = BenchmarkJob {
            request_id: row.request_id.clone(),
            workload: row.workload.clone(),
            duration_ms: row.duration_ms,
            threads: row.threads,
            storage_file_bytes: 0,
            issued_at_ms: row.issued_at_ms,
            expires_at_ms: row.expires_at_ms,
            nonce: "nonce_gui_1".into(),
        };
        let signing = load_signing_key(&key_path).unwrap();
        append_grant(&grant_path, BenchmarkGrant::sign(&job, &signing)).unwrap();
        fleet.configure_authorization(Some(grant_path), Some(public));
        let summary = fleet.grant_summary();
        assert_eq!(summary.valid, 1);
        assert_eq!(summary.no_grant, 0);
    }

    #[test]
    fn timed_replay_follows_sample_timestamps() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        fleet.open_investigation();
        fleet.toggle_replay();
        assert!(fleet.investigation.as_ref().unwrap().replay_playing);
        fleet.replay_tick(400);
        assert_eq!(
            fleet.investigation.as_ref().unwrap().replay_position,
            Some(0)
        );
        fleet.replay_tick(700);
        assert_eq!(
            fleet.investigation.as_ref().unwrap().replay_position,
            Some(1)
        );
        fleet.replay_tick(60_000);
        assert_eq!(
            fleet.investigation.as_ref().unwrap().replay_position,
            Some(4)
        );
        assert!(!fleet.investigation.as_ref().unwrap().replay_playing);
        fleet.toggle_replay();
        assert!(fleet.investigation.as_ref().unwrap().replay_playing);
        fleet.toggle_replay();
        assert!(!fleet.investigation.as_ref().unwrap().replay_playing);
    }
}
