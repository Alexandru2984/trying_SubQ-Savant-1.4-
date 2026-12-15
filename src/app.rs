//! GPUI application shell: state, lifecycle, sampling and user actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use gpui::{
    App, Context, ElementInputHandler, FocusHandle, Focusable, IntoElement, KeyDownEvent,
    ParentElement, PathPromptOptions, Render, SharedString, Styled, SystemNotification, Window,
    canvas, div, prelude::*, px,
};

use hardwarescope::alerts::{
    AlertEngine, AlertEvent, AlertMetric, AlertRule, values_from_snapshot,
};
use hardwarescope::benchmark::{
    BenchmarkConfig, BenchmarkLimits, BenchmarkResult, Workload, run_benchmark,
};
use hardwarescope::config::{
    Language, Settings, ThemePreference, database_path, profile_lock_path, settings_path,
};
use hardwarescope::diagnostics::{DiagnosticEngine, DiagnosticInput};
use hardwarescope::export;
use hardwarescope::history::{MetricHistory, Stats};
use hardwarescope::i18n::t;
use hardwarescope::inventory::collect_inventory;
use hardwarescope::metrics::flatten_snapshot;
use hardwarescope::model::devices::SmartData;
use hardwarescope::model::snapshot::{Inventory, Snapshot};
use hardwarescope::model::unix_millis;
use hardwarescope::platform::linux::gpu::GpuPollingPolicy;
use hardwarescope::profile_lock::ProfileLock;
use hardwarescope::report::{ReportData, ReportFormat, ReportOptions, ReportScope};
use hardwarescope::sampling::SamplingEngine;
use hardwarescope::storage::{
    RecordingSession, RecordingState, RecordingStatus, SessionRow, Storage,
};
use hardwarescope::tray::TrayAction;
use hardwarescope::ui_state::{Page, ViewState};

use crate::ui::components::*;
use crate::ui::theme::Theme;

/// Metrics retained in live history; the per-metric ring is bounded anyway.
const MAX_TRACKED_METRICS: usize = 512;
/// Conservative background rediscovery interval. Individual udev events are
/// debounced into this single periodic refresh.
const INVENTORY_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// Pending SMART query: result channel and the worker to join.
type SmartQuery = (Receiver<(String, SmartData)>, JoinHandle<()>);

/// Result of one background historical query. Primary and comparison series
/// are fetched together so one generation identifies one complete request.
#[derive(Debug)]
pub(crate) struct HistoryQuery {
    pub generation: u64,
    pub session_id: i64,
    pub metrics: Option<Vec<String>>,
    pub series: Option<Vec<hardwarescope::history::SeriesPoint>>,
    pub summary: Option<hardwarescope::storage::MetricSummary>,
    pub compare_series: Option<Vec<hardwarescope::history::SeriesPoint>>,
    pub compare_summary: Option<hardwarescope::storage::MetricSummary>,
    pub error: Option<String>,
}

/// Scaling rows per workload: (threads, throughput, relative, efficiency).
pub(crate) type ScalingRows = Vec<(String, Vec<(usize, f64, Option<f64>, Option<f64>)>)>;

/// One complete historical query payload.
type HistoryPayload = (
    Vec<String>,
    Option<Vec<hardwarescope::history::SeriesPoint>>,
    Option<hardwarescope::storage::MetricSummary>,
    Option<Vec<hardwarescope::history::SeriesPoint>>,
    Option<hardwarescope::storage::MetricSummary>,
);

/// Historical analysis state. Only one query is outstanding at a time and
/// results from an older generation are discarded.
#[derive(Debug, Default)]
pub(crate) struct RecordingAnalysis {
    pub session_id: Option<i64>,
    pub compare_session_id: Option<i64>,
    pub metrics: Vec<String>,
    pub selected_metric: Option<String>,
    pub series: Vec<hardwarescope::history::SeriesPoint>,
    pub compare_series: Vec<hardwarescope::history::SeriesPoint>,
    pub summary: Option<hardwarescope::storage::MetricSummary>,
    pub compare_summary: Option<hardwarescope::storage::MetricSummary>,
    /// The compared recording has no data for the selected metric.
    pub compare_incompatible: bool,
    pub loading: bool,
    pub error: Option<String>,
    generation: u64,
    deferred: Option<(i64, Option<i64>, Option<String>)>,
}

impl RecordingAnalysis {
    /// Apply a current-generation result. Returns a metric to query when a
    /// metric list arrived without a selection.
    pub(crate) fn accept(&mut self, result: HistoryQuery) -> Option<(i64, String)> {
        if result.generation != self.generation {
            return None;
        }
        self.loading = false;
        self.error = result.error;
        if let Some(metrics) = result.metrics {
            self.metrics = metrics;
        }
        if let Some(series) = result.series {
            self.series = series;
            self.summary = result.summary;
        }
        if let Some(series) = result.compare_series {
            // Same metric identity is required; an empty comparison series
            // while the primary has data means incompatible or absent data.
            self.compare_incompatible = series.is_empty() && !self.series.is_empty();
            self.compare_series = series;
            self.compare_summary = result.compare_summary;
        }
        if self.selected_metric.is_none()
            && let Some(first) = self.metrics.first().cloned()
        {
            self.selected_metric = Some(first.clone());
            return Some((result.session_id, first));
        }
        None
    }
}

/// A command palette action that actually exists in the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    Navigate(Page),
    RefreshInventory,
    TogglePause,
    ToggleTheme,
    ToggleLanguage,
    GenerateReport,
    SelectWorkspace(usize),
}

#[derive(Debug, Clone)]
pub(crate) struct PaletteCommand {
    pub label: String,
    pub action: PaletteAction,
}

/// Directory that a native file prompt can select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DestinationKind {
    Benchmark,
    Report,
    Export,
    Backup,
    Restore,
}

impl DestinationKind {
    fn label_key(self) -> &'static str {
        match self {
            Self::Benchmark => "destination.applies_benchmark",
            Self::Report => "destination.applies_report",
            Self::Export => "destination.applies_export",
            Self::Backup => "destination.applies_backup",
            Self::Restore => "destination.applies_restore",
        }
    }

    fn set(self, settings: &mut Settings, path: PathBuf) {
        match self {
            Self::Benchmark => settings.benchmark_directory = Some(path),
            Self::Report => settings.report_directory = Some(path),
            Self::Export => settings.export_directory = Some(path),
            Self::Backup | Self::Restore => {}
        }
    }
}

pub(crate) struct BenchmarkUi {
    pub workload: Workload,
    pub duration_s: u64,
    pub threads: usize,
    pub file_mb: u64,
    pub storage_confirmed: bool,
    pub direct_io: bool,
    pub gpu_software: bool,
    pub correlate_telemetry: bool,
    pub telemetry_session: Option<i64>,
    pub telemetry_started_by_app: bool,
    pub running: bool,
    pub progress: Arc<AtomicU8>,
    pub cancel: Arc<AtomicBool>,
    pub receiver: Option<Receiver<BenchmarkResult>>,
    pub results: Vec<BenchmarkResult>,
    pub handle: Option<JoinHandle<()>>,
    pub error: Option<String>,
}

impl BenchmarkUi {
    fn new() -> Self {
        Self {
            workload: Workload::CpuInteger,
            duration_s: 5,
            threads: 1,
            file_mb: 16,
            storage_confirmed: false,
            direct_io: false,
            gpu_software: false,
            correlate_telemetry: false,
            telemetry_session: None,
            telemetry_started_by_app: false,
            running: false,
            progress: Arc::new(AtomicU8::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            receiver: None,
            results: Vec::new(),
            handle: None,
            error: None,
        }
    }
}

pub(crate) struct ReportUi {
    pub format: ReportFormat,
    pub scope: ReportScope,
    pub preview: Option<String>,
    pub message: Option<String>,
}

impl ReportUi {
    fn new() -> Self {
        Self {
            format: ReportFormat::Text,
            scope: ReportScope::default(),
            preview: None,
            message: None,
        }
    }
}

pub struct HardwareScopeApp {
    pub(crate) view: ViewState,
    pub(crate) settings: Settings,
    pub(crate) inventory: Inventory,
    pub(crate) snapshot: Snapshot,
    pub(crate) engine: Option<SamplingEngine>,
    pub(crate) histories: HashMap<String, MetricHistory>,
    pub(crate) sensor_stats: HashMap<String, Stats>,
    pub(crate) alert_engine: AlertEngine,
    pub(crate) diagnostics: DiagnosticEngine,
    pub(crate) process_history: hardwarescope::process_history::ProcessHistoryStore,
    pub(crate) alert_events: Vec<AlertEvent>,
    pub(crate) storage: Option<Storage>,
    pub(crate) sessions: Vec<SessionRow>,
    pub(crate) recording: Option<RecordingSession>,
    pub(crate) recording_status: RecordingStatus,
    pub(crate) profile_owned: bool,
    _profile_lock: Option<ProfileLock>,
    pub(crate) benchmark: BenchmarkUi,
    pub(crate) suite_running: bool,
    pub(crate) minimize_to_tray: bool,
    tray_started: bool,
    tray_receiver: Option<Receiver<TrayAction>>,
    pub(crate) suite_queue: std::collections::VecDeque<hardwarescope::bench_suite::BenchmarkStep>,
    pub(crate) smart: HashMap<String, SmartData>,
    smart_pending: Option<SmartQuery>,
    smart_cancel: Arc<AtomicBool>,
    inventory_pending: Option<Receiver<Inventory>>,
    inventory_handle: Option<JoinHandle<()>>,
    last_inventory_refresh: std::time::Instant,
    settings_path: std::path::PathBuf,
    pub(crate) analysis: RecordingAnalysis,
    pub(crate) retention_preview: Option<hardwarescope::storage::RetentionPreview>,
    pub(crate) saved_snapshots: Vec<hardwarescope::storage::SavedSnapshot>,
    pub(crate) snapshot_selection: Vec<i64>,
    pub(crate) snapshot_comparison: Option<(i64, i64, hardwarescope::snapshot::SnapshotComparison)>,
    pub(crate) snapshot_delete_armed: Option<i64>,
    pub(crate) session_delete_armed: Option<i64>,
    delete_after_export: Option<i64>,
    pub(crate) retention_armed: bool,
    history_pending: Option<(Receiver<HistoryQuery>, JoinHandle<()>)>,
    pub(crate) database_path: PathBuf,
    /// Profile directory used by backup/restore and the active-profile guard.
    pub(crate) profile_path: PathBuf,
    pub(crate) report: ReportUi,
    pub(crate) theme: Theme,
    pub(crate) system_prefers_dark: bool,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) status_message: String,
    pub(crate) pending_message: Option<Receiver<String>>,
    pub(crate) export_progress: Option<Arc<AtomicU64>>,
    pub(crate) export_total: u64,
    pub(crate) gpu_transfer_result: Option<String>,
    pub(crate) search_layout: std::rc::Rc<std::cell::RefCell<Option<gpui::ShapedLine>>>,
    pub(crate) search_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    export_cancel: Option<Arc<AtomicBool>>,
    export_handle: Option<JoinHandle<()>>,
    started_at: std::time::Instant,
    reported_first_sample: bool,
    ui_font: SharedString,
    mono_font: SharedString,
}

fn system_prefers_dark() -> bool {
    if let Ok(theme) = std::env::var("GTK_THEME") {
        let theme = theme.to_ascii_lowercase();
        if theme.contains("dark") {
            return true;
        }
        if theme.contains("light") {
            return false;
        }
    }
    if let Ok(color) = std::env::var("COLORFGBG")
        && let Some(background) = color
            .rsplit(';')
            .next()
            .and_then(|value| value.parse::<u32>().ok())
    {
        return background < 8;
    }
    // The application's primary design is dark; without a reliable
    // freedesktop color-scheme query this is the documented default.
    true
}

fn pick_font(available: &[String], preferred: &[&str], fallback: &str) -> SharedString {
    for name in preferred {
        if let Some(found) = available
            .iter()
            .find(|font| font.eq_ignore_ascii_case(name))
        {
            return SharedString::from(found.clone());
        }
    }
    available
        .first()
        .map(|font| SharedString::from(font.clone()))
        .unwrap_or_else(|| SharedString::from(fallback.to_string()))
}

impl HardwareScopeApp {
    pub fn new(settings: Settings, inventory: Inventory, cx: &mut Context<Self>) -> Self {
        cx.set_app_identity("dev.hardwarescope.HardwareScope", "HardwareScope");
        let available = cx.text_system().all_font_names();
        let ui_font = pick_font(
            &available,
            &["Lato", "DejaVu Sans", "FreeSans", "Ubuntu Sans", "Ubuntu"],
            "DejaVu Sans",
        );
        let mono_font = pick_font(
            &available,
            &["JetBrains Mono", "DejaVu Sans Mono", "FreeMono"],
            "DejaVu Sans Mono",
        );
        let system_prefers_dark = system_prefers_dark();
        let mut theme = Theme::resolved(settings.theme.resolve(system_prefers_dark));
        theme.ui_font = ui_font.clone();
        theme.mono_font = mono_font.clone();

        let engine = SamplingEngine::start(settings.sampling_config(), settings.gpu_policy);
        // Exactly one process owns a profile. Only the owner performs startup
        // recovery or recording; other instances open the database read-only.
        let profile_lock = ProfileLock::acquire(&profile_lock_path()).ok().flatten();
        let profile_owned = profile_lock.is_some();
        let mut storage = if profile_owned {
            Storage::open(&database_path()).ok()
        } else {
            Storage::open_read_only(&database_path()).ok()
        };
        if profile_owned && let Some(storage) = &mut storage {
            let _ = storage.recover_interrupted_sessions();
        }
        let sessions = storage
            .as_ref()
            .and_then(|storage| storage.sessions().ok())
            .unwrap_or_default();
        let saved_snapshots = storage
            .as_ref()
            .and_then(|storage| storage.snapshots().ok())
            .unwrap_or_default();
        let saved_benchmarks = storage
            .as_ref()
            .and_then(|storage| storage.benchmarks().ok())
            .unwrap_or_default();
        let mut benchmark = BenchmarkUi::new();
        benchmark.results = saved_benchmarks
            .iter()
            .filter_map(|row| serde_json::from_str::<BenchmarkResult>(&row.result_json).ok())
            .collect();
        let status_message = if profile_owned {
            String::new()
        } else {
            t(settings.language, "history.profile_busy").to_string()
        };
        let mut app = Self {
            view: ViewState::from_settings(&settings),
            settings,
            inventory,
            snapshot: Snapshot::default(),
            engine: Some(engine),
            histories: HashMap::new(),
            sensor_stats: HashMap::new(),
            alert_engine: AlertEngine::new(),
            diagnostics: DiagnosticEngine::new(),
            process_history: Default::default(),
            alert_events: Vec::new(),
            storage,
            sessions,
            saved_snapshots,
            snapshot_selection: Vec::new(),
            snapshot_comparison: None,
            snapshot_delete_armed: None,
            session_delete_armed: None,
            delete_after_export: None,
            recording: None,
            recording_status: RecordingStatus::default(),
            profile_owned,
            _profile_lock: profile_lock,
            benchmark,
            suite_running: false,
            suite_queue: std::collections::VecDeque::new(),
            minimize_to_tray: false,
            tray_started: false,
            tray_receiver: None,
            smart: HashMap::new(),
            smart_pending: None,
            smart_cancel: Arc::new(AtomicBool::new(false)),
            inventory_pending: None,
            inventory_handle: None,
            last_inventory_refresh: std::time::Instant::now(),
            settings_path: settings_path(),
            analysis: RecordingAnalysis::default(),
            retention_preview: None,
            retention_armed: false,
            history_pending: None,
            database_path: database_path(),
            profile_path: hardwarescope::config::profile_dir(),
            report: ReportUi::new(),
            theme,
            system_prefers_dark,
            focus_handle: cx.focus_handle(),
            status_message,
            pending_message: None,
            export_progress: None,
            export_total: 0,
            gpu_transfer_result: None,
            search_layout: Default::default(),
            search_bounds: Default::default(),
            export_cancel: None,
            export_handle: None,
            started_at: std::time::Instant::now(),
            reported_first_sample: false,
            ui_font,
            mono_font,
        };
        // Diagnostic/developer switch for runtime tray verification. Ordinary
        // users enable the tray from Settings.
        if std::env::var("HARDWARESCOPE_ENABLE_TRAY").as_deref() == Ok("1") {
            app.enable_tray();
        }
        app.spawn_ticker(cx);
        app
    }

    fn spawn_ticker(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let alive = this
                    .update(cx, |app, cx| {
                        if app.poll(cx) {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Drain engine output, benchmark results and background messages.
    /// Process pending work. Returns true when something displayed changed,
    /// so the ticker only requests a redraw when needed.
    pub(crate) fn poll(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        // Conservative periodic rediscovery: no full scan per udev event, no
        // overlapping refreshes, and identities are preserved by the collectors.
        if self.inventory_pending.is_none()
            && self.last_inventory_refresh.elapsed() >= INVENTORY_REFRESH_INTERVAL
        {
            self.refresh_inventory();
            changed = true;
        }

        let latest = self.engine.as_mut().and_then(|engine| engine.try_latest());
        if let Some(snapshot) = latest {
            let events = self.ingest(snapshot);
            self.notify_alerts(&events, cx);
            changed = true;
        }

        // Benchmark completion, including an unexpectedly dead worker.
        let mut received = None;
        let mut disconnected = false;
        if let Some(receiver) = &self.benchmark.receiver {
            match receiver.try_recv() {
                Ok(result) => received = Some(result),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => disconnected = true,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(mut result) = received {
            if self.benchmark.telemetry_session.is_some() {
                let marker = if result.cancelled {
                    "cancelled"
                } else if result.error.is_some() {
                    "failed"
                } else {
                    "completed"
                };
                if let Some(session) = &self.recording {
                    session.feed().submit_marker(marker, unix_millis());
                }
            }
            if let Some(id) = self.benchmark.telemetry_session.take() {
                result
                    .notes
                    .push(format!("correlated telemetry recording #{id}"));
                if self.benchmark.telemetry_started_by_app {
                    if let Some(engine) = &mut self.engine {
                        let _ = engine.stop_recording_sync(Duration::from_secs(5));
                    }
                    if let Some(session) = self.recording.take() {
                        let _ = session.stop();
                    }
                    self.reload_sessions();
                }
                self.benchmark.telemetry_started_by_app = false;
            }
            self.benchmark.running = false;
            self.benchmark.receiver = None;
            self.benchmark.error = result.error.clone();
            if let Some(handle) = self.benchmark.handle.take() {
                let _ = handle.join();
            }
            if self.profile_owned
                && let Some(storage) = &self.storage
            {
                let parameters = serde_json::json!({
                    "workload": result.workload.as_str(),
                    "duration_ms": result.duration_ms,
                    "threads": result.threads,
                })
                .to_string();
                if let Ok(result_json) = serde_json::to_string(&result) {
                    let _ = storage.save_benchmark(
                        result.started_at_ms,
                        result.workload.as_str(),
                        &parameters,
                        &result_json,
                    );
                }
            }
            self.benchmark.results.insert(0, result);
            if self.suite_running {
                self.start_next_suite_step();
            }
            changed = true;
        } else if disconnected {
            self.benchmark.running = false;
            self.benchmark.receiver = None;
            self.benchmark.error = Some("benchmark worker exited unexpectedly".to_string());
            if let Some(handle) = self.benchmark.handle.take() {
                let _ = handle.join();
            }
            changed = true;
        }
        if self.benchmark.running {
            // Progress is produced by the worker; redraw while it runs.
            changed = true;
        }

        // Background inventory refresh.
        let mut refreshed = None;
        let mut inventory_lost = false;
        if let Some(receiver) = &self.inventory_pending {
            match receiver.try_recv() {
                Ok(inventory) => refreshed = Some(inventory),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => inventory_lost = true,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if refreshed.is_some() || inventory_lost {
            self.inventory_pending = None;
            if let Some(handle) = self.inventory_handle.take() {
                let _ = handle.join();
            }
            match refreshed {
                Some(inventory) => {
                    self.inventory = inventory;
                    self.status_message = self.tr("system.inventory_refreshed").to_string();
                }
                None => {
                    self.status_message = "Inventory refresh worker exited unexpectedly".to_string()
                }
            }
            changed = true;
        }

        // Background export result.
        let mut message = None;
        let mut export_failed = false;
        if let Some(receiver) = &self.pending_message {
            match receiver.try_recv() {
                Ok(value) => message = Some(value),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => export_failed = true,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if message.is_some() || export_failed {
            self.pending_message = None;
            self.export_progress = None;
            self.export_total = 0;
            self.export_cancel = None;
            if let Some(handle) = self.export_handle.take() {
                let _ = handle.join();
            }
            match message {
                Some(value) => {
                    if let Some(id) = self.delete_after_export.take() {
                        if value.starts_with("Exported") {
                            self.delete_session(id);
                            self.status_message = value;
                        } else {
                            self.status_message =
                                format!("Recording kept: export failed ({value})");
                        }
                    } else {
                        if let Some(result) = value.strip_prefix("GPU transfer: ") {
                            self.gpu_transfer_result = Some(result.to_string());
                        }
                        self.status_message = value;
                    }
                    self.reload_sessions();
                }
                None => self.status_message = "Background export ended unexpectedly".to_string(),
            }
            changed = true;
        }

        if let Some((receiver, _)) = &self.smart_pending
            && let Ok((device, data)) = receiver.try_recv()
        {
            if let Some((_, handle)) = self.smart_pending.take() {
                let _ = handle.join();
            }
            self.status_message = match data.availability {
                hardwarescope::model::Availability::Available => {
                    format!("{} {device}", self.tr("smart.query_done"))
                }
                state => format!("{device}: {}", self.tr(state_key(state))),
            };
            self.smart.insert(device, data);
            changed = true;
        }

        // Tray actions are delivered from the D-Bus thread through a channel;
        // they are applied on the application thread only.
        let actions: Vec<TrayAction> = self
            .tray_receiver
            .as_ref()
            .map(|receiver| receiver.try_iter().collect())
            .unwrap_or_default();
        for action in actions {
            self.handle_tray_action(action, cx);
            changed = true;
        }

        // Background historical query: discard obsolete generations.
        let received = self
            .history_pending
            .as_ref()
            .and_then(|(receiver, _)| receiver.try_recv().ok());
        if let Some(result) = received {
            if let Some((_, handle)) = self.history_pending.take() {
                let _ = handle.join();
            }
            let follow_up = self.analysis.accept(result);
            if let Some((session, metric)) = follow_up {
                let compare = self.analysis.compare_session_id;
                self.request_history_query(session, compare, Some(metric));
            } else if let Some((session, compare, metric)) = self.analysis.deferred.take() {
                self.spawn_history_query(session, compare, metric);
            }
            changed = true;
        }

        if let Some(session) = &self.recording {
            let status = session.status();
            if status != self.recording_status {
                self.recording_status = status;
                changed = true;
            }
        }

        changed
    }

    /// Deliver at most a few local notifications per tick. Never blocks work.
    fn notify_alerts(&self, events: &[AlertEvent], cx: &mut Context<Self>) {
        if !self.settings.notifications_enabled {
            return;
        }
        for event in events.iter().take(3) {
            cx.show_system_notification(SystemNotification {
                tag: SharedString::from(format!("hs-alert-{}", event.rule_id)),
                title: SharedString::from("HardwareScope"),
                body: SharedString::from(format!(
                    "{}: {:.1} {}",
                    self.tr(event.metric.label_key()),
                    event.value,
                    event.metric.unit().symbol()
                )),
                actions: Vec::new(),
            });
        }
    }

    pub(crate) fn acknowledge_diagnostic(&mut self, rule_id: &str) {
        if self.diagnostics.acknowledge(rule_id) {
            self.status_message = self.tr("diagnostics.acknowledged").to_string();
        }
    }

    pub(crate) fn acknowledge_alerts(&mut self) {
        self.alert_events.clear();
        self.status_message = self.tr("alert.acknowledged").to_string();
    }

    fn ingest(&mut self, snapshot: Snapshot) -> Vec<AlertEvent> {
        if !self.reported_first_sample {
            self.reported_first_sample = true;
            tracing::info!(
                first_sample_ms = self.started_at.elapsed().as_millis() as u64,
                collection_ms = snapshot.collection_ms,
                "first telemetry sample available"
            );
        }
        let timestamp = snapshot.sampled_at_ms;
        let flattened = flatten_snapshot(&snapshot, timestamp);
        for metric in &flattened {
            self.push_history(&metric.id, timestamp, metric.value);
        }
        // Derived live series for the dashboard charts.
        let memory_percent = if snapshot.memory.total_bytes > 0 {
            snapshot
                .memory
                .used_bytes
                .map(|used| used as f64 / snapshot.memory.total_bytes as f64 * 100.0)
        } else {
            None
        };
        let (rx, tx) = self.aggregate_network_for(&snapshot);
        self.push_history("memory.usage.percent", timestamp, memory_percent);
        self.push_history("network.aggregate.rx", timestamp, rx);
        self.push_history("network.aggregate.tx", timestamp, tx);

        for sensor in &snapshot.sensors {
            if let Some(value) = sensor.value.filter(|value| value.is_finite()) {
                self.sensor_stats
                    .entry(sensor.id.clone())
                    .or_default()
                    .observe(value);
            }
        }
        let values = values_from_snapshot(&snapshot);
        let rules = self.settings.alerts.clone();
        let events =
            self.alert_engine
                .evaluate(&rules, &values, std::time::Instant::now(), timestamp);
        self.alert_events.extend(events.iter().cloned());

        // Evidence-based diagnostics over the same coherent snapshot.
        let smart_values: Vec<SmartData> = self.smart.values().cloned().collect();
        let stale = unix_millis().saturating_sub(timestamp) > 3000;
        let _ = self.diagnostics.evaluate(
            &DiagnosticInput {
                snapshot: &snapshot,
                smart: &smart_values,
                stale,
                now_ms: timestamp,
            },
            std::time::Instant::now(),
        );

        if snapshot.process_fresh {
            self.process_history.observe(&snapshot.processes, timestamp);
        }
        self.snapshot = snapshot;
        events
    }

    fn push_history(&mut self, id: &str, at_ms: u64, value: Option<f64>) {
        if !self.histories.contains_key(id) && self.histories.len() >= MAX_TRACKED_METRICS {
            return;
        }
        let capacity = self.settings.history_window_points;
        self.histories
            .entry(id.to_string())
            .or_insert_with(|| MetricHistory::new(capacity))
            .push(at_ms, value);
    }

    pub(crate) fn lang(&self) -> Language {
        self.settings.language
    }

    pub(crate) fn tr(&self, key: &'static str) -> &'static str {
        t(self.settings.language, key)
    }

    fn refresh_theme(&mut self) {
        let mut theme = Theme::resolved(self.settings.theme.resolve(self.system_prefers_dark));
        theme.ui_font = self.ui_font.clone();
        theme.mono_font = self.mono_font.clone();
        self.theme = theme;
    }

    /// Copy the live dashboard configuration into the active workspace so
    /// edits survive switching workspaces.
    fn capture_workspace(&mut self) {
        let index = self.settings.active_workspace;
        let cards = self.settings.dashboard_cards.clone();
        let pinned = self.settings.dashboard_pinned.clone();
        let density = self.settings.dashboard_density;
        let window = self.settings.chart_window;
        let gpu = self.settings.selected_gpu_id.clone();
        if let Some(workspace) = self.settings.workspaces.get_mut(index) {
            workspace.cards = cards;
            workspace.pinned = pinned;
            workspace.density = density;
            workspace.chart_window = window;
            workspace.selected_gpu_id = gpu;
        }
    }

    pub(crate) fn select_workspace(&mut self, index: usize) {
        let Some(workspace) = self.settings.workspaces.get(index).cloned() else {
            return;
        };
        self.settings.active_workspace = index;
        self.settings.dashboard_cards = workspace.cards;
        self.settings.dashboard_pinned = workspace.pinned;
        self.settings.dashboard_density = workspace.density;
        self.settings.chart_window = workspace.chart_window;
        self.settings.selected_gpu_id = workspace.selected_gpu_id;
        self.settings.validate();
        self.persist();
    }

    pub(crate) fn create_workspace(&mut self) {
        let name = format!("Workspace {}", self.settings.workspaces.len() + 1);
        let workspace =
            hardwarescope::config::WorkspaceProfile::from_settings(name, &self.settings);
        self.settings.workspaces.push(workspace);
        self.settings.active_workspace = self.settings.workspaces.len() - 1;
        self.persist();
    }

    pub(crate) fn duplicate_workspace(&mut self) {
        let Some(workspace) = self
            .settings
            .workspaces
            .get(self.settings.active_workspace)
            .cloned()
        else {
            return;
        };
        let mut copy = workspace;
        copy.name = format!("{} copy", copy.name);
        self.settings.workspaces.push(copy);
        self.settings.active_workspace = self.settings.workspaces.len() - 1;
        self.persist();
    }

    pub(crate) fn delete_workspace(&mut self) {
        if self.settings.workspaces.len() <= 1 {
            self.status_message = self.tr("workspace.last_cannot_delete").to_string();
            return;
        }
        self.settings
            .workspaces
            .remove(self.settings.active_workspace);
        let index = self
            .settings
            .active_workspace
            .saturating_sub(1)
            .min(self.settings.workspaces.len() - 1);
        self.select_workspace(index);
    }

    pub(crate) fn start_workspace_rename(&mut self) {
        let name = self
            .settings
            .workspaces
            .get(self.settings.active_workspace)
            .map(|workspace| workspace.name.clone())
            .unwrap_or_default();
        self.view.workspace_rename = Some((
            self.settings.active_workspace,
            hardwarescope::ui_state::TextInput::new(name),
        ));
    }

    pub(crate) fn commit_workspace_rename(&mut self) {
        let Some((index, input)) = self.view.workspace_rename.take() else {
            return;
        };
        let name = input.text;
        if let Some(workspace) = self.settings.workspaces.get_mut(index) {
            let trimmed = name.trim();
            workspace.name = if trimmed.is_empty() {
                "Workspace".to_string()
            } else {
                trimmed.to_string()
            };
        }
        self.settings.validate();
        self.persist();
    }

    pub(crate) fn open_command_palette(&mut self) {
        self.view.command_palette_open = true;
        self.view.command_query.clear();
        self.view.command_index = 0;
    }

    pub(crate) fn close_command_palette(&mut self) {
        self.view.command_palette_open = false;
        self.view.command_query.clear();
        self.view.command_index = 0;
    }

    pub(crate) fn palette_commands(&self) -> Vec<PaletteCommand> {
        let mut commands: Vec<PaletteCommand> = Page::ALL
            .iter()
            .map(|page| PaletteCommand {
                label: format!("Go to {}", self.tr(page.label_key())),
                action: PaletteAction::Navigate(*page),
            })
            .collect();
        commands.push(PaletteCommand {
            label: self.tr("common.refresh").to_string(),
            action: PaletteAction::RefreshInventory,
        });
        commands.push(PaletteCommand {
            label: if self.view.paused {
                self.tr("common.resume").to_string()
            } else {
                self.tr("common.pause").to_string()
            },
            action: PaletteAction::TogglePause,
        });
        commands.push(PaletteCommand {
            label: self.tr("common.theme").to_string(),
            action: PaletteAction::ToggleTheme,
        });
        commands.push(PaletteCommand {
            label: self.tr("common.language").to_string(),
            action: PaletteAction::ToggleLanguage,
        });
        commands.push(PaletteCommand {
            label: self.tr("reports.generate").to_string(),
            action: PaletteAction::GenerateReport,
        });
        for (index, workspace) in self.settings.workspaces.iter().take(8).enumerate() {
            commands.push(PaletteCommand {
                label: format!("Workspace: {}", workspace.name),
                action: PaletteAction::SelectWorkspace(index),
            });
        }
        commands
    }

    pub(crate) fn filtered_commands(&self) -> Vec<PaletteCommand> {
        let needle = self.view.command_query.trim().to_lowercase();
        self.palette_commands()
            .into_iter()
            .filter(|command| needle.is_empty() || command.label.to_lowercase().contains(&needle))
            .collect()
    }

    pub(crate) fn execute_palette_action(&mut self, action: PaletteAction) {
        match action {
            PaletteAction::Navigate(page) => self.navigate(page),
            PaletteAction::RefreshInventory => self.refresh_inventory(),
            PaletteAction::TogglePause => self.toggle_pause(),
            PaletteAction::ToggleTheme => self.cycle_theme(),
            PaletteAction::ToggleLanguage => self.cycle_language(),
            PaletteAction::GenerateReport => self.generate_report(),
            PaletteAction::SelectWorkspace(index) => self.select_workspace(index),
        }
        self.close_command_palette();
    }

    fn persist(&mut self) {
        self.capture_workspace();
        if !self.profile_owned {
            self.status_message = self.tr("settings.read_only_secondary").to_string();
            return;
        }
        if let Err(error) = self.settings.save_to(&self.settings_path) {
            self.status_message = format!("Could not save settings: {error}");
        }
    }

    /// Apply cadence changes live so recording and collector state survive.
    fn apply_sampling_config(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.set_config(self.settings.sampling_config());
        } else {
            self.engine = Some(SamplingEngine::start(
                self.settings.sampling_config(),
                self.settings.gpu_policy,
            ));
            if self.view.paused
                && let Some(engine) = &mut self.engine
            {
                engine.pause();
            }
        }
    }

    pub(crate) fn navigate(&mut self, page: Page) {
        self.view.page = page;
        self.view.search_focused = false;
    }

    pub(crate) fn toggle_pause(&mut self) {
        let paused = self.view.paused;
        if let Some(engine) = &mut self.engine {
            if paused {
                engine.resume();
            } else {
                engine.pause();
            }
        }
        self.view.paused = !paused;
    }

    pub(crate) fn cycle_theme(&mut self) {
        self.settings.theme = match self.settings.theme {
            ThemePreference::System => ThemePreference::Dark,
            ThemePreference::Dark => ThemePreference::Light,
            ThemePreference::Light => ThemePreference::System,
        };
        self.refresh_theme();
        self.persist();
    }

    pub(crate) fn cycle_language(&mut self) {
        self.settings.language = self.settings.language.next();
        self.persist();
    }

    pub(crate) fn cycle_interval(&mut self) {
        const OPTIONS: [u64; 6] = [250, 500, 1000, 2000, 5000, 10_000];
        let index = OPTIONS
            .iter()
            .position(|value| *value == self.settings.sampling_interval_ms)
            .unwrap_or(2);
        self.settings.sampling_interval_ms = OPTIONS[(index + 1) % OPTIONS.len()];
        self.settings.validate();
        self.apply_sampling_config();
        self.persist();
    }

    fn spawn_history_query(
        &mut self,
        session_id: i64,
        compare_session_id: Option<i64>,
        metric: Option<String>,
    ) {
        let generation = self.analysis.generation;
        let database = self.database_path.clone();
        let worker_metric = metric.clone();
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-history".to_string())
            .spawn(move || {
                let result = (|| -> Result<HistoryPayload, String> {
                    let storage =
                        Storage::open_read_only(&database).map_err(|error| error.to_string())?;
                    let metrics: Vec<String> = storage
                        .session_metrics(session_id)
                        .map_err(|error| error.to_string())?
                        .into_iter()
                        .map(|(metric, _)| metric)
                        .collect();
                    let Some(metric) = &worker_metric else {
                        return Ok((metrics, None, None, None, None));
                    };
                    let series = storage
                        .query_series(
                            session_id,
                            metric,
                            0,
                            hardwarescope::storage::MAX_TIMESTAMP_MS,
                            2000,
                        )
                        .map_err(|error| error.to_string())?;
                    let summary = storage
                        .metric_summary(session_id, metric)
                        .map_err(|error| error.to_string())?;
                    let (compare_series, compare_summary) = match compare_session_id {
                        Some(other) => {
                            let series = storage
                                .query_series(
                                    other,
                                    metric,
                                    0,
                                    hardwarescope::storage::MAX_TIMESTAMP_MS,
                                    2000,
                                )
                                .map_err(|error| error.to_string())?;
                            let summary = storage
                                .metric_summary(other, metric)
                                .map_err(|error| error.to_string())?;
                            (Some(series), Some(summary))
                        }
                        None => (None, None),
                    };
                    Ok((
                        metrics,
                        Some(series),
                        Some(summary),
                        compare_series,
                        compare_summary,
                    ))
                })();
                let payload = match result {
                    Ok((metrics, series, summary, compare_series, compare_summary)) => {
                        HistoryQuery {
                            generation,
                            session_id,
                            metrics: Some(metrics),
                            series,
                            summary,
                            compare_series,
                            compare_summary,
                            error: None,
                        }
                    }
                    Err(error) => HistoryQuery {
                        generation,
                        session_id,
                        metrics: None,
                        series: None,
                        summary: None,
                        compare_series: None,
                        compare_summary: None,
                        error: Some(error),
                    },
                };
                let _ = sender.send(payload);
            })
            .ok();
        if let Some(handle) = handle {
            self.history_pending = Some((receiver, handle));
        }
    }

    fn request_history_query(
        &mut self,
        session_id: i64,
        compare_session_id: Option<i64>,
        metric: Option<String>,
    ) {
        self.analysis.generation += 1;
        self.analysis.loading = true;
        self.analysis.error = None;
        if self.history_pending.is_some() {
            self.analysis.deferred = Some((session_id, compare_session_id, metric));
        } else {
            self.spawn_history_query(session_id, compare_session_id, metric);
        }
    }

    pub(crate) fn open_recording(&mut self, session_id: i64) {
        let generation = self.analysis.generation + 1;
        self.analysis = RecordingAnalysis {
            session_id: Some(session_id),
            generation,
            loading: true,
            ..RecordingAnalysis::default()
        };
        self.request_history_query(session_id, None, None);
    }

    pub(crate) fn close_recording(&mut self) {
        let generation = self.analysis.generation + 1;
        self.analysis = RecordingAnalysis {
            generation,
            ..RecordingAnalysis::default()
        };
    }

    pub(crate) fn select_history_metric(&mut self, metric: String) {
        let Some(session) = self.analysis.session_id else {
            return;
        };
        self.analysis.selected_metric = Some(metric.clone());
        self.request_history_query(session, self.analysis.compare_session_id, Some(metric));
    }

    pub(crate) fn compare_recording(&mut self, session_id: i64) {
        let Some(session) = self.analysis.session_id else {
            return;
        };
        self.analysis.compare_session_id = Some(session_id);
        if let Some(metric) = self.analysis.selected_metric.clone() {
            self.request_history_query(session, Some(session_id), Some(metric));
        }
    }

    pub(crate) fn stop_comparing(&mut self) {
        self.analysis.compare_session_id = None;
        self.analysis.compare_series.clear();
        self.analysis.compare_summary = None;
    }

    pub(crate) fn toggle_process_pin(
        &mut self,
        sample: hardwarescope::model::snapshot::ProcessSample,
    ) {
        let Some(key) = hardwarescope::process_history::ProcessKey::from_sample(&sample) else {
            self.status_message = self.tr("processes.no_identity").to_string();
            return;
        };
        if self.process_history.track(&key).is_some() {
            self.process_history.unpin(&key);
        } else if let Err(error) = self.process_history.pin(&sample, unix_millis()) {
            self.status_message = error;
        }
    }

    fn create_tray_channel(&mut self) -> std::sync::mpsc::Sender<TrayAction> {
        let (sender, receiver) = channel();
        self.tray_receiver = Some(receiver);
        sender
    }

    /// Start the opt-in StatusNotifierItem service.
    pub(crate) fn enable_tray(&mut self) {
        if self.tray_started {
            return;
        }
        let sender = self.create_tray_channel();
        match crate::ui::tray_service::start(sender) {
            Ok(()) => {
                self.tray_started = true;
                self.status_message = self.tr("tray.enabled").to_string();
            }
            Err(error) => {
                self.status_message = format!("{}: {error}", self.tr("tray.unavailable"));
            }
        }
    }

    fn handle_tray_action(&mut self, action: TrayAction, cx: &mut Context<Self>) {
        match action {
            TrayAction::Open => {
                for handle in cx.windows() {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }
            }
            TrayAction::Pause => {
                if !self.view.paused {
                    self.toggle_pause();
                }
            }
            TrayAction::Resume => {
                if self.view.paused {
                    self.toggle_pause();
                }
            }
            TrayAction::Exit => cx.quit(),
            TrayAction::Unavailable => {
                self.status_message = self.tr("tray.unavailable").to_string();
            }
            TrayAction::MinimizeToTray => {
                // Explicit and opt-in only: ordinary close still exits.
                self.minimize_to_tray = true;
                for handle in cx.windows() {
                    let _ = handle.update(cx, |_, window, _| window.minimize_window());
                }
            }
        }
    }

    pub(crate) fn handle_chart_event(&mut self, id: &str, event: crate::ui::charts::ChartEvent) {
        use crate::ui::charts::ChartEvent;
        match event {
            ChartEvent::Hover(hover) => {
                self.view.set_chart_hover(id, hover);
            }
            ChartEvent::ZoomIn { full } => self.view.zoom_chart(id, full.as_tuple(), 0.5),
            ChartEvent::ZoomOut { full } => self.view.zoom_chart(id, full.as_tuple(), 2.0),
            ChartEvent::PanLeft { full } => self.view.pan_chart(id, full.as_tuple(), -1),
            ChartEvent::PanRight { full } => self.view.pan_chart(id, full.as_tuple(), 1),
            ChartEvent::ToggleFreeze { full } => self.view.toggle_chart_freeze(id, full.as_tuple()),
            ChartEvent::Reset => self.view.reset_chart(id),
        }
    }

    /// Open the compact window, which shares this entity and sampler.
    pub(crate) fn open_compact_window(&mut self, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
                None,
                gpui::size(gpui::px(380.0), gpui::px(260.0)),
                cx,
            ))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("HardwareScope Compact".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        cx.open_window(options, move |_window, cx| {
            cx.new(|cx| crate::ui::compact::CompactWindow::new(entity.clone(), cx))
        })
        .detach_and_log_err(cx);
    }

    pub(crate) fn toggle_dashboard_editing(&mut self) {
        self.view.dashboard_editing = !self.view.dashboard_editing;
    }

    pub(crate) fn toggle_dashboard_card(&mut self, card: hardwarescope::config::DashboardCard) {
        let cards = &mut self.settings.dashboard_cards;
        if let Some(index) = cards.iter().position(|value| *value == card) {
            cards.remove(index);
            self.settings
                .dashboard_pinned
                .retain(|value| *value != card);
        } else {
            cards.push(card);
        }
        self.settings.validate();
        self.persist();
    }

    pub(crate) fn move_dashboard_card(
        &mut self,
        card: hardwarescope::config::DashboardCard,
        delta: isize,
    ) {
        let cards = &mut self.settings.dashboard_cards;
        if let Some(index) = cards.iter().position(|value| *value == card) {
            let target = (index as isize + delta).clamp(0, cards.len() as isize - 1) as usize;
            if target != index {
                cards.swap(index, target);
            }
        }
        self.persist();
    }

    pub(crate) fn toggle_dashboard_pin(&mut self, card: hardwarescope::config::DashboardCard) {
        let pinned = &mut self.settings.dashboard_pinned;
        if let Some(index) = pinned.iter().position(|value| *value == card) {
            pinned.remove(index);
        } else {
            pinned.push(card);
        }
        self.persist();
    }

    pub(crate) fn reset_dashboard(&mut self) {
        self.settings.dashboard_cards = hardwarescope::config::DashboardCard::ALL.to_vec();
        self.settings.dashboard_pinned.clear();
        self.persist();
    }

    pub(crate) fn cycle_chart_window(&mut self) {
        self.settings.chart_window = self.settings.chart_window.next();
        self.persist();
    }

    pub(crate) fn cycle_dashboard_density(&mut self) {
        self.settings.dashboard_density = self.settings.dashboard_density.next();
        self.persist();
    }

    /// Keep existing ring buffers coherent when the history length changes.
    pub(crate) fn resize_histories(&mut self) {
        for history in self.histories.values_mut() {
            history.resize(self.settings.history_window_points);
        }
    }

    pub(crate) fn select_gpu(&mut self, id: &str) {
        self.settings.selected_gpu_id = Some(id.to_string());
        self.persist();
    }

    pub(crate) fn cycle_gpu_policy(&mut self) {
        self.settings.gpu_policy = match self.settings.gpu_policy {
            GpuPollingPolicy::Conservative => GpuPollingPolicy::Aggressive,
            GpuPollingPolicy::Aggressive => GpuPollingPolicy::Conservative,
        };
        if let Some(engine) = &mut self.engine {
            engine.set_gpu_policy(self.settings.gpu_policy);
        }
        self.persist();
    }

    pub(crate) fn cycle_temperature_unit(&mut self) {
        self.settings.temperature_unit = self.settings.temperature_unit.next();
        self.persist();
    }

    pub(crate) fn cycle_data_unit(&mut self) {
        self.settings.data_unit = self.settings.data_unit.next();
        self.persist();
    }

    pub(crate) fn toggle_sidebar(&mut self) {
        self.view.sidebar_collapsed = !self.view.sidebar_collapsed;
        self.settings.sidebar_collapsed = self.view.sidebar_collapsed;
        self.persist();
    }

    pub(crate) fn toggle_favorite_sensor(
        &mut self,
        sensor: &hardwarescope::model::snapshot::SensorReading,
    ) {
        self.view.toggle_sensor_favorite(sensor);
        self.settings.favorite_sensors = self.view.favorite_sensors.iter().cloned().collect();
        self.settings.favorite_sensors.sort();
        self.persist();
    }

    pub(crate) fn toggle_hidden_sensor(
        &mut self,
        sensor: &hardwarescope::model::snapshot::SensorReading,
    ) {
        self.view.toggle_sensor_hidden(sensor);
        self.settings.hidden_sensors = self.view.hidden_sensors.iter().cloned().collect();
        self.settings.hidden_sensors.sort();
        self.persist();
    }

    pub(crate) fn toggle_sensor_group(&mut self, chip: &str) {
        let groups = &mut self.settings.collapsed_sensor_groups;
        if let Some(index) = groups.iter().position(|value| value == chip) {
            groups.remove(index);
        } else {
            groups.push(chip.to_string());
        }
        self.persist();
    }

    pub(crate) fn expand_all_sensor_groups(&mut self) {
        self.settings.collapsed_sensor_groups.clear();
        self.persist();
    }

    pub(crate) fn collapse_all_sensor_groups(&mut self) {
        let mut chips: Vec<String> = self
            .snapshot
            .sensors
            .iter()
            .map(|sensor| sensor.chip.clone())
            .collect();
        chips.sort();
        chips.dedup();
        self.settings.collapsed_sensor_groups = chips;
        self.persist();
    }

    pub(crate) fn inspect_sensor(&mut self, id: String) {
        self.view.selected_sensor = Some(id);
    }

    pub(crate) fn close_sensor_inspector(&mut self) {
        self.view.selected_sensor = None;
    }

    pub(crate) fn reset_sensor_history(&mut self, id: &str) {
        self.sensor_stats.remove(id);
        if let Some(history) = self.histories.get_mut(id) {
            history.reset_stats();
        }
    }

    pub(crate) fn copy_sensor_info(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(sensor) = self.snapshot.sensors.iter().find(|sensor| sensor.id == id) else {
            return;
        };
        let value = sensor
            .value
            .map(|value| sensor.unit.format(value))
            .unwrap_or_else(|| sensor.availability.as_str().to_string());
        let text = format!(
            "{} | chip: {} | category: {} | value: {} | source: {} | timestamp_ms: {}",
            sensor.label,
            sensor.chip,
            sensor.category.label_key(),
            value,
            sensor.source,
            sensor.timestamp_ms
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.status_message = self.tr("sensors.copied").to_string();
    }

    pub(crate) fn create_alert_for_sensor(&mut self, id: &str) {
        let Some(sensor) = self.snapshot.sensors.iter().find(|sensor| sensor.id == id) else {
            return;
        };
        let Some(metric) = hardwarescope::ui_state::alert_metric_for_sensor(sensor) else {
            self.status_message = self.tr("alert.no_mapping").to_string();
            return;
        };
        // Starting point only; the user edits the threshold. It is not a
        // hardware safety limit.
        let threshold = sensor
            .value
            .map(|value| ((value / 5.0).ceil() * 5.0).max(value + 1.0))
            .unwrap_or(90.0);
        self.settings.alerts.push(AlertRule::new(
            format!("alert-{}", unix_millis()),
            metric,
            threshold,
        ));
        self.persist();
        self.status_message = self.tr("alert.created").to_string();
    }

    pub(crate) fn reset_sensor_stats(&mut self) {
        self.sensor_stats.clear();
        for history in self.histories.values_mut() {
            history.reset_stats();
        }
    }

    pub(crate) fn toggle_recording(&mut self) {
        if let Some(session) = self.recording.take() {
            if let Some(engine) = &mut self.engine {
                // Confirm the producer detached before closing the writer, so
                // no accepted batch can race the terminal message.
                let _ = engine.stop_recording_sync(Duration::from_secs(5));
            }
            let status = session.stop();
            self.recording_status = status.clone();
            self.status_message = match status.state {
                RecordingState::Failed => format!(
                    "Recording failed: {}",
                    status
                        .error
                        .unwrap_or_else(|| "unknown database error".to_string())
                ),
                _ => format!("Recording saved ({} samples)", status.samples_written),
            };
            self.reload_sessions();
        } else if !self.profile_owned {
            self.status_message = self.tr("history.profile_busy").to_string();
        } else {
            if !self.settings.recording_record_all && self.settings.recording_metrics.is_empty() {
                self.status_message = self.tr("history.select_at_least_one").to_string();
                return;
            }
            let selection = if self.settings.recording_record_all {
                hardwarescope::storage::MetricSelection::all()
            } else {
                hardwarescope::storage::MetricSelection::from_metrics(
                    self.settings.recording_metrics.iter().cloned(),
                )
            };
            match RecordingSession::start_with_selection(
                &database_path(),
                "Manual recording",
                self.settings.sampling_interval_ms,
                Duration::from_millis(500),
                selection,
            ) {
                Ok(session) => {
                    self.recording_status = session.status();
                    if let Some(engine) = &mut self.engine {
                        engine.start_recording(session.feed());
                    }
                    self.recording = Some(session);
                    self.status_message = self.tr("history.recording_started").to_string();
                }
                Err(error) => {
                    self.status_message =
                        format!("{} {error}", self.tr("history.recording_start_failed"))
                }
            }
        }
    }

    pub(crate) fn toggle_recording_all(&mut self) {
        self.settings.recording_record_all = !self.settings.recording_record_all;
        if self.settings.recording_record_all {
            self.settings.recording_metrics.clear();
        }
        self.persist();
    }

    pub(crate) fn toggle_recording_metric(&mut self, metric: String) {
        self.settings.recording_record_all = false;
        let metrics = &mut self.settings.recording_metrics;
        if let Some(index) = metrics.iter().position(|value| *value == metric) {
            metrics.remove(index);
        } else {
            metrics.push(metric);
        }
        self.persist();
    }

    /// Select or clear every metric of one category.
    pub(crate) fn toggle_recording_category(&mut self, metrics: Vec<String>) {
        self.settings.recording_record_all = false;
        let all_selected = metrics
            .iter()
            .all(|metric| self.settings.recording_metrics.contains(metric));
        if all_selected {
            self.settings
                .recording_metrics
                .retain(|metric| !metrics.contains(metric));
        } else {
            for metric in metrics {
                if !self.settings.recording_metrics.contains(&metric) {
                    self.settings.recording_metrics.push(metric);
                }
            }
        }
        self.persist();
    }

    pub(crate) fn toggle_recording_pause(&mut self) {
        let Some(session) = &self.recording else {
            return;
        };
        let paused = session.status().state == RecordingState::Paused;
        session.set_paused(!paused);
        if let Some(engine) = &mut self.engine {
            engine.set_recording_paused(!paused);
        }
        self.recording_status = session.status();
    }

    fn reload_sessions(&mut self) {
        self.sessions = self
            .storage
            .as_ref()
            .and_then(|storage| storage.sessions().ok())
            .unwrap_or_default();
    }

    pub(crate) fn start_session_edit(
        &mut self,
        id: i64,
        field: hardwarescope::ui_state::SessionField,
    ) {
        use hardwarescope::ui_state::{SessionEdit, SessionField, TextInput};
        let Some(row) = self.sessions.iter().find(|row| row.id == id) else {
            return;
        };
        let text = match field {
            SessionField::Name => row.label.clone(),
            SessionField::Description => row.description.clone(),
        };
        self.view.session_edit = Some(SessionEdit {
            id,
            field,
            input: TextInput::new(text),
        });
        self.view.search_focused = false;
    }

    pub(crate) fn commit_session_edit(&mut self) {
        use hardwarescope::ui_state::SessionField;
        let Some(edit) = self.view.session_edit.take() else {
            return;
        };
        let Some(row) = self.sessions.iter().find(|row| row.id == edit.id).cloned() else {
            return;
        };
        let (label, description) = match edit.field {
            SessionField::Name => (edit.input.text, row.description),
            SessionField::Description => (row.label, edit.input.text),
        };
        let outcome = self
            .storage
            .as_mut()
            .map(|storage| storage.rename_session(edit.id, &label, &description));
        match outcome {
            Some(Ok(_)) => {
                self.reload_sessions();
                self.status_message = self.tr("history.metadata_saved").to_string();
            }
            Some(Err(error)) => {
                self.status_message = format!("{} {error}", self.tr("history.metadata_failed"))
            }
            None => self.status_message = "Local storage is unavailable".to_string(),
        }
    }

    pub(crate) fn preview_retention(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        match storage.retention_preview(self.settings.recording_retention_days, unix_millis()) {
            Ok(preview) => {
                self.status_message = format!(
                    "{}: {} sessions, {} samples",
                    self.tr("history.retention_preview"),
                    preview.sessions.len(),
                    preview.total_samples
                );
                self.retention_preview = Some(preview);
            }
            Err(error) => self.status_message = format!("Retention preview failed: {error}"),
        }
    }

    pub(crate) fn delete_retention(&mut self) {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        if !self.retention_armed {
            self.retention_armed = true;
            return;
        }
        self.retention_armed = false;
        let Some(preview) = self.retention_preview.take() else {
            return;
        };
        let ids: Vec<i64> = preview.sessions.iter().map(|session| session.id).collect();
        let Some(storage) = &mut self.storage else {
            return;
        };
        match storage.delete_sessions(&ids) {
            Ok(deleted) => {
                self.status_message = format!("{} {deleted}", self.tr("history.retention_deleted"));
                self.reload_sessions();
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.delete_failed"))
            }
        }
    }

    /// Two-step delete. When an export destination exists the recording is
    /// exported first and deleted only after a successful export.
    pub(crate) fn request_delete_session(&mut self, session_id: i64) {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        if self.session_delete_armed != Some(session_id) {
            self.session_delete_armed = Some(session_id);
            return;
        }
        self.session_delete_armed = None;
        if self.settings.export_directory.is_some() {
            self.delete_after_export = Some(session_id);
            self.export_session(session_id, ReportFormat::Csv);
        } else {
            self.delete_session(session_id);
        }
    }

    pub(crate) fn delete_session(&mut self, session_id: i64) {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        if let Some(storage) = &mut self.storage {
            match storage.delete_session(session_id) {
                Ok(hardwarescope::storage::DeleteOutcome::Deleted) => {
                    self.status_message = self.tr("history.session_deleted").to_string();
                    self.reload_sessions();
                }
                Ok(hardwarescope::storage::DeleteOutcome::ProtectedActive) => {
                    self.status_message = self.tr("history.delete_active_refused").to_string();
                }
                Ok(hardwarescope::storage::DeleteOutcome::NotFound) => {
                    self.status_message = self.tr("history.session_missing").to_string();
                    self.reload_sessions();
                }
                Err(error) => {
                    self.status_message = format!("{} {error}", self.tr("history.delete_failed"))
                }
            }
        }
    }

    pub(crate) fn export_session(&mut self, session_id: i64, format: ReportFormat) {
        if self.export_handle.is_some() {
            self.status_message = self.tr("history.export_in_progress").to_string();
            return;
        }
        let Some(path) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        let database = database_path();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-export".to_string())
            .spawn(move || {
                let message = export::export_session(
                    &database,
                    &path,
                    session_id,
                    format,
                    &worker_cancel,
                    &worker_progress,
                )
                .unwrap_or_else(|error| format!("Export failed: {error}"));
                let _ = sender.send(message);
            })
            .ok();
        self.pending_message = Some(receiver);
        self.export_progress = Some(progress);
        self.export_total = self
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .map(|session| session.sample_count)
            .unwrap_or(0);
        self.export_cancel = Some(cancel);
        self.export_handle = handle;
        self.status_message = self.tr("history.exporting").to_string();
    }

    pub(crate) fn start_benchmark(&mut self) {
        if self.benchmark.running {
            return;
        }
        let workload = self.benchmark.workload;
        let storage_dir = if workload.is_storage() {
            let Some(directory) = self.settings.benchmark_directory.clone() else {
                self.status_message = self.tr("destination.required").to_string();
                return;
            };
            let info = hardwarescope::destination::inspect(&directory);
            if !info.exists || !info.is_directory {
                self.status_message = self.tr("destination.invalid").to_string();
                return;
            }
            if !self.benchmark.storage_confirmed {
                self.status_message = self.tr("destination.confirm_first").to_string();
                return;
            }
            Some(directory)
        } else {
            None
        };
        let limits = BenchmarkLimits {
            max_duration: Duration::from_secs(self.settings.benchmark_max_duration_s),
            max_threads: std::thread::available_parallelism()
                .map(|value| value.get())
                .unwrap_or(4)
                .min(8),
            max_memory_bytes: 64 * 1024 * 1024,
            max_storage_file_bytes: self.settings.benchmark_max_file_mb * 1024 * 1024,
        };
        let config = BenchmarkConfig {
            workload,
            duration: Duration::from_secs(self.benchmark.duration_s),
            threads: self.benchmark.threads,
            storage_dir,
            storage_file_bytes: self.benchmark.file_mb * 1024 * 1024,
            direct_io: self.benchmark.direct_io,
            gpu_software: self.benchmark.gpu_software,
        };
        // Opt-in telemetry correlation reuses the existing recording engine.
        self.benchmark.telemetry_session = None;
        self.benchmark.telemetry_started_by_app = false;
        if self.benchmark.correlate_telemetry {
            if let Some(session) = &self.recording {
                self.benchmark.telemetry_session = Some(session.status().session_id);
                session.feed().submit_marker("start", unix_millis());
            } else if self.profile_owned {
                match RecordingSession::start(
                    &database_path(),
                    "Benchmark telemetry",
                    self.settings.sampling_interval_ms,
                    Duration::from_millis(500),
                ) {
                    Ok(session) => {
                        let id = session.status().session_id;
                        let feed = session.feed();
                        if let Some(engine) = &mut self.engine {
                            engine.start_recording(feed.clone());
                        }
                        self.recording = Some(session);
                        self.benchmark.telemetry_session = Some(id);
                        self.benchmark.telemetry_started_by_app = true;
                        feed.submit_marker("start", unix_millis());
                    }
                    Err(error) => {
                        self.status_message = format!("Telemetry correlation unavailable: {error}")
                    }
                }
            }
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU8::new(0));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-benchmark".to_string())
            .spawn(move || {
                let result = run_benchmark(&config, &limits, worker_cancel, worker_progress);
                let _ = sender.send(result);
            })
            .ok();
        self.benchmark.cancel = cancel;
        self.benchmark.progress = progress;
        self.benchmark.receiver = Some(receiver);
        self.benchmark.handle = handle;
        self.benchmark.error = None;
        self.benchmark.running = true;
    }

    pub(crate) fn cancel_benchmark(&mut self) {
        self.benchmark
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Open the platform directory chooser and store the selected path.
    pub(crate) fn prompt_destination(&mut self, kind: DestinationKind, cx: &mut Context<Self>) {
        let prompt = SharedString::from(self.tr(kind.label_key()).to_string());
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            let info = hardwarescope::destination::inspect(&path);
                            if info.exists && info.is_directory {
                                match kind {
                                    DestinationKind::Backup => {
                                        app.start_profile_backup(info.path.clone())
                                    }
                                    DestinationKind::Restore => {
                                        app.start_profile_restore(info.path.clone())
                                    }
                                    _ => {
                                        kind.set(&mut app.settings, info.path.clone());
                                        app.persist();
                                        app.status_message = format!(
                                            "{}: {}",
                                            app.tr("destination.selected"),
                                            info.path.display()
                                        );
                                    }
                                }
                            } else {
                                app.status_message = app.tr("destination.invalid").to_string();
                            }
                        }
                    }
                    Ok(Ok(None)) => {
                        app.status_message = app.tr("destination.cancelled").to_string()
                    }
                    Ok(Err(error)) => {
                        app.status_message =
                            format!("{}: {error}", app.tr("destination.picker_failed"))
                    }
                    Err(error) => {
                        app.status_message =
                            format!("{}: {error}", app.tr("destination.picker_failed"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Refresh device inventory off the GUI thread. Repeated requests are
    /// refused while one is running; the result is applied by `poll`.
    pub(crate) fn refresh_inventory(&mut self) {
        if self.inventory_pending.is_some() {
            self.status_message = self.tr("system.inventory_refresh_busy").to_string();
            return;
        }
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-inventory".to_string())
            .spawn(move || {
                let inventory = collect_inventory();
                let _ = sender.send(inventory);
            })
            .ok();
        if handle.is_some() {
            self.last_inventory_refresh = std::time::Instant::now();
            self.inventory_pending = Some(receiver);
            self.inventory_handle = handle;
            self.status_message = self.tr("system.inventory_refreshing").to_string();
        }
    }

    /// Query one drive's SMART data on a worker thread; never on the UI thread.
    pub(crate) fn query_smart(&mut self, device: String) {
        if self.smart_pending.is_some() {
            self.status_message = self.tr("smart.query_busy").to_string();
            return;
        }
        let (sender, receiver) = channel();
        let worker_device = device.clone();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-smart".to_string())
            .spawn(move || {
                let data = hardwarescope::platform::linux::smart::query_smart(&format!(
                    "/dev/{worker_device}"
                ));
                let _ = sender.send((worker_device, data));
            })
            .ok();
        self.smart_pending = handle.map(|handle| (receiver, handle));
        self.status_message = self.tr("smart.query_started").to_string();
    }

    pub(crate) fn toggle_benchmark_compare(&mut self, index: usize) {
        let selected = &mut self.view.benchmark_compare;
        if let Some(position) = selected.iter().position(|value| *value == index) {
            selected.remove(position);
        } else {
            selected.push(index);
            if selected.len() > 2 {
                selected.remove(0);
            }
        }
    }

    pub(crate) fn select_suite(&mut self, index: usize) {
        if index < self.settings.benchmark_suites.len() {
            self.settings.selected_suite = index;
            self.persist();
        }
    }

    pub(crate) fn save_current_suite(&mut self) {
        let step = hardwarescope::bench_suite::BenchmarkStep {
            workload: self.benchmark.workload,
            duration_s: self.benchmark.duration_s,
            threads: self.benchmark.threads,
        };
        let name = format!("Suite {}", self.settings.benchmark_suites.len() + 1);
        self.settings
            .benchmark_suites
            .push(hardwarescope::bench_suite::BenchmarkSuite {
                name,
                steps: vec![step],
            });
        self.settings.validate();
        self.settings.selected_suite = self.settings.benchmark_suites.len() - 1;
        self.persist();
    }

    pub(crate) fn duplicate_suite(&mut self) {
        let Some(suite) = self
            .settings
            .benchmark_suites
            .get(self.settings.selected_suite)
            .cloned()
        else {
            return;
        };
        let mut copy = suite;
        copy.name = format!("{} copy", copy.name);
        self.settings.benchmark_suites.push(copy);
        self.settings.validate();
        self.settings.selected_suite = self.settings.benchmark_suites.len() - 1;
        self.persist();
    }

    pub(crate) fn delete_suite(&mut self) {
        if self.settings.benchmark_suites.len() <= 1 {
            self.status_message = self.tr("benchmarks.last_suite").to_string();
            return;
        }
        self.settings
            .benchmark_suites
            .remove(self.settings.selected_suite);
        self.settings.selected_suite = self
            .settings
            .selected_suite
            .saturating_sub(1)
            .min(self.settings.benchmark_suites.len() - 1);
        self.persist();
    }

    /// Add a conservative scaling suite across 1, 2 and 4 threads.
    pub(crate) fn create_scaling_suite(&mut self) {
        let suite = hardwarescope::bench_suite::BenchmarkSuite::scaling(&[1, 2, 4]);
        self.settings.benchmark_suites.push(suite);
        self.settings.validate();
        self.settings.selected_suite = self.settings.benchmark_suites.len() - 1;
        self.persist();
    }

    /// Scaling rows grouped by workload from completed results only.
    pub(crate) fn scaling_summary(&self) -> ScalingRows {
        use hardwarescope::bench_suite::{ScalingAnalysis, ScalingPoint};
        let mut by_workload: std::collections::BTreeMap<String, Vec<ScalingPoint>> =
            std::collections::BTreeMap::new();
        for result in &self.benchmark.results {
            if result.cancelled || result.error.is_some() {
                continue;
            }
            if let Some(throughput) = result.throughput_ops_per_sec {
                by_workload
                    .entry(result.workload.as_str().to_string())
                    .or_default()
                    .push(ScalingPoint {
                        threads: result.threads,
                        throughput,
                    });
            }
        }
        by_workload
            .into_iter()
            .filter_map(|(name, points)| {
                let analysis = ScalingAnalysis::from_points(points);
                if analysis.points.len() < 2 {
                    return None;
                }
                Some((
                    name,
                    analysis
                        .points
                        .iter()
                        .map(|point| {
                            (
                                point.threads,
                                point.throughput,
                                analysis.relative(point.threads),
                                analysis.efficiency(point.threads),
                            )
                        })
                        .collect(),
                ))
            })
            .collect()
    }

    pub(crate) fn run_suite(&mut self) {
        if self.suite_running || self.benchmark.running {
            return;
        }
        let Some(suite) = self
            .settings
            .benchmark_suites
            .get(self.settings.selected_suite)
        else {
            return;
        };
        if let Err(error) = suite.validate() {
            self.status_message = error;
            return;
        }
        self.suite_queue = suite.steps.iter().cloned().collect();
        self.suite_running = true;
        self.start_next_suite_step();
    }

    pub(crate) fn cancel_suite(&mut self) {
        self.benchmark.cancel.store(true, Ordering::Relaxed);
        self.suite_queue.clear();
        self.suite_running = false;
    }

    fn start_next_suite_step(&mut self) {
        let cancelled = Arc::clone(&self.benchmark.cancel);
        let next = hardwarescope::bench_suite::next_suite_step(
            &mut self.suite_queue,
            &mut self.suite_running,
            &cancelled,
        );
        if let Some(step) = next {
            self.benchmark.workload = step.workload;
            self.benchmark.duration_s = step.duration_s;
            self.benchmark.threads = step.threads;
            self.start_benchmark();
        }
    }

    pub(crate) fn clear_benchmark_history(&mut self) {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        let Some(storage) = &mut self.storage else {
            return;
        };
        match storage.clear_benchmarks() {
            Ok(count) => {
                self.benchmark.results.clear();
                self.status_message = format!("{} {count}", self.tr("benchmarks.deleted"));
            }
            Err(error) => self.status_message = format!("Delete failed: {error}"),
        }
    }

    pub(crate) fn export_benchmarks(&mut self, format: ReportFormat) {
        let Some(directory) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        let results = &self.benchmark.results;
        let payload = match format {
            ReportFormat::Json => serde_json::to_vec_pretty(results).ok(),
            _ => {
                let mut writer = csv::Writer::from_writer(Vec::new());
                let _ = writer.write_record([
                    "workload",
                    "operations",
                    "operation_unit",
                    "throughput_ops_per_sec",
                    "throughput_bytes_per_sec",
                    "latency_ns",
                    "duration_ms",
                    "threads",
                    "app_version",
                ]);
                for result in results {
                    let _ = writer.write_record([
                        result.workload.as_str().to_string(),
                        result.operations.to_string(),
                        result.operation_unit.clone(),
                        result
                            .throughput_ops_per_sec
                            .map(|v| v.to_string())
                            .unwrap_or_default(),
                        result
                            .throughput_bytes_per_sec
                            .map(|v| v.to_string())
                            .unwrap_or_default(),
                        result.latency_ns.map(|v| v.to_string()).unwrap_or_default(),
                        result.duration_ms.to_string(),
                        result.threads.to_string(),
                        result.app_version.clone(),
                    ]);
                }
                writer.into_inner().ok()
            }
        };
        let Some(payload) = payload else {
            self.status_message = "Could not serialize benchmark results".to_string();
            return;
        };
        let extension = if format == ReportFormat::Json {
            "json"
        } else {
            "csv"
        };
        match export::publish_bytes(&directory, "benchmarks", extension, &payload) {
            Ok(path) => self.status_message = format!("Exported {}", path.display()),
            Err(error) => self.status_message = format!("Export failed: {error}"),
        }
    }

    /// Run bounded GPU transfer measurements on a worker thread.
    #[cfg(feature = "gpu-compute")]
    pub(crate) fn run_gpu_transfer(&mut self) {
        if self.pending_message.is_some() {
            self.status_message = self.tr("history.export_in_progress").to_string();
            return;
        }
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-gpu-transfer".to_string())
            .spawn(move || {
                let message = match hardwarescope::gpu_compute::transfer_fixture(8 * 1024 * 1024) {
                    Ok(outcome) => format!(
                        "GPU transfer: {} · H2D {:.1} GiB/s · D2H {:.1} GiB/s · copy {:.1} GiB/s",
                        outcome.adapter,
                        outcome.host_to_device / (1024.0 * 1024.0 * 1024.0),
                        outcome.device_to_host / (1024.0 * 1024.0 * 1024.0),
                        outcome.device_copy / (1024.0 * 1024.0 * 1024.0)
                    ),
                    Err(error) => format!("GPU transfer unavailable: {error}"),
                };
                let _ = sender.send(message);
            })
            .ok();
        self.pending_message = Some(receiver);
        self.export_handle = handle;
    }

    /// Fallback when the optional compute feature is not compiled in.
    #[cfg(not(feature = "gpu-compute"))]
    pub(crate) fn run_gpu_transfer(&mut self) {
        self.status_message = self.tr("gpu.feature_disabled").to_string();
    }

    fn background_busy(&mut self) -> bool {
        if self.pending_message.is_some() {
            self.status_message = self.tr("history.export_in_progress").to_string();
            true
        } else {
            false
        }
    }

    /// Back up this profile into a new timestamped directory under the chosen
    /// parent, on a worker thread.
    pub(crate) fn start_profile_backup(&mut self, parent: PathBuf) {
        if self.background_busy() {
            return;
        }
        let source = self.profile_path.clone();
        let target = parent.join(format!("hardwarescope-backup-{}", unix_millis()));
        let (sender, receiver) = channel();
        let worker_target = target.clone();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-backup".to_string())
            .spawn(move || {
                let message = match hardwarescope::backup::create_backup(
                    &source,
                    &worker_target,
                    unix_millis(),
                ) {
                    Ok(manifest) => format!(
                        "Backup created at {} ({} files)",
                        worker_target.display(),
                        manifest.files.len()
                    ),
                    Err(error) => format!("Backup failed: {error}"),
                };
                let _ = sender.send(message);
            })
            .ok();
        self.pending_message = Some(receiver);
        self.export_handle = handle;
        self.status_message = self.tr("backup.running").to_string();
    }

    /// Restore into a NEW isolated directory; the active profile is refused.
    pub(crate) fn start_profile_restore(&mut self, backup_directory: PathBuf) {
        if self.background_busy() {
            return;
        }
        let target = backup_directory
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(format!("hardwarescope-restored-{}", unix_millis()));
        let active = self.profile_path.clone();
        let (sender, receiver) = channel();
        let worker_target = target.clone();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-restore".to_string())
            .spawn(move || {
                let message = match hardwarescope::backup::restore_backup(
                    &backup_directory,
                    &worker_target,
                    Some(&active),
                ) {
                    Ok(manifest) => format!(
                        "Restored {} files into {}",
                        manifest.files.len(),
                        worker_target.display()
                    ),
                    Err(error) => format!("Restore failed: {error}"),
                };
                let _ = sender.send(message);
            })
            .ok();
        self.pending_message = Some(receiver);
        self.export_handle = handle;
        self.status_message = self.tr("backup.restoring").to_string();
    }

    /// Export the current two-session comparison on a background worker.
    pub(crate) fn export_comparison(&mut self, format: ReportFormat) {
        let (Some(session), Some(other), Some(metric), Some(directory)) = (
            self.analysis.session_id,
            self.analysis.compare_session_id,
            self.analysis.selected_metric.clone(),
            self.settings.export_directory.clone(),
        ) else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        if self.export_handle.is_some() {
            self.status_message = self.tr("history.export_in_progress").to_string();
            return;
        }
        let database = self.database_path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-export".to_string())
            .spawn(move || {
                let message = hardwarescope::export::export_comparison(
                    &database,
                    &directory,
                    session,
                    other,
                    &metric,
                    format,
                    &worker_cancel,
                    &worker_progress,
                )
                .unwrap_or_else(|error| format!("Export failed: {error}"));
                let _ = sender.send(message);
            })
            .ok();
        self.pending_message = Some(receiver);
        self.export_progress = Some(progress);
        self.export_total =
            (self.analysis.series.len() + self.analysis.compare_series.len()) as u64;
        self.export_cancel = Some(cancel);
        self.export_handle = handle;
        self.status_message = self.tr("history.exporting").to_string();
    }

    fn reload_snapshots(&mut self) {
        self.saved_snapshots = self
            .storage
            .as_ref()
            .and_then(|storage| storage.snapshots().ok())
            .unwrap_or_default();
    }

    pub(crate) fn save_hardware_snapshot(&mut self) {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        let name = format!("Snapshot {}", self.saved_snapshots.len() + 1);
        let snapshot = hardwarescope::snapshot::HardwareSnapshot::from_inventory(
            &self.inventory,
            name,
            "",
            unix_millis(),
        );
        let outcome = self
            .storage
            .as_mut()
            .map(|storage| storage.save_snapshot(&snapshot));
        match outcome {
            Some(Ok(_)) => {
                self.reload_snapshots();
                self.status_message = self.tr("snapshot.saved").to_string();
            }
            Some(Err(error)) => self.status_message = format!("Snapshot failed: {error}"),
            None => self.status_message = "Local storage is unavailable".to_string(),
        }
    }

    pub(crate) fn toggle_snapshot_selection(&mut self, id: i64) {
        if let Some(index) = self
            .snapshot_selection
            .iter()
            .position(|value| *value == id)
        {
            self.snapshot_selection.remove(index);
        } else {
            self.snapshot_selection.push(id);
            if self.snapshot_selection.len() > 2 {
                self.snapshot_selection.remove(0);
            }
        }
        self.snapshot_comparison = None;
        if self.snapshot_selection.len() == 2 {
            let (a, b) = (self.snapshot_selection[0], self.snapshot_selection[1]);
            let loaded = self.storage.as_ref().and_then(|storage| {
                Some((
                    storage.load_snapshot(a).ok()?,
                    storage.load_snapshot(b).ok()?,
                ))
            });
            if let Some((before, after)) = loaded {
                self.snapshot_comparison = Some((
                    a,
                    b,
                    hardwarescope::snapshot::compare_snapshots(&before, &after),
                ));
            }
        }
    }

    pub(crate) fn delete_hardware_snapshot(&mut self, id: i64) {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        if self.snapshot_delete_armed != Some(id) {
            self.snapshot_delete_armed = Some(id);
            return;
        }
        self.snapshot_delete_armed = None;
        let outcome = self
            .storage
            .as_mut()
            .map(|storage| storage.delete_snapshot(id));
        match outcome {
            Some(Ok(_)) => {
                self.snapshot_selection.retain(|value| *value != id);
                self.snapshot_comparison = None;
                self.reload_snapshots();
                self.status_message = self.tr("snapshot.deleted").to_string();
            }
            Some(Err(error)) => self.status_message = format!("Delete failed: {error}"),
            None => self.status_message = "Local storage is unavailable".to_string(),
        }
    }

    pub(crate) fn export_snapshot_comparison(&mut self, format: ReportFormat) {
        let Some((a, b, comparison)) = self.snapshot_comparison.clone() else {
            self.status_message = self.tr("snapshot.select_two").to_string();
            return;
        };
        let Some(directory) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        let name = |id: i64| {
            self.saved_snapshots
                .iter()
                .find(|snapshot| snapshot.id == id)
                .map(|snapshot| snapshot.name.clone())
                .unwrap_or_else(|| format!("#{id}"))
        };
        let (before_name, after_name) = (name(a), name(b));
        let (payload, extension) = match format {
            ReportFormat::Json => (comparison.to_json().into_bytes(), "json"),
            ReportFormat::Html => (
                comparison.to_html(&before_name, &after_name).into_bytes(),
                "html",
            ),
            _ => (
                comparison.to_text(&before_name, &after_name).into_bytes(),
                "txt",
            ),
        };
        match hardwarescope::export::publish_bytes(
            &directory,
            "snapshot-comparison",
            extension,
            &payload,
        ) {
            Ok(path) => self.status_message = format!("Exported {}", path.display()),
            Err(error) => self.status_message = format!("Export failed: {error}"),
        }
    }

    pub(crate) fn generate_report(&mut self) {
        if !self.report.scope.any() {
            self.report.message = Some(self.tr("reports.select_at_least_one").to_string());
            return;
        }
        let metrics = flatten_snapshot(&self.snapshot, unix_millis());
        let benchmarks: Vec<hardwarescope::report::ReportBenchmark> = self
            .benchmark
            .results
            .iter()
            .map(|result| hardwarescope::report::ReportBenchmark {
                workload: result.workload.as_str().to_string(),
                parameters: format!(
                    "threads={} duration={}ms",
                    result.threads, result.duration_ms
                ),
                result: result
                    .throughput_ops_per_sec
                    .map(|value| format!("{value:.0} op/s"))
                    .or_else(|| {
                        result
                            .throughput_bytes_per_sec
                            .map(|value| format!("{value:.0} B/s"))
                    })
                    .unwrap_or_else(|| "cancelled or failed".to_string()),
                created_at_ms: result.started_at_ms,
            })
            .collect();
        let history = hardwarescope::report::HistorySummary {
            sessions: self.sessions.len() as u64,
            samples: self
                .sessions
                .iter()
                .map(|session| session.sample_count)
                .sum(),
            database_bytes: self
                .storage
                .as_ref()
                .map(|storage| storage.usage_bytes())
                .unwrap_or(0),
            oldest_start_ms: self
                .sessions
                .iter()
                .map(|session| session.started_at_ms)
                .min(),
        };
        let smart: Vec<SmartData> = self.smart.values().cloned().collect();
        let data = ReportData {
            generated_at_ms: unix_millis(),
            app_version: hardwarescope::VERSION,
            inventory: Some(&self.inventory),
            snapshot: Some(&self.snapshot),
            metrics: &metrics,
            benchmarks: &benchmarks,
            smart: &smart,
            history: Some(&history),
        };
        let options = ReportOptions {
            format: self.report.format,
            scope: self.report.scope,
            redact: self.settings.report_redact,
        };
        self.report.preview = Some(hardwarescope::report::render_report(&data, &options));
        self.report.message = None;
    }

    pub(crate) fn save_report(&mut self) {
        let Some(preview) = &self.report.preview else {
            self.report.message = Some(self.tr("reports.no_preview").to_string());
            return;
        };
        let Some(directory) = self.settings.report_directory.clone() else {
            self.report.message = Some(self.tr("destination.required").to_string());
            return;
        };
        match export::publish_bytes(
            &directory,
            "hardwarescope-report",
            self.report.format.extension(),
            preview.as_bytes(),
        ) {
            Ok(path) => {
                self.report.message = Some(format!(
                    "{} {}",
                    self.tr("reports.saved_to"),
                    path.display()
                ))
            }
            Err(error) => self.report.message = Some(format!("Could not save report: {error}")),
        }
    }

    pub(crate) fn reset_settings(&mut self) {
        self.settings = Settings::default();
        self.settings.validate();
        self.view.favorite_sensors = self.settings.favorite_sensors.iter().cloned().collect();
        self.view.hidden_sensors = self.settings.hidden_sensors.iter().cloned().collect();
        self.refresh_theme();
        self.apply_sampling_config();
        self.persist();
        self.status_message = "HardwareScope settings reset".to_string();
    }

    pub(crate) fn add_alert(&mut self) {
        let id = format!("alert-{}", unix_millis());
        self.settings
            .alerts
            .push(AlertRule::new(id, AlertMetric::CpuTemperature, 90.0));
        self.persist();
    }

    pub(crate) fn remove_alert(&mut self, index: usize) {
        if index < self.settings.alerts.len() {
            self.settings.alerts.remove(index);
            self.persist();
        }
    }

    pub(crate) fn adjust_alert(&mut self, index: usize, delta: f64) {
        if let Some(rule) = self.settings.alerts.get_mut(index) {
            rule.threshold = (rule.threshold + delta).clamp(-100.0, 500.0);
            self.persist();
        }
    }

    pub(crate) fn toggle_alert(&mut self, index: usize) {
        if let Some(rule) = self.settings.alerts.get_mut(index) {
            rule.enabled = !rule.enabled;
            self.persist();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "tab" {
            if keystroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.notify();
            return;
        }
        if keystroke.key == "k" && keystroke.modifiers.control {
            if self.view.command_palette_open {
                self.close_command_palette();
            } else {
                self.open_command_palette();
            }
            cx.notify();
            return;
        }
        if self.view.command_palette_open {
            match keystroke.key.as_str() {
                "escape" => self.close_command_palette(),
                "up" => {
                    self.view.command_index = self.view.command_index.saturating_sub(1);
                }
                "down" => {
                    let count = self.filtered_commands().len();
                    if count > 0 {
                        self.view.command_index = (self.view.command_index + 1).min(count - 1);
                    }
                }
                "enter" => {
                    let command = self
                        .filtered_commands()
                        .get(self.view.command_index)
                        .map(|command| command.action);
                    if let Some(action) = command {
                        self.execute_palette_action(action);
                    }
                }
                "backspace" => {
                    self.view.command_query.pop();
                    self.view.command_index = 0;
                }
                "space" => {
                    self.view.command_query.push(' ');
                    self.view.command_index = 0;
                }
                _ => {
                    if let Some(character) = &keystroke.key_char
                        && !keystroke.modifiers.control
                        && !keystroke.modifiers.alt
                    {
                        self.view.command_query.push_str(character);
                        self.view.command_index = 0;
                    }
                }
            }
            cx.notify();
            return;
        }
        if let Some((index, mut input)) = self.view.workspace_rename.clone() {
            let keystroke = &event.keystroke;
            let extend = keystroke.modifiers.shift;
            if keystroke.modifiers.control {
                match keystroke.key.as_str() {
                    "c" => {
                        if let Some(text) = input.copy() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        }
                        return;
                    }
                    "x" => {
                        if let Some(text) = input.cut() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        }
                    }
                    "v" => {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                        {
                            input.paste(&text);
                        }
                    }
                    "a" => input.select_all(),
                    _ => {}
                }
                self.view.workspace_rename = Some((index, input));
                cx.notify();
                return;
            }
            match keystroke.key.as_str() {
                "enter" => {
                    self.view.workspace_rename = Some((index, input));
                    self.commit_workspace_rename();
                    cx.notify();
                    return;
                }
                "escape" => {
                    self.view.workspace_rename = None;
                    cx.notify();
                    return;
                }
                "backspace" => input.backspace(),
                "delete" => input.delete(),
                "left" => input.move_left(extend),
                "right" => input.move_right(extend),
                "home" => input.home(extend),
                "end" => input.end(extend),
                "space" => input.insert(" "),
                // Printable text is delivered by the registered input handler
                // (IME aware); inserting here as well would duplicate it.
                _ => {}
            }
            self.view.workspace_rename = Some((index, input));
            cx.notify();
            return;
        }
        if let Some(mut edit) = self.view.session_edit.clone() {
            let keystroke = &event.keystroke;
            let extend = keystroke.modifiers.shift;
            match keystroke.key.as_str() {
                "enter" => {
                    self.view.session_edit = Some(edit);
                    self.commit_session_edit();
                    cx.notify();
                    return;
                }
                "escape" => {
                    self.view.session_edit = None;
                    cx.notify();
                    return;
                }
                "backspace" => edit.input.backspace(),
                "delete" => edit.input.delete(),
                "left" => edit.input.move_left(extend),
                "right" => edit.input.move_right(extend),
                "home" => edit.input.home(extend),
                "end" => edit.input.end(extend),
                "space" => edit.input.insert(" "),
                _ => {
                    if let Some(character) = &keystroke.key_char
                        && !keystroke.modifiers.control
                        && !keystroke.modifiers.alt
                    {
                        edit.input.insert(character);
                    }
                }
            }
            self.view.session_edit = Some(edit);
            cx.notify();
            return;
        }
        if self.view.search_focused {
            let keystroke = &event.keystroke;
            let extend = keystroke.modifiers.shift;
            if keystroke.modifiers.control {
                match keystroke.key.as_str() {
                    "c" => {
                        if let Some(text) = self.view.search.copy() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        }
                        return;
                    }
                    "x" => {
                        if let Some(text) = self.view.search.cut() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        }
                        cx.notify();
                        return;
                    }
                    "v" => {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                        {
                            self.view.search.paste(&text);
                        }
                        cx.notify();
                        return;
                    }
                    "a" => {
                        self.view.search.select_all();
                        cx.notify();
                        return;
                    }
                    _ => {}
                }
            }
            match keystroke.key.as_str() {
                "escape" => self.view.search_focused = false,
                "backspace" => self.view.search.backspace(),
                "delete" => self.view.search.delete(),
                "left" => self.view.search.move_left(extend),
                "right" => self.view.search.move_right(extend),
                "home" => self.view.search.home(extend),
                "end" => self.view.search.end(extend),
                "space" => self.view.search.insert(" "),
                // Printable text is delivered by the registered input handler.
                _ => {}
            }
            cx.notify();
        }
    }

    fn sidebar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.view.sidebar_collapsed;
        let lang = self.lang();
        let mut navigation = div()
            .id("sidebar-navigation")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .p_2()
            .overflow_y_scroll();
        for page in Page::ALL {
            let selected = self.view.page == page;
            navigation = navigation.child(nav_item(
                theme,
                page.marker(),
                page.icon(),
                t(lang, page.label_key()),
                selected,
                collapsed,
                cx.listener(move |app, _, _, cx| {
                    app.navigate(page);
                    cx.notify();
                }),
            ));
        }
        div()
            .w(px(if collapsed { 64.0 } else { 216.0 }))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .px_3()
                    .py_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(26.0))
                            .rounded_md()
                            .bg(theme.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(gpui::rgb(0x0b1220))
                            .child("HS"),
                    )
                    .when(!collapsed, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text)
                                        .child("HardwareScope"),
                                )
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .font_family(theme.mono_font.clone())
                                        .text_color(theme.text_faint)
                                        .child(format!("v{}", hardwarescope::VERSION)),
                                ),
                        )
                    }),
            )
            .child(navigation)
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.border)
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(compact_action(
                        theme,
                        collapsed,
                        "«",
                        self.tr("settings.sidebar"),
                        cx.listener(|app, _, _, cx| {
                            app.toggle_sidebar();
                            cx.notify();
                        }),
                    ))
                    .child(compact_action(
                        theme,
                        collapsed,
                        "THM",
                        self.tr("common.theme"),
                        cx.listener(|app, _, _, cx| {
                            app.cycle_theme();
                            cx.notify();
                        }),
                    ))
                    .child(compact_action(
                        theme,
                        collapsed,
                        "LNG",
                        self.tr("common.language"),
                        cx.listener(|app, _, _, cx| {
                            app.cycle_language();
                            cx.notify();
                        }),
                    )),
            )
    }

    fn search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.view.search_focused;
        let input_entity = cx.entity();
        let input_focus = self.focus_handle.clone();
        let layout_cell = std::rc::Rc::clone(&self.search_layout);
        let bounds_cell = std::rc::Rc::clone(&self.search_bounds);
        let layout_color = theme.text;
        let placeholder = self.tr("common.search");
        let text = self.view.search.text.clone();
        let layout_text = text.clone();
        let cursor = self.view.search.cursor;
        let mut rendered = text.clone();
        if focused {
            rendered.insert(cursor.min(rendered.len()), '▌');
        }
        if rendered.is_empty() {
            rendered = placeholder.to_string();
        }
        div()
            .id("global-search")
            .relative()
            .role(gpui::Role::TextInput)
            .aria_label("Search")
            .debug_selector(|| "global-search".to_string())
            .flex()
            .items_center()
            .gap_2()
            .w(px(300.0))
            .px_3()
            .py_1p5()
            .rounded_md()
            .bg(theme.surface_alt)
            .border_1()
            .border_color(if focused { theme.accent } else { theme.border })
            .cursor_text()
            .on_click(cx.listener(|app, _, window, cx| {
                app.view.search_focused = true;
                window.focus(&app.focus_handle, cx);
                cx.notify();
            }))
            .child(
                div()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(">"),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        // Register the entity as the IME/text input handler for
                        // this element while the field's focus handle is active,
                        // and record the real shaped line for bounds queries.
                        let font = window.text_style().font();
                        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
                        let run = gpui::TextRun {
                            len: layout_text.len(),
                            font,
                            color: layout_color.into(),
                            ..Default::default()
                        };
                        let line = window.text_system().shape_line(
                            layout_text.clone().into(),
                            font_size,
                            &[run],
                            None,
                        );
                        *layout_cell.borrow_mut() = Some(line);
                        bounds_cell.set(Some(bounds));
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, input_entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(if text.is_empty() {
                        theme.text_faint
                    } else {
                        theme.text
                    })
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(rendered),
            )
    }

    fn top_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let interval = self.settings.sampling_interval_ms;
        let paused = self.view.paused;
        div()
            .h(px(54.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .child(self.search_field(theme, cx))
            .child(div().flex_1())
            .child(chip(
                theme,
                if paused {
                    self.tr("common.resume")
                } else {
                    self.tr("common.pause")
                },
                paused,
                cx.listener(|app, _, _, cx| {
                    app.toggle_pause();
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                format!("{interval} ms"),
                false,
                cx.listener(|app, _, _, cx| {
                    app.cycle_interval();
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                if self.theme.is_dark() {
                    "DARK"
                } else {
                    "LIGHT"
                },
                false,
                cx.listener(|app, _, _, cx| {
                    app.cycle_theme();
                    cx.notify();
                }),
            ))
    }

    fn status_bar(&self, theme: &Theme) -> impl IntoElement {
        let dropped = self
            .engine
            .as_ref()
            .map(|engine| engine.replaced_snapshots())
            .unwrap_or(0);
        let errors = self.snapshot.errors.len();
        let alerts = self.settings.alerts.len();
        div()
            .h(px(26.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_4()
            .px_4()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .font_family(theme.mono_font.clone())
            .text_size(px(10.0))
            .text_color(theme.text_faint)
            .child(format!(
                "{}: {}",
                self.tr("status.sampling"),
                if self.view.paused {
                    self.tr("status.paused")
                } else {
                    "live"
                }
            ))
            .child(format!(
                "interval {} ms",
                self.settings.sampling_interval_ms
            ))
            .child(format!("dropped {dropped}"))
            .child(format!("errors {errors}"))
            .child(format!("alerts {alerts}"))
            .when(!self.status_message.is_empty(), |this| {
                this.child(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .text_color(theme.text_muted)
                        .child(self.status_message.clone()),
                )
            })
            .child(div().flex_1())
            .child(format!("HardwareScope v{}", hardwarescope::VERSION))
    }
}

fn compact_action(
    theme: &Theme,
    collapsed: bool,
    marker: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover = theme.surface_hover;
    div()
        .id(format!("compact-{marker}"))
        .debug_selector(move || format!("compact-{marker}"))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .on_click(on_click)
        .child(
            div()
                .w(px(24.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(marker),
        )
        .when(!collapsed, |this| {
            this.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(label),
            )
        })
}

fn state_key(state: hardwarescope::model::Availability) -> &'static str {
    match state {
        hardwarescope::model::Availability::Available => "common.available",
        hardwarescope::model::Availability::Unsupported => "common.unsupported",
        hardwarescope::model::Availability::PermissionRestricted => "common.permission_restricted",
        hardwarescope::model::Availability::TemporarilyUnavailable => {
            "common.temporarily_unavailable"
        }
        hardwarescope::model::Availability::Stale => "common.stale",
        hardwarescope::model::Availability::DeviceDisconnected => "common.device_disconnected",
        hardwarescope::model::Availability::InvalidReading => "common.invalid_reading",
        hardwarescope::model::Availability::NotSampled => "common.not_sampled",
        hardwarescope::model::Availability::Disabled => "common.disabled",
    }
}

impl Focusable for HardwareScopeApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HardwareScopeApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex()
            .size_full()
            .bg(theme.bg)
            .text_color(theme.text)
            .font_family(theme.ui_font.clone())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(self.sidebar(&theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.top_bar(&theme, cx))
                    .when(self.view.command_palette_open, |this| {
                        this.child(self.command_palette(&theme, cx))
                    })
                    .child(
                        div()
                            .id("main-content-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(div().p_5().child(self.render_page(&theme, cx))),
                    )
                    .child(self.status_bar(&theme)),
            )
    }
}

impl Drop for HardwareScopeApp {
    fn drop(&mut self) {
        // 1. Cancel and join the benchmark worker.
        self.benchmark.cancel.store(true, Ordering::Relaxed);
        if let Some(handle) = self.benchmark.handle.take() {
            let _ = handle.join();
        }
        // 2. Cancel and join a background export.
        if let Some(cancel) = &self.export_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.export_handle.take() {
            let _ = handle.join();
        }
        // 3. Cancel and join a SMART query (bounded by its own timeout).
        self.smart_cancel.store(true, Ordering::Relaxed);
        if let Some((_, handle)) = self.smart_pending.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.inventory_handle.take() {
            let _ = handle.join();
        }
        if let Some((_, handle)) = self.history_pending.take() {
            let _ = handle.join();
        }
        // 4. Stop forwarding samples, then flush and close the recording.
        if let Some(engine) = &mut self.engine {
            let _ = engine.stop_recording_sync(Duration::from_secs(2));
        }
        if let Some(session) = self.recording.take() {
            let _ = session.stop();
        }
        // 5. SamplingEngine::drop shuts down and joins the sampler.
    }
}

// Keep the enum imports used by pages reachable through the crate.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_selection_prefers_installed_families() {
        let available = vec!["DejaVu Sans".to_string(), "JetBrains Mono".to_string()];
        assert_eq!(
            pick_font(&available, &["Missing", "DejaVu Sans"], "x"),
            "DejaVu Sans"
        );
        assert_eq!(
            pick_font(&available, &["Missing"], "Fallback"),
            "DejaVu Sans"
        );
        assert_eq!(pick_font(&[], &["Missing"], "Fallback"), "Fallback");
    }

    #[test]
    fn comparison_incompatibility_is_explicit() {
        let mut analysis = RecordingAnalysis {
            generation: 3,
            session_id: Some(1),
            ..RecordingAnalysis::default()
        };
        let point = hardwarescope::history::SeriesPoint {
            at_ms: 1,
            value: Some(1.0),
        };
        analysis.accept(HistoryQuery {
            generation: 3,
            session_id: 1,
            metrics: Some(vec!["m".to_string()]),
            series: Some(vec![point]),
            summary: None,
            compare_series: Some(Vec::new()),
            compare_summary: None,
            error: None,
        });
        assert!(analysis.compare_incompatible);
        analysis.accept(HistoryQuery {
            generation: 3,
            session_id: 1,
            metrics: Some(vec!["m".to_string()]),
            series: Some(vec![point]),
            summary: None,
            compare_series: Some(vec![point]),
            compare_summary: None,
            error: None,
        });
        assert!(!analysis.compare_incompatible);
    }

    #[test]
    fn obsolete_history_results_are_rejected() {
        let mut analysis = RecordingAnalysis {
            generation: 5,
            session_id: Some(1),
            ..RecordingAnalysis::default()
        };
        let obsolete = HistoryQuery {
            generation: 4,
            session_id: 1,
            metrics: Some(vec!["m".to_string()]),
            series: Some(vec![hardwarescope::history::SeriesPoint {
                at_ms: 1,
                value: Some(9.0),
            }]),
            summary: None,
            compare_series: None,
            compare_summary: None,
            error: None,
        };
        assert!(analysis.accept(obsolete).is_none());
        assert!(
            analysis.metrics.is_empty(),
            "obsolete result must not be applied"
        );

        let current = HistoryQuery {
            generation: 5,
            session_id: 1,
            metrics: Some(vec!["m".to_string()]),
            series: Some(vec![hardwarescope::history::SeriesPoint {
                at_ms: 2,
                value: Some(3.0),
            }]),
            summary: None,
            compare_series: None,
            compare_summary: None,
            error: None,
        };
        let follow = analysis.accept(current);
        assert_eq!(analysis.metrics, vec!["m".to_string()]);
        assert_eq!(analysis.series[0].value, Some(3.0));
        assert_eq!(follow, Some((1, "m".to_string())));
    }

    #[test]
    fn benchmark_ui_starts_with_bounded_defaults() {
        let ui = BenchmarkUi::new();
        assert!(!ui.running);
        assert!(!ui.storage_confirmed);
        assert_eq!(ui.duration_s, 5);
        assert!(ui.results.is_empty());
    }
}

#[cfg(test)]
mod gpui_tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};
    use hardwarescope::model::snapshot::{SensorCategory, SensorReading};
    use hardwarescope::model::{Availability, Unit};

    fn sensor(id: &str, chip: &str, label: &str, value: Option<f64>) -> SensorReading {
        SensorReading {
            id: id.to_string(),
            chip: chip.to_string(),
            device: None,
            label: label.to_string(),
            category: SensorCategory::Temperature,
            unit: Unit::Celsius,
            availability: if value.is_some() {
                Availability::Available
            } else {
                Availability::Unsupported
            },
            value,
            source: "fixture".to_string(),
            timestamp_ms: 0,
        }
    }

    fn snapshot_with_sensors() -> Snapshot {
        Snapshot {
            sensors: vec![
                sensor("a", "coretemp", "Package id 0", Some(40.0)),
                sensor("b", "nvme", "Composite", Some(30.0)),
            ],
            ..Snapshot::default()
        }
    }

    fn test_app(
        settings: Settings,
        snapshot: Snapshot,
        cx: &mut gpui::Context<HardwareScopeApp>,
    ) -> HardwareScopeApp {
        test_app_with_inventory(settings, Inventory::default(), snapshot, cx)
    }

    fn test_app_with_inventory(
        settings: Settings,
        inventory: Inventory,
        snapshot: Snapshot,
        cx: &mut gpui::Context<HardwareScopeApp>,
    ) -> HardwareScopeApp {
        cx.set_app_identity("dev.hardwarescope.HardwareScope", "HardwareScope");
        let available = cx.text_system().all_font_names();
        let ui_font = pick_font(&available, &["DejaVu Sans"], "DejaVu Sans");
        let mono_font = pick_font(&available, &["DejaVu Sans Mono"], "DejaVu Sans Mono");
        let mut theme = Theme::resolved(settings.theme.resolve(true));
        theme.ui_font = ui_font.clone();
        theme.mono_font = mono_font.clone();
        HardwareScopeApp {
            view: ViewState::from_settings(&settings),
            settings,
            inventory,
            snapshot,
            engine: None,
            histories: HashMap::new(),
            sensor_stats: HashMap::new(),
            alert_engine: AlertEngine::new(),
            diagnostics: DiagnosticEngine::new(),
            process_history: Default::default(),
            alert_events: Vec::new(),
            storage: None,
            sessions: Vec::new(),
            saved_snapshots: Vec::new(),
            snapshot_selection: Vec::new(),
            snapshot_comparison: None,
            snapshot_delete_armed: None,
            session_delete_armed: None,
            delete_after_export: None,
            recording: None,
            recording_status: RecordingStatus::default(),
            profile_owned: false,
            _profile_lock: None,
            benchmark: BenchmarkUi::new(),
            suite_running: false,
            suite_queue: std::collections::VecDeque::new(),
            minimize_to_tray: false,
            tray_started: false,
            tray_receiver: None,
            smart: HashMap::new(),
            smart_pending: None,
            smart_cancel: Arc::new(AtomicBool::new(false)),
            inventory_pending: None,
            inventory_handle: None,
            last_inventory_refresh: std::time::Instant::now(),
            settings_path: std::env::temp_dir().join(format!(
                "hardwarescope-gpui-test-{}.json",
                std::process::id()
            )),
            analysis: RecordingAnalysis::default(),
            retention_preview: None,
            retention_armed: false,
            history_pending: None,
            database_path: std::env::temp_dir().join("hardwarescope-gpui-test.sqlite3"),
            profile_path: std::env::temp_dir().join("hardwarescope-gpui-test-profile"),
            report: ReportUi::new(),
            theme,
            system_prefers_dark: true,
            focus_handle: cx.focus_handle(),
            status_message: String::new(),
            pending_message: None,
            export_progress: None,
            export_total: 0,
            gpu_transfer_result: None,
            search_layout: Default::default(),
            search_bounds: Default::default(),
            export_cancel: None,
            export_handle: None,
            started_at: std::time::Instant::now(),
            reported_first_sample: true,
            ui_font,
            mono_font,
        }
    }

    fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("selector {selector} not found"));
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn navigation_click_changes_page(cx: &mut TestAppContext) {
        let (app, cx) =
            cx.add_window_view(|_, cx| test_app(Settings::default(), Snapshot::default(), cx));
        click(cx, "nav-SNS");
        assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Sensors);
        click(cx, "nav-SSD");
        assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Storage);
        click(cx, "nav-SET");
        assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Settings);
    }

    #[gpui::test]
    async fn theme_and_language_clicks_update_state(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "chip-DARK");
        click(cx, "chip-DARK");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.theme),
            ThemePreference::Light
        );
        assert!(!app.read_with(cx, |app, _| app.theme.is_dark()));
        click(cx, "compact-LNG");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.language),
            Language::Romanian
        );
    }

    #[gpui::test]
    async fn search_input_filters_sensors(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
        click(cx, "global-search");
        cx.simulate_input("core");
        assert_eq!(
            app.read_with(cx, |app, _| app.view.search.text.clone()),
            "core"
        );
        assert_eq!(
            app.read_with(cx, |app, _| app
                .view
                .visible_sensors(&app.snapshot.sensors)
                .len()),
            1
        );
        cx.simulate_keystrokes("backspace backspace backspace backspace");
        assert_eq!(app.read_with(cx, |app, _| app.view.search.text.clone()), "");
    }

    #[gpui::test]
    async fn favorite_sensor_click_updates_state(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
        click(cx, "nav-SNS");
        click(cx, "fav-a");
        assert!(app.read_with(cx, |app, _| app.view.favorite_sensors.contains("a")));
        assert!(app.read_with(cx, |app, _| {
            app.settings.favorite_sensors.contains(&"a".to_string())
        }));
        click(cx, "fav-a");
        assert!(!app.read_with(cx, |app, _| app.view.favorite_sensors.contains("a")));
    }

    #[gpui::test]
    async fn benchmark_controls_update_configuration(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "nav-BEN");
        click(cx, "chip-CPU SHA-256 (cryptographic)");
        assert_eq!(
            app.read_with(cx, |app, _| app.benchmark.workload),
            Workload::CpuSha256
        );
        click(cx, "chip-5s");
        assert_eq!(app.read_with(cx, |app, _| app.benchmark.duration_s), 5);
        click(cx, "chip-Storage sequential");
        click(cx, "bench-direct-io");
        assert!(app.read_with(cx, |app, _| app.benchmark.direct_io));
        click(cx, "correlate-telemetry");
        assert!(app.read_with(cx, |app, _| app.benchmark.correlate_telemetry));
    }

    #[gpui::test]
    async fn alert_can_be_added_from_the_interface(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "nav-SET");
        click(cx, "action-Add alert");
        assert_eq!(app.read_with(cx, |app, _| app.settings.alerts.len()), 1);
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.alerts[0].metric),
            AlertMetric::CpuTemperature
        );
    }

    #[gpui::test]
    async fn directory_chooser_sets_benchmark_destination(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "nav-BEN");
        click(cx, "chip-CPU integer");
        click(cx, "chip-Storage sequential");
        let chosen = tempfile::tempdir().unwrap();
        let chosen_path = std::fs::canonicalize(chosen.path()).unwrap();
        click(cx, "action-Choose directory");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![chosen_path.clone()]));
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.benchmark_directory.clone()),
            Some(chosen_path)
        );
        // An invalid selection is rejected and reported.
        click(cx, "action-Choose directory");
        cx.simulate_path_prompt_response(|_| {
            Some(vec![std::path::PathBuf::from("/definitely/missing")])
        });
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.status_message.contains("not an existing directory")
        }));
    }

    #[gpui::test]
    async fn dashboard_layout_can_be_reordered_pinned_removed_and_restored(
        cx: &mut TestAppContext,
    ) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "chip-Edit layout");
        assert!(app.read_with(cx, |app, _| app.view.dashboard_editing));
        let second = app.read_with(cx, |app, _| app.settings.dashboard_cards[1]);
        click(cx, "dash-right-0");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.dashboard_cards[0]),
            second
        );
        click(cx, "dash-pin-0");
        assert!(app.read_with(cx, |app, _| app.settings.dashboard_pinned.contains(&second)));
        click(cx, "dash-remove-0");
        assert!(!app.read_with(cx, |app, _| app.settings.dashboard_cards.contains(&second)));
        assert!(!app.read_with(cx, |app, _| app.settings.dashboard_pinned.contains(&second)));
        click(cx, "dash-add-cpu_temperature");
        assert!(app.read_with(cx, |app, _| {
            app.settings
                .dashboard_cards
                .contains(&hardwarescope::config::DashboardCard::CpuTemperature)
        }));
        click(cx, "chip-Restore default layout");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.dashboard_cards.len()),
            hardwarescope::config::DashboardCard::ALL.len()
        );
        click(cx, "chip-60 s");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.chart_window),
            hardwarescope::config::ChartWindow::M5
        );
    }

    #[gpui::test]
    async fn gpu_selection_prefers_live_adapter_and_remembers_choice(cx: &mut TestAppContext) {
        use hardwarescope::model::snapshot::{GpuInfo, GpuSample, GpuVendor};
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let inventory = Inventory {
            gpus: vec![
                GpuInfo {
                    id: "pci:igpu".to_string(),
                    name: "Active GPU".to_string(),
                    vendor: GpuVendor::Amd,
                    ..Default::default()
                },
                GpuInfo {
                    id: "pci:dgpu".to_string(),
                    name: "Suspended GPU".to_string(),
                    vendor: GpuVendor::Nvidia,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let snapshot = Snapshot {
            gpus: vec![
                GpuSample {
                    id: "pci:igpu".to_string(),
                    utilization_percent: Some(0.0),
                    ..Default::default()
                },
                GpuSample {
                    id: "pci:dgpu".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let (app, cx) =
            cx.add_window_view(|_, cx| test_app_with_inventory(settings, inventory, snapshot, cx));
        // The remembered GPU takes precedence after an explicit choice.
        click(cx, "chip-Suspended GPU");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.selected_gpu_id.clone()),
            Some("pci:dgpu".to_string())
        );
        click(cx, "chip-Active GPU");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.selected_gpu_id.clone()),
            Some("pci:igpu".to_string())
        );
    }

    #[gpui::test]
    async fn sensor_groups_collapse_and_expand(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
        click(cx, "nav-SNS");
        click(cx, "group-coretemp");
        assert!(app.read_with(cx, |app, _| {
            app.settings
                .collapsed_sensor_groups
                .contains(&"coretemp".to_string())
        }));
        click(cx, "sensors-expand-all");
        assert!(app.read_with(cx, |app, _| app.settings.collapsed_sensor_groups.is_empty()));
        click(cx, "sensors-collapse-all");
        assert!(app.read_with(cx, |app, _| {
            app.settings
                .collapsed_sensor_groups
                .contains(&"nvme".to_string())
        }));
    }

    #[gpui::test]
    async fn cpu_topology_selection_updates_inspector(cx: &mut TestAppContext) {
        use hardwarescope::model::snapshot::{CpuCoreTopology, CpuInfo, CpuPackageTopology};
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let mut cpu = CpuInfo::default();
        cpu.topology.packages.push(CpuPackageTopology {
            id: 0,
            cores: vec![CpuCoreTopology {
                id: 0,
                siblings: vec![0, 1],
                numa_node: Some(0),
                core_class: None,
            }],
        });
        let inventory = Inventory {
            cpu,
            ..Default::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| {
            test_app_with_inventory(settings, inventory, Snapshot::default(), cx)
        });
        click(cx, "nav-CPU");
        click(cx, "cpu-1");
        assert_eq!(app.read_with(cx, |app, _| app.view.selected_cpu), Some(1));
    }

    #[gpui::test]
    async fn metric_inspector_actions_update_state_and_clipboard(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
        click(cx, "nav-SNS");
        click(cx, "inspect-a");
        assert_eq!(
            app.read_with(cx, |app, _| app.view.selected_sensor.clone()),
            Some("a".to_string())
        );
        click(cx, "inspect-fav");
        assert!(app.read_with(cx, |app, _| app.view.favorite_sensors.contains("a")));
        click(cx, "inspect-alert");
        assert_eq!(app.read_with(cx, |app, _| app.settings.alerts.len()), 1);
        click(cx, "inspect-copy");
        let clipboard = cx.read_from_clipboard().expect("clipboard content");
        let text = clipboard.text().unwrap_or_default();
        assert!(text.contains("coretemp"), "clipboard: {text}");
        click(cx, "inspect-close");
        assert_eq!(
            app.read_with(cx, |app, _| app.view.selected_sensor.clone()),
            None
        );
    }

    #[gpui::test]
    async fn alert_notification_is_delivered_only_when_enabled(cx: &mut TestAppContext) {
        use hardwarescope::alerts::{AlertMetric, AlertRule};
        let mut settings = Settings {
            language: Language::English,
            notifications_enabled: true,
            ..Settings::default()
        };
        settings.alerts.push(AlertRule {
            min_duration_s: 0,
            cooldown_s: 0,
            hysteresis: 0.0,
            ..AlertRule::new("cpu-hot", AlertMetric::CpuTemperature, 90.0)
        });
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, cx| {
            let snapshot = Snapshot {
                sensors: vec![sensor("t", "k10temp", "Tctl", Some(95.0))],
                ..Snapshot::default()
            };
            let events = app.ingest(snapshot);
            assert_eq!(events.len(), 1);
            app.notify_alerts(&events, cx);
        });
        let notifications = cx.shown_system_notifications();
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].body.contains("CPU"));
    }

    #[gpui::test]
    async fn chart_pointer_inspection_and_zoom_change_state(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        let base = hardwarescope::model::unix_millis();
        app.update(cx, |app, cx| {
            for index in 0..10u64 {
                app.push_history("cpu.usage.total", base + index * 1000, Some(index as f64));
            }
            cx.notify();
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("overview-cpu").expect("CPU chart");
        cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
        cx.run_until_parked();
        let key = format!(
            "overview-cpu:{}",
            hardwarescope::i18n::t(Language::English, "overview.chart_cpu")
        );
        let hover = app
            .read_with(cx, |app, _| app.view.chart_state(&key).hover)
            .expect("pointer inspection");
        assert!(
            hover.timestamp_ms.abs_diff(base + 4500) <= 50,
            "expected the middle sample at {}, got {}",
            base + 4500,
            hover.timestamp_ms
        );
        assert!((hover.fraction - 0.5).abs() < 0.02);

        click(cx, "chart-overview-cpu-zoom-in");
        let state = app.read_with(cx, |app, _| app.view.chart_state(&key));
        let zoom = state.zoom.expect("zoom range");
        assert!(zoom.1 - zoom.0 < 9_000, "zoom must reduce the visible span");
        assert!(state.frozen);
        click(cx, "chart-overview-cpu-freeze");
        assert!(!app.read_with(cx, |app, _| app.view.chart_state(&key).frozen));
        assert_eq!(
            app.read_with(cx, |app, _| app.view.chart_state(&key).zoom),
            None
        );
    }

    #[gpui::test]
    async fn recording_metric_selection_updates_settings(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "nav-HIS");
        click(cx, "cat-cpu");
        assert!(!app.read_with(cx, |app, _| app.settings.recording_record_all));
        assert!(app.read_with(cx, |app, _| {
            app.settings
                .recording_metrics
                .contains(&"cpu.usage.total".to_string())
        }));
        click(cx, "metric-cpu.usage.total");
        assert!(!app.read_with(cx, |app, _| {
            app.settings
                .recording_metrics
                .contains(&"cpu.usage.total".to_string())
        }));
        click(cx, "rec-all");
        assert!(app.read_with(cx, |app, _| app.settings.recording_record_all));
        assert!(app.read_with(cx, |app, _| app.settings.recording_metrics.is_empty()));
    }

    #[gpui::test]
    async fn workspace_profiles_create_select_rename_and_delete(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        let initial = app.read_with(cx, |app, _| app.settings.workspaces.len());
        assert!(initial >= 6);

        click(cx, "ws-new");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.workspaces.len()),
            initial + 1
        );
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.active_workspace),
            initial
        );

        click(cx, "ws-dup");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.workspaces.len()),
            initial + 2
        );

        click(cx, "ws-0");
        assert_eq!(app.read_with(cx, |app, _| app.settings.active_workspace), 0);
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.dashboard_cards.clone()),
            app.read_with(cx, |app, _| app.settings.workspaces[0].cards.clone())
        );

        let old_name = app.read_with(cx, |app, _| app.settings.workspaces[0].name.clone());
        click(cx, "ws-ren");
        for _ in 0..old_name.chars().count() {
            cx.simulate_keystrokes("backspace");
        }
        cx.simulate_input("Renamed");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.workspaces[0].name.clone()),
            "Renamed"
        );

        click(cx, "ws-del");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.workspaces.len()),
            initial + 1
        );
        assert!(!app.read_with(cx, |app, _| {
            app.settings.workspaces.iter().any(|w| w.name == "Renamed")
        }));
    }

    #[gpui::test]
    async fn command_palette_executes_real_actions(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "global-search");
        cx.simulate_keystrokes("ctrl-k");
        assert!(app.read_with(cx, |app, _| app.view.command_palette_open));
        cx.simulate_input("sensors");
        let first = app.read_with(cx, |app, _| {
            app.filtered_commands()
                .first()
                .map(|command| command.label.clone())
        });
        assert!(first.unwrap_or_default().contains("Sensors"));
        cx.simulate_keystrokes("enter");
        assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Sensors);
        assert!(!app.read_with(cx, |app, _| app.view.command_palette_open));
        cx.simulate_keystrokes("ctrl-k");
        assert!(app.read_with(cx, |app, _| app.view.command_palette_open));
        cx.simulate_keystrokes("escape");
        assert!(!app.read_with(cx, |app, _| app.view.command_palette_open));
    }

    #[gpui::test]
    async fn hardware_snapshots_can_be_saved_compared_exported_and_deleted(
        cx: &mut TestAppContext,
    ) {
        let export_dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            language: Language::English,
            export_directory: Some(export_dir.path().to_path_buf()),
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.storage = Some(Storage::in_memory().unwrap());
            // Isolated in-memory owner; no real profile is touched.
            app.profile_owned = true;
        });
        click(cx, "nav-OS");
        click(cx, "action-Save snapshot");
        click(cx, "action-Save snapshot");
        assert_eq!(app.read_with(cx, |app, _| app.saved_snapshots.len()), 2);
        click(cx, "snap-select-0");
        assert_eq!(app.read_with(cx, |app, _| app.snapshot_selection.len()), 1);
        // Select the remaining snapshot through the same state transition;
        // hit-testing a second row is covered by the other GPUI tests.
        let second = app.read_with(cx, |app, _| {
            app.saved_snapshots
                .iter()
                .find(|saved| !app.snapshot_selection.contains(&saved.id))
                .map(|saved| saved.id)
                .unwrap()
        });
        app.update(cx, |app, _| app.toggle_snapshot_selection(second));
        assert!(
            app.read_with(cx, |app, _| app.snapshot_comparison.is_some()),
            "selection: {:?}",
            app.read_with(cx, |app, _| app.snapshot_selection.clone())
        );
        click(cx, "snap-export-json");
        let exported = std::fs::read_dir(export_dir.path()).unwrap().count();
        assert!(exported >= 1, "comparison export must be published");
        click(cx, "snap-delete-0");
        click(cx, "snap-delete-0");
        assert_eq!(app.read_with(cx, |app, _| app.saved_snapshots.len()), 1);
    }

    #[gpui::test]
    async fn diagnostics_workspace_filters_and_acknowledges(cx: &mut TestAppContext) {
        use hardwarescope::diagnostics::{
            DiagnosticAvailability, DiagnosticCategory, DiagnosticObservation, DiagnosticSeverity,
            EvidenceKind, ObservationState,
        };
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.diagnostics.history.push(DiagnosticObservation {
                rule_id: "test.rule".to_string(),
                category: DiagnosticCategory::Storage,
                severity: DiagnosticSeverity::Warning,
                title_key: "diagnostics.rule.smart_health_failed",
                device: None,
                source: "fixture".to_string(),
                evidence: Some("synthetic".to_string()),
                explanation_key: "diagnostics.explain.generic",
                limitations_key: "diagnostics.limit.read_only",
                evidence_kind: EvidenceKind::Informational,
                availability: DiagnosticAvailability::Available,
                timestamp_ms: 1,
                state: ObservationState::Active,
            });
        });
        click(cx, "nav-DIA");
        click(cx, "diag-filter-storage");
        assert_eq!(
            app.read_with(cx, |app, _| app.view.diagnostic_filter),
            Some(DiagnosticCategory::Storage)
        );
        click(cx, "diag-ack-test.rule");
        assert_eq!(
            app.read_with(cx, |app, _| app.diagnostics.history[0].state),
            ObservationState::Acknowledged
        );
    }

    #[gpui::test]
    async fn benchmark_suites_can_be_saved_duplicated_selected_and_deleted(
        cx: &mut TestAppContext,
    ) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "nav-BEN");
        let initial = app.read_with(cx, |app, _| app.settings.benchmark_suites.len());
        assert!(initial >= 3);
        click(cx, "action-Save suite");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
            initial + 1
        );
        click(cx, "suite-dup");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
            initial + 2
        );
        click(cx, "suite-del");
        assert_eq!(
            app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
            initial + 1
        );
        click(cx, "suite-0");
        assert_eq!(app.read_with(cx, |app, _| app.settings.selected_suite), 0);
        click(cx, "suite-scaling");
        let threads: Vec<usize> = app.read_with(cx, |app, _| {
            app.settings.benchmark_suites[app.settings.selected_suite]
                .steps
                .iter()
                .map(|step| step.threads)
                .collect()
        });
        assert_eq!(threads, vec![1, 2, 4], "conservative scaling thread counts");
    }

    #[gpui::test]
    async fn compact_window_opens_and_shares_the_application_entity(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        let before = cx.update(|_, cx| cx.windows().len());
        click(cx, "compact-open");
        cx.run_until_parked();
        let after = cx.update(|_, cx| cx.windows().len());
        assert_eq!(after, before + 1, "compact window must open");
        // The compact view holds the same entity; the app must still be readable.
        assert!(app.read_with(cx, |app, _| app.settings.language == Language::English));
    }

    #[gpui::test]
    async fn process_pinning_shows_bounded_history(cx: &mut TestAppContext) {
        use hardwarescope::model::snapshot::ProcessSample;
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let snapshot = Snapshot {
            processes: vec![ProcessSample {
                pid: 100,
                name: "worker".to_string(),
                start_time_s: Some(5.0),
                cpu_percent: Some(10.0),
                ..ProcessSample::default()
            }],
            process_fresh: true,
            ..Snapshot::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot, cx));
        click(cx, "nav-PS");
        click(cx, "pin-0");
        assert_eq!(app.read_with(cx, |app, _| app.process_history.len()), 1);
        click(cx, "pin-0");
        assert_eq!(app.read_with(cx, |app, _| app.process_history.len()), 0);
    }

    #[gpui::test]
    async fn inventory_is_rediscovered_automatically_without_overlap(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.last_inventory_refresh =
                std::time::Instant::now() - INVENTORY_REFRESH_INTERVAL - Duration::from_secs(1);
        });
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(app.read_with(cx, |app, _| app.inventory_pending.is_some()));
        // A second poll must not start a second refresh.
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            app.update(cx, |app, cx| {
                app.poll(cx);
            });
            if app.read_with(cx, |app, _| app.inventory_pending.is_none()) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "inventory refresh did not finish"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[gpui::test]
    async fn tray_actions_pause_and_resume_monitoring(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        let sender = app.update(cx, |app, _| app.create_tray_channel());
        sender.send(TrayAction::Pause).unwrap();
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(app.read_with(cx, |app, _| app.view.paused));
        sender.send(TrayAction::Resume).unwrap();
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(!app.read_with(cx, |app, _| app.view.paused));
    }

    #[gpui::test]
    async fn history_comparison_export_is_validated_end_to_end(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("history.sqlite3");
        let exports = dir.path().join("exports");
        let (a, b) = {
            let mut storage = Storage::open(&database).unwrap();
            let a = storage.start_session("A", 1_000, 1000).unwrap();
            let b = storage.start_session("B", 2_000, 2000).unwrap();
            storage
                .insert_samples(
                    a,
                    &[
                        hardwarescope::storage::SampleRow {
                            metric_id: "cpu".to_string(),
                            timestamp_ms: 1_500,
                            value: Some(1.5),
                        },
                        hardwarescope::storage::SampleRow {
                            metric_id: "other".to_string(),
                            timestamp_ms: 1_600,
                            value: Some(9.0),
                        },
                    ],
                )
                .unwrap();
            storage
                .insert_samples(
                    b,
                    &[hardwarescope::storage::SampleRow {
                        metric_id: "cpu".to_string(),
                        timestamp_ms: 2_100,
                        value: Some(2.5),
                    }],
                )
                .unwrap();
            storage
                .finish_session(a, hardwarescope::storage::SessionStatus::Completed, 3_000)
                .unwrap();
            storage
                .finish_session(b, hardwarescope::storage::SessionStatus::Completed, 3_000)
                .unwrap();
            (a, b)
        };
        let settings = Settings {
            language: Language::English,
            export_directory: Some(exports.clone()),
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.database_path = database;
            app.analysis.session_id = Some(a);
            app.analysis.compare_session_id = Some(b);
            app.analysis.selected_metric = Some("cpu".to_string());
        });
        click(cx, "nav-HIS");
        click(cx, "history-export-csv");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while app.read_with(cx, |app, _| app.pending_message.is_some()) {
            app.update(cx, |app, cx| {
                app.poll(cx);
            });
            assert!(
                std::time::Instant::now() < deadline,
                "export did not finish"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let files: Vec<_> = std::fs::read_dir(&exports).unwrap().flatten().collect();
        assert_eq!(files.len(), 1, "one published export");
        let mut reader = csv::Reader::from_path(files[0].path()).unwrap();
        let rows: Vec<csv::StringRecord> = reader.records().map(|row| row.unwrap()).collect();
        assert_eq!(rows.len(), 2, "only the selected metric, both sessions");
        assert!(rows.iter().any(|row| row.get(0) == Some("A")
            && row.get(3) == Some("1500")
            && row.get(4) == Some("500")
            && row.get(5) == Some("1.5")));
        assert!(
            rows.iter()
                .any(|row| row.get(0) == Some("B") && row.get(5) == Some("2.5"))
        );
        assert!(!rows.iter().any(|row| row.get(2) == Some("other")));
    }

    #[gpui::test]
    async fn tab_traversal_activates_navigation(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "global-search");
        cx.simulate_keystrokes("tab tab enter");
        assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Processor);
    }

    #[gpui::test]
    async fn ime_text_replacement_uses_utf16_offsets(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        click(cx, "global-search");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.view.search.set_text("abc");
                // Replace the first two characters with a multi-byte one.
                app.replace_text_in_range(Some(0..2), "ș", window, cx);
                assert_eq!(app.view.search.text, "șc");
                assert_eq!(app.text_length_utf16(window, cx), Some(2));
                app.set_selected_text_range(0..1, window, cx);
                let selection = app.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selection.range, 0..1);
                assert!(!selection.reversed);
                // Range text is returned in UTF-16 units.
                let mut adjusted = None;
                assert_eq!(
                    app.text_for_range(1..2, &mut adjusted, window, cx)
                        .as_deref(),
                    Some("c")
                );
                assert_eq!(adjusted, Some(1..2));
            });
        });
        cx.update(|_, cx| {
            app.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        let field = cx
            .debug_bounds("global-search")
            .expect("search field bounds");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                let bounds = app
                    .bounds_for_range(0..1, field, window, cx)
                    .expect("real text bounds after layout");
                assert!(bounds.size.width > px(0.0));
                assert!(bounds.left() >= field.left());
                let index = app.character_index_for_point(
                    gpui::point(field.left() + px(1.0), field.top() + px(4.0)),
                    window,
                    cx,
                );
                assert_eq!(index, Some(0));
            });
        });
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.replace_and_mark_text_in_range(None, "ă", Some(1..1), window, cx);
                assert_eq!(app.marked_text_range(window, cx), Some(0..1));
                app.unmark_text(window, cx);
                assert_eq!(app.marked_text_range(window, cx), None);
                app.replace_and_mark_text_in_range(None, "â", None, window, cx);
                assert!(app.marked_text_range(window, cx).is_some());
                app.replace_text_in_range(None, "î", window, cx);
                assert_eq!(
                    app.marked_text_range(window, cx),
                    None,
                    "commit clears composition"
                );
            });
        });
    }

    #[gpui::test]
    async fn recording_metadata_can_be_renamed_from_history(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.storage = Some(Storage::in_memory().unwrap());
        });
        app.update(cx, |app, _| {
            let id = app
                .storage
                .as_mut()
                .unwrap()
                .start_session("Original", 1, 1000)
                .unwrap();
            assert_eq!(id, 1);
            app.sessions = app.storage.as_ref().unwrap().sessions().unwrap();
        });
        click(cx, "nav-HIS");
        click(cx, "name-1");
        for _ in 0.."Original".len() {
            cx.simulate_keystrokes("backspace");
        }
        cx.simulate_input("Renamed");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            app.read_with(cx, |app, _| app.sessions[0].label.clone()),
            "Renamed"
        );
        assert_eq!(
            app.read_with(cx, |app, _| {
                app.storage.as_ref().unwrap().sessions().unwrap()[0]
                    .label
                    .clone()
            }),
            "Renamed"
        );
    }

    #[gpui::test]
    async fn deleting_a_recording_exports_first_when_a_destination_is_set(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("db.sqlite3");
        let exports = dir.path().join("exports");
        let mut storage = Storage::open(&database).unwrap();
        let id = storage.start_session("To delete", 1, 1000).unwrap();
        storage
            .insert_samples(
                id,
                &[hardwarescope::storage::SampleRow {
                    metric_id: "cpu".to_string(),
                    timestamp_ms: 1,
                    value: Some(1.0),
                }],
            )
            .unwrap();
        storage
            .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2)
            .unwrap();
        let sessions = storage.sessions().unwrap();
        let settings = Settings {
            language: Language::English,
            export_directory: Some(exports.clone()),
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.database_path = database;
            app.storage = Some(storage);
            app.sessions = sessions;
            app.profile_owned = true;
        });
        click(cx, "nav-HIS");
        click(cx, "del-1");
        click(cx, "del-1");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while app.read_with(cx, |app, _| app.pending_message.is_some()) {
            app.update(cx, |app, cx| {
                app.poll(cx);
            });
            assert!(
                std::time::Instant::now() < deadline,
                "export-before-delete did not finish"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            app.read_with(cx, |app, _| app.sessions.is_empty()),
            "recording must be deleted after a successful export"
        );
        assert_eq!(std::fs::read_dir(&exports).unwrap().count(), 1);
    }

    fn wait_for_background(app: &gpui::Entity<HardwareScopeApp>, cx: &mut gpui::VisualTestContext) {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while app.read_with(cx, |app, _| app.pending_message.is_some()) {
            app.update(cx, |app, cx| {
                app.poll(cx);
            });
            assert!(
                std::time::Instant::now() < deadline,
                "background work did not finish"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[gpui::test]
    async fn profile_backup_and_restore_run_from_the_settings_ui(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        Settings::default()
            .save_to(&profile.join("settings.json"))
            .unwrap();
        let destination = tempfile::tempdir().unwrap();
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.profile_path = profile;
        });
        click(cx, "nav-SET");

        click(cx, "action-Create backup");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![destination.path().to_path_buf()]));
        cx.run_until_parked();
        wait_for_background(&app, cx);
        let backup = std::fs::read_dir(destination.path())
            .unwrap()
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("hardwarescope-backup-")
            })
            .expect("backup directory")
            .path();
        assert!(backup.join("manifest.json").is_file());
        assert!(backup.join("settings.json").is_file());

        click(cx, "action-Restore backup");
        cx.simulate_path_prompt_response(|_| Some(vec![backup]));
        cx.run_until_parked();
        wait_for_background(&app, cx);
        let restored = std::fs::read_dir(destination.path())
            .unwrap()
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("hardwarescope-restored-")
            })
            .expect("restored directory")
            .path();
        assert!(restored.join("settings.json").is_file());
    }

    #[gpui::test]
    async fn graphical_restart_restores_persisted_state(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let settings_path = profile.join("settings.json");
        let database = profile.join("hardwarescope.sqlite3");

        {
            let settings = Settings {
                language: Language::English,
                ..Settings::default()
            };
            let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
            app.update(cx, |app, _| {
                app.profile_owned = true;
                app.settings_path = settings_path.clone();
                app.database_path = database.clone();
                app.profile_path = profile.clone();
                app.storage = Some(Storage::open(&database).unwrap());
            });

            // Preferences and a workspace.
            click(cx, "chip-DARK");
            click(cx, "chip-DARK");
            click(cx, "ws-new");
            // User-defined alert.
            click(cx, "nav-SET");
            click(cx, "action-Add alert");
            // Benchmark suite.
            click(cx, "nav-BEN");
            click(cx, "action-Save suite");
            // Hardware snapshot.
            click(cx, "nav-OS");
            click(cx, "action-Save snapshot");
            // A real persisted recording session (written through the same
            // storage layer the recording engine uses).
            app.update(cx, |app, _| {
                let storage = app.storage.as_mut().unwrap();
                let id = storage
                    .start_session_with_metadata("Restart recording", "description", 1_000, 1_000)
                    .unwrap();
                storage
                    .insert_samples(
                        id,
                        &[hardwarescope::storage::SampleRow {
                            metric_id: "cpu.usage".to_string(),
                            timestamp_ms: 1_000,
                            value: Some(1.0),
                        }],
                    )
                    .unwrap();
                storage
                    .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2_000)
                    .unwrap();
            });
            // Language last so earlier selectors stay English.
            click(cx, "compact-LNG");
        }

        // Independent reopen from the persisted profile.
        let restored = Settings::load_from(&settings_path);
        assert_eq!(restored.theme, ThemePreference::Light);
        assert_eq!(restored.language, Language::Romanian);
        assert!(
            restored.workspaces.len() >= 7,
            "created workspace persisted"
        );
        assert_eq!(restored.alerts.len(), 1);
        assert!(
            restored.benchmark_suites.len() >= 4,
            "saved suite persisted"
        );

        let storage = Storage::open_read_only(&database).unwrap();
        assert!(
            !storage.sessions().unwrap().is_empty(),
            "recording persisted"
        );
        assert!(
            !storage.snapshots().unwrap().is_empty(),
            "snapshot persisted"
        );

        let (app2, _cx2) = cx.add_window_view(|_, cx| {
            let mut app = test_app(restored.clone(), Snapshot::default(), cx);
            app.storage = Some(Storage::open_read_only(&database).unwrap());
            app.sessions = app.storage.as_ref().unwrap().sessions().unwrap();
            app.saved_snapshots = app.storage.as_ref().unwrap().snapshots().unwrap();
            app
        });
        assert!(app2.read_with(_cx2, |app, _| app.settings.theme == ThemePreference::Light));
        assert!(app2.read_with(_cx2, |app, _| app.settings.language == Language::Romanian));
        assert!(app2.read_with(_cx2, |app, _| !app.sessions.is_empty()));
        assert!(app2.read_with(_cx2, |app, _| !app.saved_snapshots.is_empty()));
    }

    #[gpui::test]
    async fn secondary_instance_does_not_persist_settings(cx: &mut TestAppContext) {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        let path = app.read_with(cx, |app, _| app.settings_path.clone());
        let _ = std::fs::remove_file(&path);
        click(cx, "chip-DARK");
        assert!(!path.exists(), "secondary instance must not write settings");
        assert!(
            app.read_with(cx, |app, _| !app.status_message.is_empty()),
            "the refused write must be reported"
        );
    }
}
