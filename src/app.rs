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
use hardwarescope::assistant::{
    AssistantContext, AssistantQuestion, GroundedAnswer, GroundedDraft, LocalCommandAdapter,
    LocalInferenceAdapter, LocalInferenceRequest, answer as assistant_answer,
};
use hardwarescope::benchmark::{
    BenchmarkConfig, BenchmarkEnvironment, BenchmarkLimits, BenchmarkResult,
    BenchmarkTelemetryLink, Workload, run_benchmark,
};
use hardwarescope::config::{
    Language, Settings, ThemePreference, database_path, profile_lock_path, settings_path,
};
use hardwarescope::diagnostics::{DiagnosticEngine, DiagnosticInput};
use hardwarescope::evidence::{
    BundlePrivacy, DiagnosticEvidence, EvidenceBundle, EvidencePayload, EvidencePoint,
    EvidenceSeries, InventoryEvidence,
};
use hardwarescope::export;
use hardwarescope::history::{MetricHistory, Stats};
use hardwarescope::i18n::t;
use hardwarescope::incident::ResolutionStatus;
use hardwarescope::inventory::collect_inventory;
use hardwarescope::metrics::flatten_snapshot;
use hardwarescope::model::devices::SmartData;
use hardwarescope::model::snapshot::{Inventory, Snapshot};
use hardwarescope::model::unix_millis;
use hardwarescope::platform::linux::gpu::GpuPollingPolicy;
use hardwarescope::profile_lock::ProfileLock;
use hardwarescope::replay::{ReplaySession, ReplaySource};
use hardwarescope::report::{ReportData, ReportFormat, ReportOptions, ReportScope};
use hardwarescope::sampling::SamplingEngine;
use hardwarescope::storage::{
    RecordingSession, RecordingState, RecordingStatus, SessionRow, Storage,
};
use hardwarescope::tray::TrayAction;
use hardwarescope::ui_state::{Page, ViewState};

use crate::ui::components::*;
use crate::ui::theme::Theme;

pub(crate) mod battery;
pub(crate) mod comparison;
pub(crate) mod energy;
pub(crate) mod firmware;
pub(crate) mod fleet;
pub(crate) mod profiles;
pub(crate) mod query;
mod shell;
pub(crate) mod trends;

use battery::BatteryUi;
use comparison::ComparisonUi;
use energy::EnergyUi;
use firmware::FirmwareUi;
use fleet::FleetUi;
use profiles::ProfilesUi;
use shell::state_key;
use trends::TrendsUi;

/// Metrics retained in live history; the per-metric ring is bounded anyway.
const MAX_TRACKED_METRICS: usize = 512;
/// Result of the background job that `HardwareScopeApp::pending_job` waits for.
pub(crate) enum JobOutcome {
    /// A recording export finished; it may be followed by a requested delete.
    Exported(String),
    /// GPU transfer measurements, without a prefix.
    #[cfg(feature = "gpu-compute")]
    GpuTransfer(String),
    Done(String),
    Failed(String),
}

impl JobOutcome {
    fn failed(language: Language, key: &'static str, error: impl std::fmt::Display) -> Self {
        Self::Failed(format!("{} {error}", t(language, key)))
    }
}

/// Alert events kept for display; the oldest are dropped first.
const MAX_ALERT_EVENTS: usize = 500;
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
    /// Additional compared recordings (bounded), with their own series.
    pub extra: Vec<(
        i64,
        Vec<hardwarescope::history::SeriesPoint>,
        hardwarescope::storage::MetricSummary,
    )>,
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
    Vec<(
        i64,
        Vec<hardwarescope::history::SeriesPoint>,
        hardwarescope::storage::MetricSummary,
    )>,
);

/// Deferred history request: session, optional B recording, extra ids, metric.
type DeferredHistoryQuery = (i64, Option<i64>, Vec<i64>, Option<String>);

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
    /// Additional compared recordings (bounded to three total comparisons).
    pub extra_compare_ids: Vec<i64>,
    pub extra: Vec<(
        i64,
        Vec<hardwarescope::history::SeriesPoint>,
        hardwarescope::storage::MetricSummary,
    )>,
    /// The compared recording has no data for the selected metric.
    pub compare_incompatible: bool,
    /// Visible chart interval (zoom/pan), used for exact range statistics.
    pub visible_range: Option<(u64, u64)>,
    pub loading: bool,
    pub error: Option<String>,
    generation: u64,
    deferred: Option<DeferredHistoryQuery>,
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
        self.extra = result.extra;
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
    OpenRecordingConfiguration,
    OpenBenchmarkConfiguration,
    ResetSensorStatistics,
}

#[derive(Debug, Clone)]
pub(crate) struct PaletteCommand {
    pub label: String,
    pub action: PaletteAction,
}

/// Window operation requested by a tray action. Kept separate from GPUI so
/// the dispatch can be asserted without a platform window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowCommand {
    Activate,
    Minimize,
    Quit,
    None,
}

pub(crate) fn window_command(effect: hardwarescope::tray::TrayEffect) -> WindowCommand {
    use hardwarescope::tray::TrayEffect;
    match effect {
        TrayEffect::Activate => WindowCommand::Activate,
        TrayEffect::Minimize => WindowCommand::Minimize,
        TrayEffect::Quit => WindowCommand::Quit,
        TrayEffect::SetPaused(_) | TrayEffect::None => WindowCommand::None,
    }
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
    pub warm_up: bool,
    pub repeats: u32,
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
    pub environment: BenchmarkEnvironment,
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
            warm_up: false,
            repeats: 1,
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
            environment: BenchmarkEnvironment::default(),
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

pub(crate) struct InvestigationUi {
    pub incident_focus: FocusHandle,
    pub selected_incident: Option<String>,
    pub selected_evidence: Option<String>,
    pub status_filter: Option<hardwarescope::incident::ResolutionStatus>,
    pub replay: Option<hardwarescope::replay::ReplaySession>,
    pub replay_playing: bool,
    pub correlations: Vec<hardwarescope::investigation::HistoricalCorrelation>,
    pub assistant_question: AssistantQuestion,
    pub assistant_answer: Option<GroundedAnswer>,
    pub local_running: bool,
    pub local_pending: Option<Receiver<Result<GroundedDraft, String>>>,
    pub local_handle: Option<JoinHandle<()>>,
    pub local_cancel: Arc<AtomicBool>,
    pub local_result: Option<Result<GroundedDraft, String>>,
    pub benchmark_window: Option<BenchmarkWindowView>,
    pub benchmark_pending: Option<(i64, u64, u64, String)>,
    /// Recorded power and temperature around the selected incident.
    pub context: query::Query<Vec<hardwarescope::incident_context::ContextRow>>,
    pub context_rows: Vec<hardwarescope::incident_context::ContextRow>,
    pub firmware_context: Vec<hardwarescope::firmware::FirmwareObservation>,
    pub firmware_imports: Vec<hardwarescope::firmware::ImportedFirmwareDocument>,
    pub firmware_discrepancies: Vec<hardwarescope::firmware::DiscrepancyRow>,
    pub firmware_message: Option<String>,
    pub hypotheses: Vec<hardwarescope::hypothesis::Hypothesis>,
    pub hypothesis_message: Option<String>,
    pub message: Option<String>,
}

impl InvestigationUi {
    fn new(incident_focus: FocusHandle) -> Self {
        Self {
            incident_focus,
            selected_incident: None,
            selected_evidence: None,
            status_filter: None,
            replay: None,
            replay_playing: false,
            correlations: Vec::new(),
            assistant_question: AssistantQuestion::Summarize,
            assistant_answer: None,
            local_running: false,
            local_pending: None,
            local_handle: None,
            local_cancel: Arc::new(AtomicBool::new(false)),
            local_result: None,
            benchmark_window: None,
            benchmark_pending: None,
            context: query::Query::default(),
            context_rows: Vec::new(),
            firmware_context: Vec::new(),
            firmware_imports: Vec::new(),
            firmware_discrepancies: Vec::new(),
            firmware_message: None,
            hypotheses: Vec::new(),
            hypothesis_message: None,
            message: None,
        }
    }

    /// Advance automatic playback by one ticker interval.
    fn advance_replay(&mut self, elapsed_ms: u64) -> bool {
        if !self.replay_playing {
            return false;
        }
        let Some(replay) = &mut self.replay else {
            self.replay_playing = false;
            return true;
        };
        replay.advance(elapsed_ms);
        if replay.position() + 1 >= replay.frames().len() {
            self.replay_playing = false;
        }
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BenchmarkWindowView {
    pub label: String,
    pub metric: String,
    pub during: hardwarescope::analytics::TimeSelection,
    pub comparison: hardwarescope::perf::WindowComparison,
    pub series: Vec<hardwarescope::history::SeriesPoint>,
}

pub(crate) struct HealthUi {
    pub profiles: Vec<hardwarescope::storage::SavedHealthProfile>,
    pub before: Option<i64>,
    pub after: Option<i64>,
    pub comparison: Option<hardwarescope::health::HealthProfileDelta>,
    pub message: Option<String>,
}

impl HealthUi {
    fn new() -> Self {
        Self {
            profiles: Vec::new(),
            before: None,
            after: None,
            comparison: None,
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
    pub(crate) anomaly_monitor: hardwarescope::anomaly::AnomalyMonitor,
    pub(crate) context_tracker: hardwarescope::baseline::ContextTracker,
    pub(crate) incident_store: hardwarescope::incident::IncidentStore,
    pub(crate) investigation: InvestigationUi,
    pub(crate) topology: hardwarescope::topology::HardwareTopology,
    topology_at_ms: u64,
    /// Metadata-only history of stored configuration snapshots.
    pub(crate) topology_history: Vec<hardwarescope::storage::ConfigurationSnapshotRow>,
    pub(crate) health_profile: Option<hardwarescope::health::HealthProfile>,
    pub(crate) health_ui: HealthUi,
    pub(crate) timeline: hardwarescope::analytics::Timeline,
    active_correlations: std::collections::HashSet<&'static str>,
    pub(crate) process_history: hardwarescope::process_history::ProcessHistoryStore,
    pub(crate) selected_process: Option<hardwarescope::model::snapshot::ProcessSample>,
    pub(crate) cgroup_info: Option<hardwarescope::platform::linux::cgroup::CgroupInfo>,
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
    pub(crate) shutdown_errors: Vec<String>,
    pub(crate) soak_max_update_ms: f64,
    pub(crate) soak_max_overshoot_ms: f64,
    tray_started: bool,
    tray_receiver: Option<Receiver<TrayAction>>,
    pub(crate) suite_queue: std::collections::VecDeque<hardwarescope::bench_suite::BenchmarkStep>,
    pub(crate) smart: HashMap<String, SmartData>,
    smart_pending: Option<SmartQuery>,
    smart_cancel: Arc<AtomicBool>,
    inventory_pending: Option<Receiver<Inventory>>,
    inventory_handle: Option<JoinHandle<()>>,
    pub(crate) hotplug: Option<hardwarescope::platform::linux::hotplug::HotplugMonitor>,
    history_cancel: Arc<AtomicBool>,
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
    pub(crate) fleet: FleetUi,
    pub(crate) firmware: FirmwareUi,
    pub(crate) profiles: ProfilesUi,
    pub(crate) comparison: ComparisonUi,
    pub(crate) energy: EnergyUi,
    pub(crate) battery: BatteryUi,
    pub(crate) trends: TrendsUi,
    pub(crate) theme: Theme,
    pub(crate) system_prefers_dark: bool,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) status_message: String,
    pub(crate) pending_job: Option<Receiver<JobOutcome>>,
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
        let mut theme = Theme::resolved(
            settings.theme.resolve(system_prefers_dark),
            settings.language,
        );
        theme.ui_font = ui_font.clone();
        theme.mono_font = mono_font.clone();

        let engine = SamplingEngine::start(settings.sampling_config(), settings.gpu_policy);
        // Exactly one process owns a profile. Only the owner performs startup
        // recovery or recording; other instances open the database read-only.
        let profile_lock = ProfileLock::acquire(&profile_lock_path()).ok().flatten();
        let profile_owned = profile_lock.is_some();
        let opened = if profile_owned {
            Storage::open(&database_path())
        } else {
            Storage::open_read_only(&database_path())
        };
        let mut storage_error = None;
        let mut storage = match opened {
            Ok(storage) => Some(storage),
            Err(error) => {
                tracing::error!(%error, "local storage is unavailable");
                storage_error = Some(error.to_string());
                None
            }
        };
        if profile_owned
            && let Some(storage) = &mut storage
            && let Err(error) = storage.recover_interrupted_sessions()
        {
            tracing::warn!(%error, "interrupted recordings were not recovered");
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
        let status_message = match storage_error {
            _ if !profile_owned => t(settings.language, "history.profile_busy").to_string(),
            Some(error) => format!("{} {error}", t(settings.language, "history.unavailable")),
            None => String::new(),
        };
        let topology = hardwarescope::topology::build(&inventory, &Snapshot::default());
        let mut fleet = FleetUi::new(settings.fleet_database_path.clone());
        fleet.configure_management(
            settings.fleet_management_address.clone(),
            settings.fleet_management_server_name.clone(),
            settings.fleet_management_ca_certificate.clone(),
            settings.fleet_management_token_file.clone(),
        );
        fleet.configure_authorization(
            settings.fleet_grant_file.clone(),
            settings.fleet_owner_public_key.clone(),
        );
        let firmware = FirmwareUi::default();
        let profiles = ProfilesUi::default();
        let comparison = ComparisonUi::default();
        let energy = EnergyUi::default();
        let battery = BatteryUi::default();
        let trends = TrendsUi::default();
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
            anomaly_monitor: hardwarescope::anomaly::AnomalyMonitor::new(MAX_TRACKED_METRICS),
            context_tracker: hardwarescope::baseline::ContextTracker::new(),
            incident_store: hardwarescope::incident::IncidentStore::new(200),
            investigation: InvestigationUi::new(cx.focus_handle()),
            topology,
            topology_at_ms: 0,
            topology_history: Vec::new(),
            health_profile: None,
            health_ui: HealthUi::new(),
            timeline: hardwarescope::analytics::Timeline::new(500),
            active_correlations: std::collections::HashSet::new(),
            process_history: Default::default(),
            selected_process: None,
            cgroup_info: None,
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
            shutdown_errors: Vec::new(),
            soak_max_update_ms: 0.0,
            soak_max_overshoot_ms: 0.0,
            tray_started: false,
            tray_receiver: None,
            smart: HashMap::new(),
            smart_pending: None,
            smart_cancel: Arc::new(AtomicBool::new(false)),
            inventory_pending: None,
            hotplug: hardwarescope::platform::linux::hotplug::HotplugMonitor::start(
                &[PathBuf::from("/run/udev/data")],
                Duration::from_millis(500),
            )
            .ok(),
            inventory_handle: None,
            history_cancel: Arc::new(AtomicBool::new(false)),
            last_inventory_refresh: std::time::Instant::now(),
            settings_path: settings_path(),
            analysis: RecordingAnalysis::default(),
            retention_preview: None,
            retention_armed: false,
            history_pending: None,
            database_path: database_path(),
            profile_path: hardwarescope::config::profile_dir(),
            report: ReportUi::new(),
            fleet,
            firmware,
            profiles,
            comparison,
            energy,
            battery,
            trends,
            theme,
            system_prefers_dark,
            focus_handle: cx.focus_handle(),
            status_message,
            pending_job: None,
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
        app.anomaly_monitor
            .set_threshold_scale(app.settings.anomaly_sensitivity.threshold_scale());
        // Diagnostic/developer switch for runtime tray verification. Ordinary
        // users enable the tray from Settings.
        if std::env::var("HARDWARESCOPE_ENABLE_TRAY").as_deref() == Ok("1") {
            app.enable_tray();
        }
        app.restore_incidents();
        app.reload_health_profiles();
        app.spawn_ticker(cx);
        if let Ok(seconds) = std::env::var("HARDWARESCOPE_SOAK_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or(())
            && (30..=3600).contains(&seconds)
        {
            app.start_soak(seconds, cx);
        }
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
        // Event-driven discovery: udev database changes are debounced by the
        // monitor; a single inventory refresh is shared with the periodic path.
        let hotplug_batch = self
            .hotplug
            .as_mut()
            .and_then(|monitor| monitor.try_latest());
        if let Some(batch) = hotplug_batch {
            tracing::debug!(entries = batch.len(), "hotplug change batch");
            self.ingest_incident_event(
                hardwarescope::incident::IncidentEvent::new(
                    unix_millis(),
                    hardwarescope::incident::EventCategory::Hotplug,
                    hardwarescope::incident::IncidentSeverity::Info,
                    "investigation.event.hotplug",
                    hardwarescope::incident::Provenance::live("udev"),
                )
                .with_summary(format!("{} udev entries", batch.len())),
            );
            if self.inventory_pending.is_none() {
                self.refresh_inventory();
            }
            changed = true;
        }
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
            result.environment = self.benchmark.environment.clone();
            let telemetry_end_ms = unix_millis();
            if self.benchmark.telemetry_session.is_some() {
                let marker = if result.cancelled {
                    "cancelled"
                } else if result.error.is_some() {
                    "failed"
                } else {
                    "completed"
                };
                if let Some(session) = &self.recording {
                    session.feed().submit_marker(marker, telemetry_end_ms);
                }
            }
            if let Some(id) = self.benchmark.telemetry_session.take() {
                result.telemetry = Some(BenchmarkTelemetryLink {
                    session_id: id,
                    start_ms: result.run_started_at_ms.max(result.started_at_ms),
                    end_ms: telemetry_end_ms,
                    warmup_end_ms: None,
                });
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
                if let Ok(result_json) = serde_json::to_string(&result)
                    && let Ok(benchmark_id) = storage.save_benchmark(
                        result.started_at_ms,
                        result.workload.as_str(),
                        &parameters,
                        &result_json,
                    )
                    && let Some(link) = &result.telemetry
                {
                    let _ = storage.save_benchmark_telemetry(benchmark_id, link);
                }
            }
            self.timeline.push(hardwarescope::analytics::TimelineEvent {
                at_ms: hardwarescope::model::unix_millis(),
                kind: hardwarescope::analytics::EventKind::Benchmark,
                text: format!(
                    "{} {} {}",
                    self.tr("timeline.benchmark"),
                    result.workload.as_str(),
                    self.tr(if result.cancelled {
                        "timeline.benchmark.cancelled"
                    } else if result.error.is_some() {
                        "timeline.benchmark.failed"
                    } else {
                        "timeline.benchmark.completed"
                    })
                ),
                metric: result.adapter.clone(),
            });
            let mut benchmark_event = hardwarescope::incident::IncidentEvent::new(
                result.started_at_ms,
                hardwarescope::incident::EventCategory::Benchmark,
                hardwarescope::incident::IncidentSeverity::Info,
                "investigation.event.benchmark",
                hardwarescope::incident::Provenance::live("benchmark"),
            )
            .with_component("benchmark")
            .with_summary(format!(
                "{} · {} threads · {} ms",
                result.workload.as_str(),
                result.threads,
                result.duration_ms
            ))
            .with_evidence(
                hardwarescope::incident::Evidence::new(
                    hardwarescope::incident::EvidenceClass::MeasuredObservation,
                    result.started_at_ms,
                    "benchmark",
                    format!(
                        "throughput {:?} {}",
                        result
                            .throughput_ops_per_sec
                            .or(result.throughput_bytes_per_sec),
                        result.operation_unit
                    ),
                )
                .with_metric(result.workload.as_str()),
            );
            if let Some(link) = &result.telemetry {
                benchmark_event = benchmark_event.with_evidence(
                    hardwarescope::incident::Evidence::new(
                        hardwarescope::incident::EvidenceClass::MeasuredObservation,
                        link.start_ms,
                        "benchmark",
                        format!(
                            "telemetry recording #{} from {} to {}",
                            link.session_id, link.start_ms, link.end_ms
                        ),
                    )
                    .with_metric("benchmark.telemetry.session")
                    .with_value(Some(link.session_id as f64), None),
                );
            }
            self.ingest_incident_event(benchmark_event);
            self.benchmark.results.insert(0, result);
            if self.suite_running {
                self.start_next_suite_step();
            }
            changed = true;
        } else if disconnected {
            self.benchmark.running = false;
            self.benchmark.receiver = None;
            self.benchmark.error = Some(self.tr("benchmarks.worker_lost").to_string());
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
                    let network_changes = hardwarescope::network_state::diff_network_interfaces(
                        &self.inventory.network,
                        &inventory.network,
                    );
                    let usb_changes = hardwarescope::usb_state::diff_usb_devices(
                        &self.inventory.usb_devices,
                        &inventory.usb_devices,
                    );
                    let filesystem_changes =
                        hardwarescope::filesystem_state::diff_filesystem_inventory(
                            &self.inventory.disks,
                            &inventory.disks,
                        );
                    let pcie_changes = hardwarescope::pcie_link::diff_pcie_links(
                        &self.inventory.pci_devices,
                        &inventory.pci_devices,
                    );
                    self.inventory = inventory;
                    self.topology = hardwarescope::topology::build(&self.inventory, &self.snapshot);
                    self.topology_at_ms = self.snapshot.sampled_at_ms;
                    self.status_message = self.tr("system.inventory_refreshed").to_string();
                    for change in network_changes {
                        let at_ms = unix_millis();
                        self.timeline.push(hardwarescope::analytics::TimelineEvent {
                            at_ms,
                            kind: hardwarescope::analytics::EventKind::Network,
                            text: change.summary(),
                            metric: Some(format!(
                                "network.{}.{}",
                                change.interface,
                                change.kind.slug()
                            )),
                        });
                        self.ingest_incident_event(change.to_incident_event(at_ms));
                    }
                    for change in usb_changes {
                        let at_ms = unix_millis();
                        self.timeline.push(hardwarescope::analytics::TimelineEvent {
                            at_ms,
                            kind: hardwarescope::analytics::EventKind::Usb,
                            text: change.summary(),
                            metric: Some(format!("usb.{}.{}", change.topology, change.kind.slug())),
                        });
                        self.ingest_incident_event(change.to_incident_event(at_ms));
                    }
                    for change in filesystem_changes {
                        let at_ms = unix_millis();
                        self.timeline.push(hardwarescope::analytics::TimelineEvent {
                            at_ms,
                            kind: hardwarescope::analytics::EventKind::Storage,
                            text: change.summary(),
                            metric: Some(format!("filesystem.{}", change.kind.slug())),
                        });
                        self.ingest_incident_event(change.to_incident_event(at_ms));
                    }
                    for change in pcie_changes {
                        let at_ms = unix_millis();
                        self.timeline.push(hardwarescope::analytics::TimelineEvent {
                            at_ms,
                            kind: hardwarescope::analytics::EventKind::Pcie,
                            text: change.summary(),
                            metric: Some(format!("pcie.{}.{}", change.address, change.kind.slug())),
                        });
                        self.ingest_incident_event(change.to_incident_event(at_ms));
                    }
                }
                None => self.status_message = self.tr("system.inventory_lost").to_string(),
            }
            changed = true;
        }

        // Result of the background job (export, backup, aggregates, ...).
        let finished = match self.pending_job.as_ref().map(Receiver::try_recv) {
            Some(Ok(outcome)) => Some(outcome),
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                Some(JobOutcome::Failed(self.tr("history.job_lost").to_string()))
            }
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) | None => None,
        };
        if let Some(outcome) = finished {
            self.pending_job = None;
            self.export_progress = None;
            self.export_total = 0;
            self.export_cancel = None;
            if let Some(handle) = self.export_handle.take() {
                let _ = handle.join();
            }
            // Only the export started for this recording may delete it.
            let delete = self.delete_after_export.take();
            self.status_message = match outcome {
                JobOutcome::Exported(message) => match delete {
                    Some(id) if !self.delete_session(id) => {
                        format!("{message} · {}", self.status_message)
                    }
                    _ => message,
                },
                JobOutcome::Failed(message) if delete.is_some() => {
                    format!("{message} · {}", self.tr("history.recording_kept"))
                }
                #[cfg(feature = "gpu-compute")]
                JobOutcome::GpuTransfer(result) => {
                    let message = format!("{}: {result}", self.tr("gpu.transfer"));
                    self.gpu_transfer_result = Some(result);
                    message
                }
                JobOutcome::Done(message) | JobOutcome::Failed(message) => message,
            };
            self.reload_sessions();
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
            let effect = self.handle_tray_action(action);
            self.apply_tray_window_effect(effect, cx);
            changed = true;
        }

        // Background historical query: discard obsolete generations.
        let mut history_lost = false;
        let received = match self.history_pending.as_ref() {
            Some((receiver, _)) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    history_lost = true;
                    None
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if history_lost {
            if let Some((_, handle)) = self.history_pending.take() {
                let _ = handle.join();
            }
            self.analysis.loading = false;
            self.analysis.error = Some(self.tr("history.query_lost").to_string());
            changed = true;
        }
        if let Some(result) = received {
            if let Some((_, handle)) = self.history_pending.take() {
                let _ = handle.join();
            }
            let follow_up = self.analysis.accept(result);
            if let Some((session, metric)) = follow_up {
                let compare = self.analysis.compare_session_id;
                let extra = self.analysis.extra_compare_ids.clone();
                self.request_history_query(session, compare, extra, Some(metric));
            } else if let Some((session, compare, extra, metric)) = self.analysis.deferred.take() {
                self.spawn_history_query(session, compare, extra, metric);
            }
            self.finalize_benchmark_window();
            changed = true;
        }

        let mut local_result = None;
        if let Some(receiver) = &self.investigation.local_pending {
            match receiver.try_recv() {
                Ok(result) => local_result = Some(result),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    local_result = Some(Err(self.tr("investigation.local_lost").to_string()));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(result) = local_result {
            self.investigation.local_pending = None;
            self.investigation.local_running = false;
            if let Some(handle) = self.investigation.local_handle.take() {
                let _ = handle.join();
            }
            self.investigation.local_result = Some(result);
            changed = true;
        }

        if let Some(session) = &self.recording {
            let status = session.status();
            if status != self.recording_status {
                self.recording_status = status;
                changed = true;
            }
        }

        if self.investigation.advance_replay(400) {
            changed = true;
        }

        if self.view.page == Page::Fleet
            && self
                .fleet
                .investigation
                .as_ref()
                .is_some_and(|investigation| investigation.replay_playing)
        {
            self.fleet.replay_tick(400);
            changed = true;
        }

        if self.firmware.poll() {
            changed = true;
        }
        if self.profiles.poll() {
            changed = true;
        }
        if self.trends.poll() {
            changed = true;
        }
        if self.comparison.poll() {
            changed = true;
        }
        if self.energy.poll() {
            changed = true;
        }
        if self.poll_incident_context() {
            changed = true;
        }
        if self.battery.poll() {
            changed = true;
        }
        if self.fleet.poll_management() {
            changed = true;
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

    pub(crate) fn select_incident(&mut self, incident_id: &str) {
        self.investigation.selected_incident = Some(incident_id.to_string());
        self.investigation.selected_evidence = None;
        self.investigation.replay = None;
        self.investigation.replay_playing = false;
        self.investigation.correlations.clear();
        self.investigation.assistant_answer = None;
        self.investigation.local_result = None;
        self.refresh_firmware_context();
        self.request_incident_context();
    }

    /// Read the recorded power and temperature around the selected incident on
    /// a worker thread.
    fn request_incident_context(&mut self) {
        use hardwarescope::incident_context::{ContextWindow, load_rows};

        self.investigation.context.cancel();
        self.investigation.context_rows.clear();
        let Some(incident) = self
            .investigation
            .selected_incident
            .as_ref()
            .and_then(|id| self.incident_store.get(id))
        else {
            return;
        };
        if self.storage.is_none() {
            return;
        }
        let window = ContextWindow::of(incident);
        self.investigation
            .context
            .request(self.database_path.clone(), move |path, _| {
                Storage::open_read_only(path)
                    .and_then(|storage| load_rows(&storage, window))
                    .map_err(|error| error.to_string())
            });
    }

    /// Take a finished context query. Returns true when the UI changed.
    fn poll_incident_context(&mut self) -> bool {
        match self.investigation.context.poll(Vec::is_empty) {
            query::Polled::Unchanged => return false,
            query::Polled::Failed => {}
            query::Polled::Loaded(rows) => self.investigation.context_rows = rows,
        }
        true
    }

    /// Load firmware observations and imported metadata that overlap the
    /// selected incident, keeping source/domain labels intact.
    fn refresh_firmware_context(&mut self) {
        self.investigation.firmware_context.clear();
        self.investigation.firmware_imports.clear();
        self.investigation.firmware_discrepancies.clear();
        self.investigation.firmware_message = None;
        let Some(id) = self.investigation.selected_incident.clone() else {
            return;
        };
        let Some((start, end)) = self.incident_store.get(&id).map(|incident| {
            (
                incident.started_at_ms,
                incident.updated_at_ms.max(incident.started_at_ms),
            )
        }) else {
            self.investigation.firmware_message =
                Some(self.tr("investigation.firmware_no_incident").into());
            return;
        };
        let Some(storage) = self.storage.as_ref() else {
            self.investigation.firmware_message =
                Some(self.tr("investigation.firmware_no_history").into());
            return;
        };
        // One hour of margin on each side keeps nearby firmware observations
        // useful without silently treating them as part of the incident.
        let window_start = start.saturating_sub(3_600_000);
        let window_end = end.saturating_add(3_600_000);
        let observations: Vec<_> = storage
            .firmware_observations(None, 2_000)
            .unwrap_or_default()
            .into_iter()
            .filter(|observation| {
                observation.collected_at_ms >= window_start
                    && observation.collected_at_ms <= window_end
            })
            .take(50)
            .collect();
        let imports: Vec<_> = storage
            .firmware_imports(2_000)
            .unwrap_or_default()
            .into_iter()
            .filter(|document| {
                document.imported_at_ms >= window_start && document.imported_at_ms <= window_end
            })
            .take(50)
            .collect();
        let mut platforms = std::collections::BTreeSet::new();
        for observation in &observations {
            platforms.insert(observation.platform_identity.clone());
        }
        for document in &imports {
            platforms.insert(document.platform_identity.clone());
        }
        let mut discrepancies = Vec::new();
        for platform in platforms.into_iter().take(8) {
            discrepancies.extend(
                storage
                    .firmware_discrepancies(&platform)
                    .unwrap_or_default(),
            );
        }
        let hypotheses = storage.hypotheses(Some(&id), 50).unwrap_or_default();
        self.investigation.firmware_context = observations;
        self.investigation.firmware_imports = imports;
        self.investigation.firmware_discrepancies = discrepancies;
        self.investigation.hypotheses = hypotheses;
    }

    /// Create an open hypothesis from the firmware context currently loaded for
    /// the selected incident. Links are contextual; no causation is claimed.
    pub(crate) fn create_hypothesis_from_firmware_context(&mut self) {
        let Some(incident_id) = self.investigation.selected_incident.clone() else {
            self.investigation.hypothesis_message =
                Some(self.tr("investigation.select_first").into());
            return;
        };
        let observations = self.investigation.firmware_context.clone();
        let imports = self.investigation.firmware_imports.clone();
        if observations.is_empty() && imports.is_empty() {
            self.investigation.hypothesis_message =
                Some(self.tr("investigation.no_firmware_context").into());
            return;
        }
        let now = hardwarescope::model::unix_millis();
        let random = hardwarescope::fleet::crypto::random_bytes(6)
            .map(|bytes| hardwarescope::fleet::crypto::hex_encode(&bytes))
            .unwrap_or_else(|_| "000000000000".into());
        let hypothesis = hardwarescope::hypothesis::Hypothesis::from_firmware_context(
            &format!("hyp_{now}_{random}"),
            &incident_id,
            "analyst",
            now,
            &observations,
            &imports,
        );
        let save = match self.storage.as_mut() {
            Some(storage) => storage
                .save_hypothesis(&hypothesis)
                .map_err(|error| error.to_string()),
            None => Err(self.tr("history.storage_missing").to_string()),
        };
        match save {
            Ok(()) => {
                self.investigation.hypothesis_message = Some(format!(
                    "{} {}.",
                    self.tr("investigation.hypothesis_created"),
                    hypothesis.id
                ));
                self.refresh_firmware_context();
            }
            Err(error) => self.investigation.hypothesis_message = Some(error),
        }
    }

    /// Firmware metadata overlapping an incident, for a metadata-only
    /// evidence bundle. Returns `None` when nothing relevant is stored.
    fn firmware_evidence_for_incident(
        &self,
        incident: &hardwarescope::incident::Incident,
    ) -> Option<hardwarescope::evidence::FirmwareEvidence> {
        let storage = self.storage.as_ref()?;
        let start = incident.started_at_ms.saturating_sub(3_600_000);
        let end = incident
            .updated_at_ms
            .max(incident.started_at_ms)
            .saturating_add(3_600_000);
        let observations: Vec<_> = storage
            .firmware_observations(None, 2_000)
            .unwrap_or_default()
            .into_iter()
            .filter(|observation| {
                observation.collected_at_ms >= start && observation.collected_at_ms <= end
            })
            .take(64)
            .collect();
        let imports: Vec<_> = storage
            .firmware_imports(2_000)
            .unwrap_or_default()
            .into_iter()
            .filter(|document| document.imported_at_ms >= start && document.imported_at_ms <= end)
            .take(64)
            .collect();
        if observations.is_empty() && imports.is_empty() {
            return None;
        }
        let mut platforms = std::collections::BTreeSet::new();
        for observation in &observations {
            platforms.insert(observation.platform_identity.clone());
        }
        for document in &imports {
            platforms.insert(document.platform_identity.clone());
        }
        let mut revisions = Vec::new();
        let mut discrepancies = Vec::new();
        for platform in platforms.iter().take(16) {
            revisions.extend(
                storage
                    .firmware_revisions(Some(platform))
                    .unwrap_or_default()
                    .into_iter()
                    .take(32),
            );
            discrepancies.extend(
                storage
                    .firmware_discrepancies(platform)
                    .unwrap_or_default()
                    .into_iter()
                    .take(64),
            );
        }
        Some(hardwarescope::evidence::FirmwareEvidence::new(
            &observations,
            &imports,
            revisions,
            discrepancies,
        ))
    }

    pub(crate) fn cycle_incident_filter(&mut self) {
        self.investigation.status_filter = match self.investigation.status_filter {
            None => Some(ResolutionStatus::Open),
            Some(ResolutionStatus::Open) => Some(ResolutionStatus::Acknowledged),
            Some(ResolutionStatus::Acknowledged) => Some(ResolutionStatus::Resolved),
            Some(ResolutionStatus::Resolved) | Some(ResolutionStatus::Unknown) => None,
        };
    }

    pub(crate) fn acknowledge_selected_incident(&mut self) {
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let at_ms = unix_millis();
        if self.incident_store.acknowledge(&id, at_ms) {
            self.store_incident_status(
                &id,
                ResolutionStatus::Acknowledged,
                at_ms,
                "investigation.acknowledged",
            );
        }
    }

    pub(crate) fn resolve_selected_incident(&mut self) {
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let at_ms = unix_millis();
        if self.incident_store.resolve(&id, at_ms) {
            self.store_incident_status(
                &id,
                ResolutionStatus::Resolved,
                at_ms,
                "investigation.resolved",
            );
        }
    }

    /// Save a status change and report `done` or the reason it was not saved.
    fn store_incident_status(
        &mut self,
        id: &str,
        status: ResolutionStatus,
        at_ms: u64,
        done: &'static str,
    ) {
        let saved = match &self.storage {
            Some(storage) => storage
                .update_incident_status(id, status, at_ms)
                .map(|_| ()),
            None => Ok(()),
        };
        self.status_message = match saved {
            Ok(()) => self.tr(done).to_string(),
            Err(error) => format!("{} {error}", self.tr("investigation.not_saved")),
        };
    }

    /// Save an incident from the background flow. The incident stays visible
    /// when this fails, and the next event of the incident saves it again.
    fn save_incident(&self, incident: &hardwarescope::incident::Incident) {
        if let Some(storage) = &self.storage
            && let Err(error) = storage.save_incident(incident)
        {
            tracing::warn!(incident = %incident.id, %error, "incident was not saved");
        }
    }

    /// Recompute correlations and evidence-linked diagnoses for the selected
    /// incident from live history. It is deterministic for a fixed history.
    pub(crate) fn investigate_selected_incident(&mut self) {
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let Some(incident) = self.incident_store.get(&id).cloned() else {
            return;
        };
        let mut metrics = std::collections::BTreeSet::new();
        for event in &incident.events {
            for evidence in &event.evidence {
                if let Some(metric) = &evidence.metric {
                    metrics.insert(metric.clone());
                }
            }
        }
        let series: Vec<EvidenceSeries> = metrics
            .iter()
            .filter_map(|metric| {
                self.histories.get(metric).map(|history| EvidenceSeries {
                    metric_id: metric.clone(),
                    label: metric.clone(),
                    unit: "value".to_string(),
                    aggregate_resolution_ms: None,
                    points: history
                        .points()
                        .map(|point| EvidencePoint {
                            at_ms: point.at_ms,
                            value: point.value,
                        })
                        .collect(),
                })
            })
            .collect();
        let anomalies: Vec<_> = self
            .anomaly_monitor
            .events()
            .iter()
            .filter(|anomaly| {
                metrics.contains(&anomaly.metric)
                    || anomaly.component.as_deref().is_some_and(|component| {
                        incident.components.iter().any(|item| item == component)
                    })
            })
            .cloned()
            .collect();
        let correlations = hardwarescope::investigation::correlate_series(
            &series,
            &hardwarescope::investigation::CorrelationConfig::default(),
        );
        let capabilities: Vec<_> = self
            .inventory
            .errors
            .iter()
            .map(|error| hardwarescope::evidence::CollectorCapability {
                collector: error.collector.clone(),
                state: hardwarescope::evidence::CapabilityState::TemporarilyUnavailable,
                detail: error.message.clone(),
            })
            .collect();
        let report = hardwarescope::investigation::investigate(
            &hardwarescope::investigation::InvestigationInput {
                incident: &incident,
                series: &series,
                anomalies: &anomalies,
                correlations: &correlations,
                capabilities: &capabilities,
            },
        );
        let diagnosis_count = report.diagnoses.len();
        self.investigation.correlations = report.correlations.clone();
        if let Some(incident) = self.incident_store.get_mut(&id) {
            for diagnosis in report.diagnoses {
                incident.add_diagnosis(diagnosis);
            }
        }
        if let Some(incident) = self.incident_store.get(&id) {
            self.save_incident(incident);
        }
        let message = format!(
            "{}: {} · {}: {}",
            self.tr("investigation.diagnoses"),
            diagnosis_count,
            self.tr("investigation.correlations"),
            correlations.len()
        );
        self.investigation.message = Some(message);
    }

    /// Ask the deterministic, evidence-grounded local assistant. No model
    /// runtime or network is involved.
    pub(crate) fn ask_investigation_assistant(&mut self, question: AssistantQuestion) {
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let Some(incident) = self.incident_store.get(&id).cloned() else {
            return;
        };
        let metrics: std::collections::HashSet<String> = incident
            .events
            .iter()
            .flat_map(|event| {
                event
                    .evidence
                    .iter()
                    .filter_map(|evidence| evidence.metric.clone())
            })
            .collect();
        let anomalies: Vec<_> = self
            .anomaly_monitor
            .events()
            .iter()
            .filter(|anomaly| metrics.contains(&anomaly.metric))
            .cloned()
            .collect();
        let diagnoses = incident.diagnoses.clone();
        let correlations = self.investigation.correlations.clone();
        let context = AssistantContext {
            incident: &incident,
            diagnoses: &diagnoses,
            anomalies: &anomalies,
            correlations: &correlations,
            limitations: &[],
            firmware: &self.investigation.firmware_context,
            firmware_imports: &self.investigation.firmware_imports,
            firmware_discrepancies: &self.investigation.firmware_discrepancies,
            hypotheses: &self.investigation.hypotheses,
        };
        self.investigation.assistant_question = question;
        self.investigation.assistant_answer = Some(assistant_answer(&context, question));
    }

    /// Choose the optional local inference executable. No model is downloaded.
    pub(crate) fn prompt_local_inference_command(&mut self, cx: &mut Context<Self>) {
        let prompt = SharedString::from(self.tr("assistant.configure").to_string());
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            app.settings.local_inference_command = Some(path);
                            app.persist();
                            app.status_message = app.tr("assistant.configured").to_string();
                        }
                    }
                    Ok(Ok(None)) => {
                        app.status_message = app.tr("destination.cancelled").to_string()
                    }
                    Ok(Err(error)) => {
                        app.status_message =
                            format!("{} {error}", app.tr("destination.picker_failed"))
                    }
                    Err(error) => {
                        app.status_message =
                            format!("{} {error}", app.tr("destination.picker_failed"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Run the optional user-supplied local inference executable in the
    /// background. Its output is validated against the same evidence seam.
    pub(crate) fn run_local_inference(&mut self) {
        let Some(command) = self.settings.local_inference_command.clone() else {
            self.status_message = self.tr("assistant.not_configured").to_string();
            return;
        };
        if self.investigation.local_running {
            return;
        }
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let Some(incident) = self.incident_store.get(&id).cloned() else {
            return;
        };
        let metrics: std::collections::HashSet<String> = incident
            .events
            .iter()
            .flat_map(|event| {
                event
                    .evidence
                    .iter()
                    .filter_map(|evidence| evidence.metric.clone())
            })
            .collect();
        let anomalies: Vec<_> = self
            .anomaly_monitor
            .events()
            .iter()
            .filter(|anomaly| metrics.contains(&anomaly.metric))
            .cloned()
            .collect();
        let diagnoses = incident.diagnoses.clone();
        let correlations = self.investigation.correlations.clone();
        let context = AssistantContext {
            incident: &incident,
            diagnoses: &diagnoses,
            anomalies: &anomalies,
            correlations: &correlations,
            limitations: &[],
            firmware: &self.investigation.firmware_context,
            firmware_imports: &self.investigation.firmware_imports,
            firmware_discrepancies: &self.investigation.firmware_discrepancies,
            hypotheses: &self.investigation.hypotheses,
        };
        let request =
            LocalInferenceRequest::from_context(&context, self.investigation.assistant_question);
        let cancel = Arc::new(AtomicBool::new(false));
        self.investigation.local_cancel = Arc::clone(&cancel);
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-local-inference".to_string())
            .spawn(move || {
                let result = match LocalCommandAdapter::new(command) {
                    Ok(mut adapter) => adapter
                        .infer(&request, &cancel)
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = sender.send(result);
            })
            .ok();
        self.investigation.local_pending = Some(receiver);
        self.investigation.local_handle = handle;
        self.investigation.local_running = true;
        self.investigation.local_result = None;
    }

    /// Build a deterministic replay from the selected incident's live metric
    /// histories. It never touches the sampler.
    pub(crate) fn start_incident_replay(&mut self) {
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let Some(incident) = self.incident_store.get(&id) else {
            return;
        };
        let mut metrics = std::collections::BTreeSet::new();
        for event in &incident.events {
            for evidence in &event.evidence {
                if let Some(metric) = &evidence.metric {
                    metrics.insert(metric.clone());
                }
            }
        }
        let series: Vec<EvidenceSeries> = metrics
            .into_iter()
            .filter_map(|metric| {
                self.histories.get(&metric).map(|history| EvidenceSeries {
                    metric_id: metric.clone(),
                    label: metric.clone(),
                    unit: "value".to_string(),
                    aggregate_resolution_ms: None,
                    points: history
                        .points()
                        .map(|point| EvidencePoint {
                            at_ms: point.at_ms,
                            value: point.value,
                        })
                        .collect(),
                })
            })
            .collect();
        if series.is_empty() {
            self.status_message = self.tr("investigation.replay.empty").to_string();
            return;
        }
        let source = ReplaySource::Recording(incident.session_id.unwrap_or(0));
        match ReplaySession::from_series(&series, source) {
            Ok(replay) => {
                self.investigation.replay = Some(replay);
                self.investigation.replay_playing = true;
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("investigation.replay"));
            }
        }
    }

    /// Inspect all supported health sources and persist the resulting profile.
    pub(crate) fn refresh_health_profile(&mut self) {
        let session_id = self
            .recording
            .as_ref()
            .map(|recording| recording.status().session_id);
        let profile = hardwarescope::health::inspect(
            &self.inventory,
            &self.snapshot,
            &self.smart,
            session_id,
        );
        let state = profile.overall_state();
        let saved = self
            .storage
            .as_ref()
            .and_then(|storage| storage.save_health_profile(&profile).ok());
        self.health_profile = Some(profile);
        if let Some(id) = saved {
            self.health_ui.after = Some(id);
        }
        self.reload_health_profiles();
        self.status_message = format!("{} {state:?}", self.tr("topology.health.state"));
    }

    pub(crate) fn reload_health_profiles(&mut self) {
        let Some(storage) = &self.storage else {
            self.health_ui.profiles.clear();
            return;
        };
        match storage.health_profiles(20) {
            Ok(profiles) => {
                self.health_ui.profiles = profiles;
                if self.health_ui.after.is_none() {
                    self.health_ui.after =
                        self.health_ui.profiles.first().map(|profile| profile.id);
                }
                let ids: std::collections::HashSet<i64> = self
                    .health_ui
                    .profiles
                    .iter()
                    .map(|profile| profile.id)
                    .collect();
                if self.health_ui.before.is_some_and(|id| !ids.contains(&id)) {
                    self.health_ui.before = None;
                }
                if self.health_ui.after.is_some_and(|id| !ids.contains(&id)) {
                    self.health_ui.after = None;
                }
            }
            Err(error) => {
                self.health_ui.message = Some(format!(
                    "{} {error}",
                    self.tr("topology.health.history_failed")
                ));
            }
        }
    }

    pub(crate) fn select_health_before(&mut self, id: i64) {
        self.health_ui.before = Some(id);
        self.health_ui.comparison = None;
    }

    pub(crate) fn select_health_after(&mut self, id: i64) {
        self.health_ui.after = Some(id);
        self.health_ui.comparison = None;
    }

    pub(crate) fn compare_health_profiles(&mut self) {
        let (Some(before), Some(after)) = (self.health_ui.before, self.health_ui.after) else {
            self.health_ui.message = Some(self.tr("topology.health.select_two").to_string());
            return;
        };
        let Some(storage) = &self.storage else {
            self.health_ui.message = Some(self.tr("common.unavailable").to_string());
            return;
        };
        let before_profile = match storage.load_health_profile(before) {
            Ok(profile) => profile,
            Err(error) => {
                self.health_ui.message = Some(format!(
                    "{} {error}",
                    self.tr("topology.health.profile_failed")
                ));
                return;
            }
        };
        let after_profile = match storage.load_health_profile(after) {
            Ok(profile) => profile,
            Err(error) => {
                self.health_ui.message = Some(format!(
                    "{} {error}",
                    self.tr("topology.health.profile_failed")
                ));
                return;
            }
        };
        self.health_ui.comparison = Some(hardwarescope::health::compare_profiles(
            &before_profile,
            &after_profile,
        ));
        self.health_ui.message = None;
    }

    /// Export the current topology document to the configured export folder.
    pub(crate) fn export_topology_json(&mut self) {
        let Some(directory) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        match self.topology.to_json() {
            Ok(json) => match export::publish_bytes(
                &directory,
                "hardware-topology",
                "json",
                json.as_bytes(),
            ) {
                Ok(path) => {
                    self.status_message =
                        format!("{} {}", self.tr("history.exported"), path.display())
                }
                Err(error) => {
                    self.status_message = format!("{} {error}", self.tr("history.export_failed"))
                }
            },
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.export_failed"))
            }
        }
    }

    pub(crate) fn reset_anomaly_baselines(&mut self) {
        self.anomaly_monitor.reset_all(unix_millis());
        self.status_message = self.tr("investigation.baselines_reset").to_string();
    }

    pub(crate) fn set_replay_speed(&mut self, speed: f64) {
        if let Some(replay) = &mut self.investigation.replay {
            let _ = replay.set_speed(speed);
        }
    }

    pub(crate) fn toggle_replay(&mut self) {
        let Some(replay) = &mut self.investigation.replay else {
            return;
        };
        if replay.paused() {
            replay.resume();
            self.investigation.replay_playing = true;
        } else {
            replay.pause();
            self.investigation.replay_playing = false;
        }
    }

    pub(crate) fn step_replay(&mut self) {
        let Some(replay) = &mut self.investigation.replay else {
            return;
        };
        let Some(frame) = replay.current() else {
            return;
        };
        replay.seek_to(frame.at_ms.saturating_add(1));
    }

    /// Export a portable evidence bundle for the selected incident.
    pub(crate) fn export_incident_bundle(&mut self) {
        let Some(id) = self.investigation.selected_incident.clone() else {
            self.status_message = self.tr("investigation.select").to_string();
            return;
        };
        let Some(incident) = self.incident_store.get(&id).cloned() else {
            return;
        };
        let Some(directory) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        let component_metrics: std::collections::HashSet<String> = incident
            .events
            .iter()
            .flat_map(|event| {
                event
                    .evidence
                    .iter()
                    .filter_map(|evidence| evidence.metric.clone())
            })
            .collect();
        let anomalies: Vec<_> = self
            .anomaly_monitor
            .events()
            .iter()
            .filter(|anomaly| component_metrics.contains(&anomaly.metric))
            .cloned()
            .collect();
        let capabilities = self
            .inventory
            .errors
            .iter()
            .map(|error| hardwarescope::evidence::CollectorCapability {
                collector: error.collector.clone(),
                state: hardwarescope::evidence::CapabilityState::TemporarilyUnavailable,
                detail: error.message.clone(),
            })
            .collect();
        let provenance = incident
            .events
            .iter()
            .map(|event| hardwarescope::evidence::BundleProvenance {
                source: event.provenance.source.clone(),
                at_ms: event.at_ms,
                replay: event.provenance.replay,
                synthetic: event.provenance.synthetic,
            })
            .collect();
        let firmware = self.firmware_evidence_for_incident(&incident);
        let hypotheses = self
            .storage
            .as_ref()
            .and_then(|storage| storage.hypotheses(Some(&incident.id), 200).ok())
            .unwrap_or_default();
        let diagnostic_profiles: Vec<_> = self
            .profiles
            .data
            .entries
            .iter()
            .flat_map(|entry| {
                entry
                    .previous
                    .clone()
                    .into_iter()
                    .chain(std::iter::once(entry.latest.clone()))
            })
            .collect();
        let diagnostic_report = hardwarescope::diagnosis::evaluate(
            &hardwarescope::diagnosis::EvidenceInput::new(&self.snapshot, &diagnostic_profiles),
        );
        let window = hardwarescope::incident_context::ContextWindow::of(&incident);
        let recorded = match self.storage.as_ref().map(|storage| {
            Ok::<_, hardwarescope::storage::StorageError>((
                hardwarescope::incident_context::load_energy(storage, window)?,
                hardwarescope::incident_context::load_series(storage, window)?,
            ))
        }) {
            Some(Ok(recorded)) => recorded,
            Some(Err(error)) => {
                self.status_message = format!("{} {error}", self.tr("history.export_failed"));
                return;
            }
            None => (None, Vec::new()),
        };
        let (energy, series) = recorded;
        let diagnostics = (!diagnostic_report.findings.is_empty() || energy.is_some()).then(|| {
            let evidence = DiagnosticEvidence::from_report(&diagnostic_report);
            match &energy {
                Some(energy) => evidence.with_energy(energy),
                None => evidence,
            }
        });
        let payload = EvidencePayload {
            inventory: Some(InventoryEvidence::from_inventory(&self.inventory)),
            sensors: Vec::new(),
            series,
            // Only for events outside of an incident; an event may occur once.
            timeline: Vec::new(),
            incidents: vec![incident],
            anomalies,
            correlations: Vec::new(),
            diagnoses: Vec::new(),
            capabilities,
            limitations: vec![
                "Correlations are temporal, not causal".to_string(),
                "Statistical anomalies are relative to configured baselines, not hardware safety limits".to_string(),
                "Recorded power and temperature cover the time around the incident; a change is not its cause".to_string(),
            ],
            provenance,
            firmware,
            diagnostics,
            hypotheses,
        };
        let bundle = match EvidenceBundle::new(
            payload,
            unix_millis(),
            hardwarescope::VERSION,
            BundlePrivacy {
                redact_paths: self.settings.report_redact,
                redact_network_identifiers: self.settings.report_redact,
                include_inventory: true,
            },
        ) {
            Ok(bundle) => bundle,
            Err(error) => {
                self.status_message =
                    format!("{} {error}", self.tr("investigation.invalid_bundle"));
                return;
            }
        };
        let bytes = match bundle.to_bytes() {
            Ok(bytes) => bytes,
            Err(error) => {
                self.status_message =
                    format!("{} {error}", self.tr("investigation.invalid_bundle"));
                return;
            }
        };
        match export::publish_bytes(&directory, "evidence", "hseb", &bytes) {
            Ok(path) => {
                self.status_message =
                    format!("{} {}", self.tr("investigation.exported"), path.display())
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.export_failed"))
            }
        }
    }

    /// Native file chooser for an evidence bundle.
    pub(crate) fn prompt_evidence_import(&mut self, cx: &mut Context<Self>) {
        let prompt = SharedString::from(self.tr("investigation.import").to_string());
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            match app.import_evidence_file(&path) {
                                Ok(()) => {
                                    app.status_message =
                                        app.tr("investigation.imported").to_string()
                                }
                                Err(error) => {
                                    app.status_message = format!(
                                        "{} {error}",
                                        app.tr("investigation.invalid_bundle")
                                    )
                                }
                            }
                        }
                    }
                    Ok(Ok(None)) => {
                        app.status_message = app.tr("destination.cancelled").to_string()
                    }
                    Ok(Err(error)) => {
                        app.status_message =
                            format!("{} {error}", app.tr("destination.picker_failed"))
                    }
                    Err(error) => {
                        app.status_message =
                            format!("{} {error}", app.tr("destination.picker_failed"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_evidence_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let bytes = hardwarescope::file_io::read_regular(
            path,
            hardwarescope::evidence::MAX_COMPRESSED_BUNDLE_BYTES as u64,
        )
        .map_err(|error| error.to_string())?;
        let bundle = EvidenceBundle::from_bytes(&bytes).map_err(|error| error.to_string())?;
        let mut first_incident = None;
        for incident in bundle.payload.incidents {
            if first_incident.is_none() {
                first_incident = Some(incident.id.clone());
            }
            if let Some(storage) = &self.storage {
                storage
                    .save_incident(&incident)
                    .map_err(|error| error.to_string())?;
            }
            self.incident_store.restore(incident);
        }
        if self.incident_store.incidents().is_empty() {
            for event in bundle.payload.timeline {
                self.incident_store.ingest(event);
            }
        }
        if let Some(id) = first_incident {
            self.select_incident(&id);
        }
        Ok(())
    }

    fn restore_incidents(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        let Ok(rows) = storage.incidents_page(100, 0, None, None) else {
            return;
        };
        for row in rows {
            if let Ok(Some(incident)) = storage.load_incident(&row.external_id) {
                self.incident_store.restore(incident);
            }
        }
        if let Ok(profiles) = storage.health_profiles(1)
            && let Some(profile) = profiles.first()
        {
            self.health_profile = storage.load_health_profile(profile.id).ok();
        }
        if self.investigation.selected_incident.is_none() {
            self.investigation.selected_incident = self
                .incident_store
                .incidents()
                .back()
                .map(|incident| incident.id.clone());
        }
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
        let now_ms = unix_millis();
        let flattened = flatten_snapshot(&snapshot, timestamp);
        for metric in &flattened {
            self.push_history(&metric.id, timestamp, metric.value);
        }

        // Statistical baselines are separated by operating context. A resume or
        // power/thermal transition invalidates baselines instead of comparing
        // fundamentally different conditions.
        let context = self.context_tracker.observe(&snapshot);
        if context.suspend_resume {
            self.anomaly_monitor.reset_all(timestamp);
        }
        self.anomaly_monitor.set_context(context.context.key());
        if context.suspend_resume {
            self.ingest_incident_event(
                hardwarescope::incident::IncidentEvent::new(
                    timestamp,
                    hardwarescope::incident::EventCategory::SuspendResume,
                    hardwarescope::incident::IncidentSeverity::Warning,
                    "investigation.event.resume",
                    hardwarescope::incident::Provenance::live("baseline"),
                )
                .with_summary("sampling gap consistent with suspend/resume".to_string()),
            );
        }
        if let Some(previous) = context.previous {
            if previous.power != context.context.power {
                self.ingest_incident_event(
                    hardwarescope::incident::IncidentEvent::new(
                        timestamp,
                        hardwarescope::incident::EventCategory::Power,
                        hardwarescope::incident::IncidentSeverity::Info,
                        "investigation.event.power_source",
                        hardwarescope::incident::Provenance::live("baseline"),
                    )
                    .with_summary(format!(
                        "{:?} -> {:?}",
                        previous.power, context.context.power
                    )),
                );
            }
            if context.context.thermal == hardwarescope::baseline::ThermalState::Saturated
                && previous.thermal != hardwarescope::baseline::ThermalState::Saturated
            {
                self.ingest_incident_event(
                    hardwarescope::incident::IncidentEvent::new(
                        timestamp,
                        hardwarescope::incident::EventCategory::Thermal,
                        hardwarescope::incident::IncidentSeverity::Warning,
                        "investigation.event.thermal_context",
                        hardwarescope::incident::Provenance::live("baseline"),
                    )
                    .with_summary("thermal saturation context entered".to_string()),
                );
            }
        }
        for error in &snapshot.errors {
            self.ingest_incident_event(
                hardwarescope::incident::IncidentEvent::new(
                    timestamp,
                    hardwarescope::incident::EventCategory::Collector,
                    hardwarescope::incident::IncidentSeverity::Warning,
                    "investigation.event.collector",
                    hardwarescope::incident::Provenance::live("collector"),
                )
                .with_component(error.collector.clone())
                .with_summary(error.message.clone())
                .with_evidence(hardwarescope::incident::Evidence::new(
                    hardwarescope::incident::EvidenceClass::InsufficientEvidence,
                    timestamp,
                    error.collector.clone(),
                    error.message.clone(),
                )),
            );
        }
        for metric in &flattened {
            if let Some(update) = self.anomaly_monitor.observe_metric(metric, now_ms) {
                match update {
                    hardwarescope::anomaly::AnomalyMonitorUpdate::Event(event) => {
                        self.timeline.push(hardwarescope::analytics::TimelineEvent {
                            at_ms: event.detected_at_ms,
                            kind: hardwarescope::analytics::EventKind::Anomaly,
                            text: format!(
                                "{} {} ({:.1}{})",
                                event.metric,
                                event.method.label(),
                                event.score,
                                self.tr("timeline.anomaly.threshold")
                            ),
                            metric: Some(event.id.clone()),
                        });
                        self.ingest_incident_event(
                            hardwarescope::incident::IncidentEvent::from_anomaly(&event),
                        );
                    }
                    hardwarescope::anomaly::AnomalyMonitorUpdate::Recovered(recovery) => {
                        self.timeline.push(hardwarescope::analytics::TimelineEvent {
                            at_ms: recovery.at_ms,
                            kind: hardwarescope::analytics::EventKind::Anomaly,
                            text: format!(
                                "{} {}",
                                recovery.event_id,
                                self.tr("timeline.anomaly.recovered")
                            ),
                            metric: Some(recovery.event_id),
                        });
                    }
                    hardwarescope::anomaly::AnomalyMonitorUpdate::BaselineReset {
                        metric_id,
                        reason,
                        recovery,
                    } => {
                        if let Some(recovery) = recovery {
                            self.timeline.push(hardwarescope::analytics::TimelineEvent {
                                at_ms: recovery.at_ms,
                                kind: hardwarescope::analytics::EventKind::Anomaly,
                                text: format!(
                                    "{metric_id} {} ({reason:?}) · {}",
                                    self.tr("timeline.anomaly.reset"),
                                    recovery.event_id
                                ),
                                metric: Some(recovery.event_id),
                            });
                        }
                    }
                }
            }
        }
        self.anomaly_monitor.tick(now_ms);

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
        let events = self.alert_engine.evaluate_with(
            &rules,
            |rule| hardwarescope::alerts::rule_value(&snapshot, rule, &values),
            std::time::Instant::now(),
            timestamp,
        );
        for event in &events {
            self.timeline.push(hardwarescope::analytics::TimelineEvent {
                at_ms: timestamp,
                kind: hardwarescope::analytics::EventKind::Alert,
                text: format!("{} {:.1}", self.tr(event.metric.label_key()), event.value),
                metric: Some(event.rule_id.clone()),
            });
            self.ingest_incident_event(hardwarescope::incident::IncidentEvent::from_alert(event));
        }
        self.alert_events.extend(events.iter().cloned());
        let excess = self.alert_events.len().saturating_sub(MAX_ALERT_EVENTS);
        self.alert_events.drain(..excess);

        // Evidence-based diagnostics over the same coherent snapshot.
        let smart_values: Vec<SmartData> = self.smart.values().cloned().collect();
        let stale = unix_millis().saturating_sub(timestamp) > 3000;
        let diagnostic_updates = self.diagnostics.evaluate(
            &DiagnosticInput {
                snapshot: &snapshot,
                smart: &smart_values,
                stale,
                now_ms: timestamp,
            },
            std::time::Instant::now(),
        );
        for update in diagnostic_updates {
            self.timeline.push(hardwarescope::analytics::TimelineEvent {
                at_ms: timestamp,
                kind: hardwarescope::analytics::EventKind::Diagnostic,
                text: format!(
                    "{} ({})",
                    self.tr_dynamic(update.title_key),
                    self.tr(update.availability.label_key())
                ),
                metric: Some(update.title_key.to_string()),
            });
            self.ingest_incident_event(hardwarescope::incident::IncidentEvent::from_diagnostic(
                &update,
            ));
        }

        // Cross-domain correlations are logged once while they remain active.
        let correlations = hardwarescope::correlation::correlate(&self.snapshot, &snapshot);
        let active: std::collections::HashSet<&'static str> = correlations
            .iter()
            .map(|observation| observation.id)
            .collect();
        for observation in &correlations {
            if !self.active_correlations.contains(observation.id) {
                self.timeline.push(hardwarescope::analytics::TimelineEvent {
                    at_ms: timestamp,
                    kind: hardwarescope::analytics::EventKind::Correlation,
                    text: format!(
                        "{} [{}]",
                        self.tr_dynamic(observation.headline_key),
                        observation
                            .domains
                            .iter()
                            .map(|domain| domain.label())
                            .collect::<Vec<_>>()
                            .join("+")
                    ),
                    metric: Some(
                        observation
                            .evidence
                            .iter()
                            .map(|(key, value)| format!("{key}={value}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                });
                self.ingest_incident_event(
                    hardwarescope::incident::IncidentEvent::from_correlation(
                        observation,
                        timestamp,
                    ),
                );
            }
        }
        self.active_correlations = active;

        if snapshot.process_fresh {
            self.process_history.observe(&snapshot.processes, timestamp);
        }
        if self.topology_at_ms == 0 || timestamp.saturating_sub(self.topology_at_ms) >= 30_000 {
            self.topology = hardwarescope::topology::build(&self.inventory, &snapshot);
            self.topology_at_ms = timestamp;
        }
        if self.snapshot.sampled_at_ms != 0 {
            let battery_changes = hardwarescope::battery_state::diff_batteries(
                &self.snapshot.batteries,
                &snapshot.batteries,
            );
            for change in battery_changes {
                self.timeline.push(hardwarescope::analytics::TimelineEvent {
                    at_ms: timestamp,
                    kind: hardwarescope::analytics::EventKind::Power,
                    text: change.summary(),
                    metric: Some(format!("battery.{}.{}", change.name, change.kind.slug())),
                });
                self.ingest_incident_event(change.to_incident_event(timestamp));
            }
        }
        self.snapshot = snapshot;
        events
    }

    /// Rebuild one aggregate resolution for the open recording on a worker.
    pub(crate) fn build_history_aggregates(&mut self, resolution_ms: u32) {
        let Some(session_id) = self.analysis.session_id else {
            self.status_message = self.tr("history.no_metric_selected").to_string();
            return;
        };
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return;
        }
        let database = self.database_path.clone();
        let language = self.lang();
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-aggregate".to_string())
            .spawn(move || {
                let built = Storage::open(&database)
                    .and_then(|storage| storage.rebuild_aggregates(session_id, resolution_ms));
                let _ = sender.send(match built {
                    Ok(buckets) => JobOutcome::Done(format!(
                        "{} {buckets} · {resolution_ms} ms · #{session_id}",
                        t(language, "history.aggregates.built")
                    )),
                    Err(error) => JobOutcome::failed(language, "history.aggregates.failed", error),
                });
            })
            .ok();
        if handle.is_some() {
            self.pending_job = Some(receiver);
            self.status_message = self.tr("history.aggregates.building").to_string();
        }
    }

    /// Profiles available to the evidence engine (latest two revisions per key).
    pub(crate) fn diagnostic_profiles(&self) -> Vec<hardwarescope::profile::BehavioralProfile> {
        self.profiles
            .data
            .entries
            .iter()
            .flat_map(|entry| {
                entry
                    .previous
                    .clone()
                    .into_iter()
                    .chain(std::iter::once(entry.latest.clone()))
            })
            .collect()
    }

    /// Deterministic evidence-based diagnostic report over the loaded profiles.
    pub(crate) fn diagnostic_evidence_report(&self) -> hardwarescope::diagnosis::DiagnosticReport {
        hardwarescope::diagnosis::evaluate(&hardwarescope::diagnosis::EvidenceInput::new(
            &self.snapshot,
            &self.diagnostic_profiles(),
        ))
    }

    /// Merged, temporally aligned timeline for the Diagnostics workspace.
    ///
    /// Only data already held in memory is used: boot time, adapted incident
    /// events, diagnostic findings and profile revisions. Configuration and
    /// benchmark queries stay out of the render path.
    pub(crate) fn diagnostic_timeline(&self) -> hardwarescope::system_events::DiagnosticTimeline {
        use hardwarescope::system_events::{self, SystemEvent, TimelineInput};

        let now = hardwarescope::model::unix_millis();
        let mut events: Vec<SystemEvent> = Vec::new();
        if let Some(boot) = system_events::collect_boot_event(now) {
            events.push(boot);
        }
        for incident in self.incident_store.incidents() {
            for event in &incident.events {
                events.push(SystemEvent::from_incident_event(event));
            }
        }
        let report = self.diagnostic_evidence_report();
        let profiles = self.diagnostic_profiles();
        let mut input = TimelineInput::new(now);
        input.events = &events;
        input.findings = &report.findings;
        input.profiles = &profiles;
        system_events::build_timeline(&input)
    }

    /// Insert current evidence-based findings into the incident store as
    /// derived diagnostic events. Returns how many findings were recorded.
    pub(crate) fn record_diagnostic_findings(&mut self) -> usize {
        let findings = self.diagnostic_evidence_report().findings;
        let count = findings.len();
        for finding in findings {
            self.ingest_incident_event(
                hardwarescope::incident::IncidentEvent::from_evidence_diagnosis(&finding),
            );
        }
        count
    }

    fn ingest_incident_event(&mut self, event: hardwarescope::incident::IncidentEvent) {
        let change = self.incident_store.ingest(event);
        if let Some(incident) = self.incident_store.get(&change.incident_id) {
            self.save_incident(incident);
        }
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

    /// Name of a workspace. The initial templates are translated until the user
    /// renames them.
    pub(crate) fn workspace_label(&self, name: &str) -> String {
        hardwarescope::config::workspace_template_key(name)
            .map_or_else(|| name.to_string(), |key| self.tr(key).to_string())
    }

    /// Translate a persisted/imported runtime key, falling back to the key.
    pub(crate) fn tr_dynamic(&self, key: &str) -> String {
        hardwarescope::i18n::t_dynamic(self.settings.language, key)
            .map(str::to_string)
            .unwrap_or_else(|| key.to_string())
    }

    /// Translate a stored summary. It is either plain text or keys joined
    /// with a middle dot; text that is not a key stays as it is.
    pub(crate) fn tr_summary(&self, summary: &str) -> String {
        let parts: Vec<String> = summary
            .split(" · ")
            .map(|part| self.tr_dynamic(part))
            .collect();
        parts.join(" · ")
    }

    fn refresh_theme(&mut self) {
        let mut theme = Theme::resolved(
            self.settings.theme.resolve(self.system_prefers_dark),
            self.settings.language,
        );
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
            .map(|workspace| self.workspace_label(&workspace.name))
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
        let shown = self
            .settings
            .workspaces
            .get(index)
            .map(|workspace| self.workspace_label(&workspace.name));
        if shown.as_deref() == Some(name.trim()) {
            // Unchanged: an initial template keeps following the language.
            return;
        }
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
                label: format!("{} {}", self.tr("palette.go_to"), self.tr(page.label_key())),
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
                label: format!(
                    "{}: {}",
                    self.tr("workspace.label"),
                    self.workspace_label(&workspace.name)
                ),
                action: PaletteAction::SelectWorkspace(index),
            });
        }
        commands.push(PaletteCommand {
            label: self.tr("palette.open_recording").to_string(),
            action: PaletteAction::OpenRecordingConfiguration,
        });
        commands.push(PaletteCommand {
            label: self.tr("palette.open_benchmarks").to_string(),
            action: PaletteAction::OpenBenchmarkConfiguration,
        });
        commands.push(PaletteCommand {
            label: self.tr("palette.reset_sensors").to_string(),
            action: PaletteAction::ResetSensorStatistics,
        });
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
            PaletteAction::OpenRecordingConfiguration => self.navigate(Page::History),
            PaletteAction::OpenBenchmarkConfiguration => self.navigate(Page::Benchmarks),
            PaletteAction::ResetSensorStatistics => self.reset_sensor_stats(),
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
            self.status_message = format!("{} {error}", self.tr("settings.save_failed"));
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

    /// Reload the bounded configuration-snapshot metadata used by the
    /// topology history chart. One indexed query per navigation, never per
    /// frame.
    pub(crate) fn reload_topology_history(&mut self) {
        self.topology_history.clear();
        let Some(storage) = &self.storage else {
            return;
        };
        if let Ok(rows) = storage.configuration_snapshots(50) {
            self.topology_history = rows;
        }
    }

    pub(crate) fn navigate(&mut self, page: Page) {
        self.view.page = page;
        self.view.search_focused = false;
        if page == Page::Fleet {
            self.fleet.reload();
        }
        if page == Page::Firmware {
            self.firmware.request(self.database_path.clone());
        }
        if page == Page::Profiles {
            self.profiles.request(self.database_path.clone());
        }
        if page == Page::Trends {
            self.trends.request(self.database_path.clone());
        }
        if page == Page::Comparison {
            self.comparison.request(self.database_path.clone());
        }
        if page == Page::Power {
            self.energy.request(self.database_path.clone());
            self.battery.request(self.database_path.clone());
        }
        if page == Page::Investigation {
            // An incident can be selected without a click after a start, and an
            // open incident grows.
            self.refresh_firmware_context();
            self.request_incident_context();
        }
        if page == Page::Topology {
            self.reload_topology_history();
        }
        if page == Page::Diagnostics
            && self.profiles.data.entries.is_empty()
            && matches!(self.profiles.query.state, query::QueryState::Idle)
        {
            self.profiles.request(self.database_path.clone());
        }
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
        self.refresh_theme();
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

    pub(crate) fn toggle_notifications(&mut self) {
        self.settings.notifications_enabled = !self.settings.notifications_enabled;
        self.persist();
    }

    pub(crate) fn cycle_anomaly_sensitivity(&mut self) {
        self.settings.anomaly_sensitivity = self.settings.anomaly_sensitivity.next();
        self.anomaly_monitor
            .set_threshold_scale(self.settings.anomaly_sensitivity.threshold_scale());
        self.anomaly_monitor.reset_all(unix_millis());
        self.persist();
    }

    fn spawn_history_query(
        &mut self,
        session_id: i64,
        compare_session_id: Option<i64>,
        extra_ids: Vec<i64>,
        metric: Option<String>,
    ) {
        let generation = self.analysis.generation;
        let database = self.database_path.clone();
        let worker_metric = metric.clone();
        let cancel = Arc::clone(&self.history_cancel);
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
                        return Ok((metrics, None, None, None, None, Vec::new()));
                    };
                    if cancel.load(Ordering::Relaxed) {
                        return Err("historical query cancelled".to_string());
                    }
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
                    let mut extra = Vec::new();
                    for other in extra_ids {
                        if cancel.load(Ordering::Relaxed) {
                            return Err("historical query cancelled".to_string());
                        }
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
                        extra.push((other, series, summary));
                    }
                    Ok((
                        metrics,
                        Some(series),
                        Some(summary),
                        compare_series,
                        compare_summary,
                        extra,
                    ))
                })();
                let payload = match result {
                    Ok((metrics, series, summary, compare_series, compare_summary, extra)) => {
                        HistoryQuery {
                            generation,
                            session_id,
                            metrics: Some(metrics),
                            series,
                            summary,
                            compare_series,
                            compare_summary,
                            extra,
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
                        extra: Vec::new(),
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
        extra_ids: Vec<i64>,
        metric: Option<String>,
    ) {
        self.analysis.generation += 1;
        self.analysis.loading = true;
        self.analysis.error = None;
        if self.history_pending.is_some() {
            self.analysis.deferred = Some((session_id, compare_session_id, extra_ids, metric));
        } else {
            self.spawn_history_query(session_id, compare_session_id, extra_ids, metric);
        }
    }

    /// Exact statistics for the currently visible historical range.
    pub(crate) fn selected_range_statistics(
        &self,
    ) -> Option<hardwarescope::analytics::RangeStatistics> {
        let series = &self.analysis.series;
        if series.is_empty() {
            return None;
        }
        let selection = match self.analysis.visible_range {
            Some((start, end)) => hardwarescope::analytics::TimeSelection::new(start, end),
            None => hardwarescope::analytics::TimeSelection::new(
                series.first()?.at_ms,
                series.last()?.at_ms,
            ),
        };
        Some(hardwarescope::analytics::range_statistics(
            series, selection,
        ))
    }

    pub(crate) fn open_recording(&mut self, session_id: i64) {
        let generation = self.analysis.generation + 1;
        self.analysis = RecordingAnalysis {
            session_id: Some(session_id),
            generation,
            loading: true,
            ..RecordingAnalysis::default()
        };
        self.request_history_query(session_id, None, Vec::new(), None);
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
        let extra = self.analysis.extra_compare_ids.clone();
        self.request_history_query(
            session,
            self.analysis.compare_session_id,
            extra,
            Some(metric),
        );
    }

    pub(crate) fn compare_recording(&mut self, session_id: i64) {
        let Some(session) = self.analysis.session_id else {
            return;
        };
        self.analysis.compare_session_id = Some(session_id);
        if let Some(metric) = self.analysis.selected_metric.clone() {
            let extra = self.analysis.extra_compare_ids.clone();
            self.request_history_query(session, Some(session_id), extra, Some(metric));
        }
    }

    pub(crate) fn stop_comparing(&mut self) {
        self.analysis.compare_session_id = None;
        self.analysis.compare_series.clear();
        self.analysis.compare_summary = None;
    }

    /// Toggle one of up to two additional compared recordings.
    pub(crate) fn toggle_extra_comparison(&mut self, session_id: i64) {
        let Some(session) = self.analysis.session_id else {
            return;
        };
        if session_id == session || Some(session_id) == self.analysis.compare_session_id {
            return;
        }
        if let Some(index) = self
            .analysis
            .extra_compare_ids
            .iter()
            .position(|id| *id == session_id)
        {
            self.analysis.extra_compare_ids.remove(index);
        } else {
            if self.analysis.extra_compare_ids.len() >= 2 {
                self.analysis.extra_compare_ids.remove(0);
            }
            self.analysis.extra_compare_ids.push(session_id);
        }
        if let Some(metric) = self.analysis.selected_metric.clone() {
            self.request_history_query(
                session,
                self.analysis.compare_session_id,
                self.analysis.extra_compare_ids.clone(),
                Some(metric),
            );
        }
    }

    /// Select a process and read its cgroup v2 usage (small read-only files).
    pub(crate) fn select_process(&mut self, sample: hardwarescope::model::snapshot::ProcessSample) {
        let start_ms = sample
            .start_time_s
            .map(|seconds| (seconds * 1000.0) as u64)
            .unwrap_or(0);
        self.view.selected_process = Some((sample.pid, start_ms));
        self.cgroup_info =
            Some(hardwarescope::platform::linux::cgroup::collect_cgroup_for_pid(sample.pid));
        self.selected_process = Some(sample);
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
        match crate::ui::tray_service::start(sender, self.lang()) {
            Ok(()) => {
                self.tray_started = true;
                self.status_message = self.tr("tray.enabled").to_string();
            }
            Err(error) => {
                self.status_message = format!("{}: {error}", self.tr("tray.unavailable"));
            }
        }
    }

    /// Apply the state part of a tray action and return the window command
    /// the caller must execute. This seam lets the minimize decision be tested
    /// without a platform window implementation.
    fn handle_tray_action(&mut self, action: TrayAction) -> hardwarescope::tray::TrayEffect {
        use hardwarescope::tray::{TrayEffect, effect};
        tracing::info!(?action, "tray action received");
        let effect = effect(action, self.view.paused);
        match effect {
            TrayEffect::SetPaused(value) => {
                if self.view.paused != value {
                    self.toggle_pause();
                }
            }
            TrayEffect::Minimize => {
                // Explicit and opt-in only: ordinary close still exits.
                self.minimize_to_tray = true;
            }
            TrayEffect::None => {
                if action == TrayAction::Unavailable {
                    self.status_message = self.tr("tray.unavailable").to_string();
                }
            }
            TrayEffect::Activate | TrayEffect::Quit => {}
        }
        effect
    }

    fn apply_tray_window_effect(
        &mut self,
        effect: hardwarescope::tray::TrayEffect,
        cx: &mut Context<Self>,
    ) {
        match window_command(effect) {
            WindowCommand::Activate => {
                for handle in cx.windows() {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }
            }
            WindowCommand::Minimize => {
                for handle in cx.windows() {
                    let _ = handle.update(cx, |_, window, _| window.minimize_window());
                }
            }
            WindowCommand::Quit => cx.quit(),
            WindowCommand::None => {}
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
        if id.starts_with("history-analysis") {
            self.analysis.visible_range = self.view.chart_state(id).zoom;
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

    /// Open the compact window and start a safe recording for a soak run.
    pub(crate) fn begin_soak(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_none() && self.profile_owned {
            self.toggle_recording();
        }
        self.open_compact_window(cx);
    }

    /// Application-owned interaction soak: navigate pages, keep the compact
    /// window open and record safely for `seconds`, then stop and quit.
    pub(crate) fn start_soak(&mut self, seconds: u64, cx: &mut Context<Self>) {
        self.begin_soak(cx);
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            while started.elapsed() < Duration::from_secs(seconds) {
                let tick_started = std::time::Instant::now();
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let overshoot_ms = tick_started
                    .elapsed()
                    .saturating_sub(Duration::from_secs(5))
                    .as_secs_f64()
                    * 1000.0;
                let alive = this
                    .update(cx, |app, cx| {
                        app.soak_max_overshoot_ms = app.soak_max_overshoot_ms.max(overshoot_ms);
                        let update_started = std::time::Instant::now();
                        let next = app.view.page.next();
                        app.navigate(next);
                        cx.notify();
                        app.soak_max_update_ms = app
                            .soak_max_update_ms
                            .max(update_started.elapsed().as_secs_f64() * 1000.0);
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
            let _ = this.update(cx, |app, cx| {
                tracing::info!(
                    max_update_ms = app.soak_max_update_ms,
                    max_overshoot_ms = app.soak_max_overshoot_ms,
                    "soak responsiveness"
                );
                if app.recording.is_some() {
                    app.toggle_recording();
                }
                cx.quit();
            });
        })
        .detach();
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
                    "{} {}",
                    self.tr("history.recording_failed"),
                    status
                        .error
                        .unwrap_or_else(|| self.tr("history.unknown_error").to_string())
                ),
                _ => format!(
                    "{} ({} {})",
                    self.tr("history.recording_saved"),
                    status.samples_written,
                    self.tr("history.sample_count")
                ),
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
            let name = {
                let trimmed = self.view.recording_name.text.trim();
                if trimmed.is_empty() {
                    "Recording".to_string()
                } else {
                    trimmed.to_string()
                }
            };
            match RecordingSession::start_with_selection(
                &self.database_path,
                &name,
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
                    self.timeline.push(hardwarescope::analytics::TimelineEvent {
                        at_ms: hardwarescope::model::unix_millis(),
                        kind: hardwarescope::analytics::EventKind::Recording,
                        text: format!("{}: {name}", self.tr("history.recording_started")),
                        metric: None,
                    });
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
            None => self.status_message = self.tr("history.storage_missing").to_string(),
        }
    }

    pub(crate) fn start_snapshot_edit(
        &mut self,
        id: i64,
        field: hardwarescope::ui_state::SessionField,
    ) {
        use hardwarescope::ui_state::{SessionEdit, SessionField, TextInput};
        let Some(saved) = self.saved_snapshots.iter().find(|saved| saved.id == id) else {
            return;
        };
        let text = match field {
            SessionField::Name => saved.name.clone(),
            SessionField::Description => saved.description.clone(),
        };
        self.view.snapshot_edit = Some(SessionEdit {
            id,
            field,
            input: TextInput::new(text),
        });
        self.view.search_focused = false;
    }

    pub(crate) fn commit_snapshot_edit(&mut self) {
        use hardwarescope::ui_state::SessionField;
        let Some(edit) = self.view.snapshot_edit.take() else {
            return;
        };
        let Some(saved) = self
            .saved_snapshots
            .iter()
            .find(|saved| saved.id == edit.id)
            .cloned()
        else {
            return;
        };
        let (name, description) = match edit.field {
            SessionField::Name => (edit.input.text, saved.description),
            SessionField::Description => (saved.name, edit.input.text),
        };
        let outcome = self
            .storage
            .as_mut()
            .map(|storage| storage.rename_snapshot(edit.id, &name, &description));
        match outcome {
            Some(Ok(_)) => {
                self.reload_snapshots();
                self.status_message = self.tr("snapshot.renamed").to_string();
            }
            Some(Err(error)) => {
                self.status_message = format!("{} {error}", self.tr("snapshot.rename_failed"))
            }
            None => self.status_message = self.tr("history.storage_missing").to_string(),
        }
    }

    pub(crate) fn preview_retention(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        match storage.retention_preview(self.settings.recording_retention_days, unix_millis()) {
            Ok(preview) => {
                self.status_message = format!(
                    "{}: {} {}, {} {}",
                    self.tr("history.retention_preview"),
                    preview.sessions.len(),
                    self.tr("history.session_count"),
                    preview.total_samples,
                    self.tr("history.sample_count")
                );
                self.retention_preview = Some(preview);
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.retention_failed"))
            }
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
            // Another export may be running; its success must not delete this
            // recording.
            if self.export_session(session_id, ReportFormat::Csv) {
                self.delete_after_export = Some(session_id);
            }
        } else {
            self.delete_session(session_id);
        }
    }

    /// Delete one recording and report the result. Returns whether it is gone.
    pub(crate) fn delete_session(&mut self, session_id: i64) -> bool {
        if !self.profile_owned {
            self.status_message = self.tr("history.read_only_secondary").to_string();
            return false;
        }
        let Some(storage) = &mut self.storage else {
            self.status_message = self.tr("history.storage_missing").to_string();
            return false;
        };
        use hardwarescope::storage::DeleteOutcome;
        let (message, gone) = match storage.delete_session(session_id) {
            Ok(DeleteOutcome::Deleted) => (self.tr("history.session_deleted").to_string(), true),
            Ok(DeleteOutcome::NotFound) => (self.tr("history.session_missing").to_string(), true),
            Ok(DeleteOutcome::ProtectedActive) => {
                (self.tr("history.delete_active_refused").to_string(), false)
            }
            Err(error) => (
                format!("{} {error}", self.tr("history.delete_failed")),
                false,
            ),
        };
        self.status_message = message;
        if gone {
            self.reload_sessions();
        }
        gone
    }

    /// Export one recording in the background. Returns whether it started.
    pub(crate) fn export_session(&mut self, session_id: i64, format: ReportFormat) -> bool {
        if self.background_busy() {
            return false;
        }
        let Some(path) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return false;
        };
        let database = self.database_path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let language = self.lang();
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-export".to_string())
            .spawn(move || {
                let exported = export::export_session(
                    &database,
                    &path,
                    session_id,
                    format,
                    &worker_cancel,
                    &worker_progress,
                );
                let _ = sender.send(match exported {
                    Ok(message) => JobOutcome::Exported(message),
                    Err(error) => JobOutcome::failed(language, "history.export_failed", error),
                });
            })
            .ok();
        self.pending_job = Some(receiver);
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
        true
    }

    fn current_benchmark_environment(&self) -> BenchmarkEnvironment {
        let max_cpu_temperature = self
            .snapshot
            .sensors
            .iter()
            .filter(|sensor| {
                sensor.category == hardwarescope::model::snapshot::SensorCategory::Temperature
            })
            .filter_map(|sensor| sensor.value)
            .reduce(f64::max);
        let max_gpu_temperature = self
            .snapshot
            .gpus
            .iter()
            .filter_map(|gpu| gpu.temperature_c)
            .reduce(f64::max);
        let battery = self.snapshot.batteries.first();
        BenchmarkEnvironment {
            kernel: self.inventory.os.kernel.clone(),
            os_name: self.inventory.os.name.clone(),
            os_version: self.inventory.os.version.clone(),
            cpu_governor: self.inventory.cpu.governor.clone(),
            frequency_driver: self.inventory.cpu.frequency_driver.clone(),
            logical_processors: self.inventory.cpu.logical_processors,
            total_memory_bytes: self.inventory.total_memory_bytes,
            power_source: battery
                .and_then(|battery| battery.ac_online)
                .map(|online| if online { "ac" } else { "battery" }.to_string()),
            ac_online: battery.and_then(|battery| battery.ac_online),
            battery_percent: battery.and_then(|battery| battery.capacity_percent),
            load_average_one: Some(self.snapshot.cpu.load_average.one),
            max_cpu_temperature_c: max_cpu_temperature,
            max_gpu_temperature_c: max_gpu_temperature,
            gpu_adapter: self.inventory.gpus.first().map(|gpu| gpu.name.clone()),
            gpu_driver: self
                .inventory
                .gpus
                .first()
                .and_then(|gpu| gpu.driver_version.clone().or_else(|| gpu.driver.clone())),
        }
    }

    pub(crate) fn start_benchmark(&mut self) {
        if self.benchmark.running {
            return;
        }
        let workload = self.benchmark.workload;
        self.benchmark.environment = self.current_benchmark_environment();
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
            warm_up: self.benchmark.warm_up,
            repeats: self.benchmark.repeats,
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
                    &self.database_path,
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
                        self.status_message =
                            format!("{} {error}", self.tr("benchmarks.telemetry_failed"))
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

    /// Open a benchmark result's linked telemetry and incident in the
    /// investigation workspace.
    /// Build the before/during/after view once the selected metric series is
    /// available. The benchmark window is derived from its persisted link.
    pub(crate) fn finalize_benchmark_window(&mut self) {
        let Some((session, start, end, label)) = self.investigation.benchmark_pending.clone()
        else {
            return;
        };
        if self.analysis.session_id != Some(session) || self.analysis.series.is_empty() {
            return;
        }
        let Some(metric) = self.analysis.selected_metric.clone() else {
            return;
        };
        let during = hardwarescope::analytics::TimeSelection::new(start, end);
        let comparison = hardwarescope::perf::compare_windows(
            &metric,
            &self.analysis.series,
            during,
            60_000,
            60_000,
        );
        self.investigation.benchmark_window = Some(BenchmarkWindowView {
            label,
            metric,
            during,
            comparison,
            series: self.analysis.series.clone(),
        });
        self.investigation.benchmark_pending = None;
    }

    pub(crate) fn open_benchmark_investigation(&mut self, index: usize) {
        let Some(result) = self.benchmark.results.get(index).cloned() else {
            return;
        };
        if let Some(link) = &result.telemetry {
            self.investigation.benchmark_pending = Some((
                link.session_id,
                link.start_ms,
                link.end_ms,
                result.workload.as_str().to_string(),
            ));
            if self.analysis.session_id == Some(link.session_id) && !self.analysis.series.is_empty()
            {
                self.finalize_benchmark_window();
            } else {
                self.analysis.session_id = Some(link.session_id);
                self.open_recording(link.session_id);
            }
        }
        let incident_id = self
            .incident_store
            .incidents()
            .iter()
            .rev()
            .find(|incident| {
                incident.events.iter().any(|event| {
                    event.category == hardwarescope::incident::EventCategory::Benchmark
                        && event.at_ms == result.started_at_ms
                })
            })
            .map(|incident| incident.id.clone());
        if let Some(id) = incident_id {
            self.select_incident(&id);
        }
        self.navigate(Page::Investigation);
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

    /// Add a three-repetition copy of the selected suite for variability.
    pub(crate) fn repeat_suite(&mut self) {
        let Some(suite) = self
            .settings
            .benchmark_suites
            .get(self.settings.selected_suite)
            .cloned()
        else {
            return;
        };
        self.settings.benchmark_suites.push(suite.repeated(3));
        self.settings.validate();
        self.settings.selected_suite = self.settings.benchmark_suites.len() - 1;
        self.persist();
    }

    /// Variability per workload/parameter group from completed results.
    pub(crate) fn variability_summary(
        &self,
    ) -> Vec<(String, hardwarescope::bench_suite::VariabilityStatistics)> {
        let mut groups: std::collections::BTreeMap<String, Vec<f64>> =
            std::collections::BTreeMap::new();
        for result in &self.benchmark.results {
            if result.cancelled || result.error.is_some() {
                continue;
            }
            if let Some(value) = result
                .throughput_ops_per_sec
                .or(result.throughput_bytes_per_sec)
            {
                groups
                    .entry(format!(
                        "{} · {}T · {}",
                        result.workload.as_str(),
                        result.threads,
                        result
                            .workload_parameters
                            .clone()
                            .unwrap_or_else(|| "no metadata".to_string())
                    ))
                    .or_default()
                    .push(value);
            }
        }
        groups
            .into_iter()
            .filter_map(|(key, values)| {
                hardwarescope::bench_suite::variability(&values).map(|stats| (key, stats))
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
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.delete_failed"))
            }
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
            self.status_message = self.tr("benchmarks.serialize_failed").to_string();
            return;
        };
        let extension = if format == ReportFormat::Json {
            "json"
        } else {
            "csv"
        };
        match export::publish_bytes(&directory, "benchmarks", extension, &payload) {
            Ok(path) => {
                self.status_message = format!("{} {}", self.tr("history.exported"), path.display())
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.export_failed"))
            }
        }
    }

    /// Run bounded GPU transfer measurements on a worker thread.
    #[cfg(feature = "gpu-compute")]
    pub(crate) fn run_gpu_transfer(&mut self) {
        if self.background_busy() {
            return;
        }
        let language = self.lang();
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-gpu-transfer".to_string())
            .spawn(move || {
                let _ = sender.send(
                    match hardwarescope::gpu_compute::transfer_fixture(8 * 1024 * 1024) {
                        Ok(outcome) => JobOutcome::GpuTransfer(format!(
                            "{} · H2D {:.1} GiB/s · D2H {:.1} GiB/s · copy {:.1} GiB/s",
                            outcome.adapter,
                            outcome.host_to_device / (1024.0 * 1024.0 * 1024.0),
                            outcome.device_to_host / (1024.0 * 1024.0 * 1024.0),
                            outcome.device_copy / (1024.0 * 1024.0 * 1024.0)
                        )),
                        Err(error) => {
                            JobOutcome::failed(language, "gpu.transfer_unavailable", error)
                        }
                    },
                );
            })
            .ok();
        self.pending_job = Some(receiver);
        self.export_handle = handle;
    }

    /// Fallback when the optional compute feature is not compiled in.
    #[cfg(not(feature = "gpu-compute"))]
    pub(crate) fn run_gpu_transfer(&mut self) {
        self.status_message = self.tr("gpu.feature_disabled").to_string();
    }

    fn background_busy(&mut self) -> bool {
        if self.pending_job.is_some() {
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
        let language = self.lang();
        let (sender, receiver) = channel();
        let worker_target = target.clone();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-backup".to_string())
            .spawn(move || {
                let created =
                    hardwarescope::backup::create_backup(&source, &worker_target, unix_millis());
                let _ = sender.send(match created {
                    Ok(manifest) => JobOutcome::Done(format!(
                        "{} {} ({})",
                        t(language, "backup.created"),
                        worker_target.display(),
                        manifest.files.len()
                    )),
                    Err(error) => JobOutcome::failed(language, "backup.failed", error),
                });
            })
            .ok();
        self.pending_job = Some(receiver);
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
        let language = self.lang();
        let (sender, receiver) = channel();
        let worker_target = target.clone();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-restore".to_string())
            .spawn(move || {
                let restored = hardwarescope::backup::restore_backup(
                    &backup_directory,
                    &worker_target,
                    Some(&active),
                );
                let _ = sender.send(match restored {
                    Ok(manifest) => JobOutcome::Done(format!(
                        "{} {} ({})",
                        t(language, "backup.restored"),
                        worker_target.display(),
                        manifest.files.len()
                    )),
                    Err(error) => JobOutcome::failed(language, "backup.restore_failed", error),
                });
            })
            .ok();
        self.pending_job = Some(receiver);
        self.export_handle = handle;
        self.status_message = self.tr("backup.restoring").to_string();
    }

    /// Export the selected two benchmark results with their compatibility verdict.
    pub(crate) fn export_benchmark_comparison(&mut self, format: ReportFormat) {
        use hardwarescope::bench_suite::compare_runs;

        if self.view.benchmark_compare.len() != 2 {
            self.status_message = self.tr("benchmarks.select_two_results").to_string();
            return;
        }
        let Some(directory) = self.settings.export_directory.clone() else {
            self.status_message = self.tr("destination.required").to_string();
            return;
        };
        let a = &self.benchmark.results[self.view.benchmark_compare[0]];
        let b = &self.benchmark.results[self.view.benchmark_compare[1]];
        let comparison = match (
            crate::ui::page_helpers::comparable_run(a),
            crate::ui::page_helpers::comparable_run(b),
        ) {
            (Some(first), Some(second)) => match compare_runs(&first, &second) {
                Ok(comparison) => comparison,
                Err(reason) => {
                    self.status_message = self.tr(reason.label_key()).to_string();
                    return;
                }
            },
            _ => {
                self.status_message = self.tr("benchmarks.incompatible.missing").to_string();
                return;
            }
        };
        let (payload, extension) = match format {
            ReportFormat::Json => (
                serde_json::to_vec_pretty(&serde_json::json!({
                    "format": "hardwarescope.benchmark-comparison",
                    "version": 1,
                    "workload": a.workload.as_str(),
                    "workload_version": a.workload_version,
                    "threads": a.threads,
                    "baseline": a,
                    "candidate": b,
                    "comparison": {
                        "relative": comparison.relative,
                        "percent": comparison.percent,
                    },
                }))
                .unwrap_or_default(),
                "json",
            ),
            ReportFormat::Html => (
                hardwarescope::perf::compare_benchmarks(a, b)
                    .render_html()
                    .into_bytes(),
                "html",
            ),
            ReportFormat::Text => (
                hardwarescope::perf::compare_benchmarks(a, b)
                    .render_text()
                    .into_bytes(),
                "txt",
            ),
            ReportFormat::Csv => {
                let mut writer = csv::Writer::from_writer(Vec::new());
                let _ = writer.write_record([
                    "workload",
                    "workload_version",
                    "threads",
                    "baseline",
                    "candidate",
                    "relative",
                    "percent",
                ]);
                let _ = writer.write_record([
                    a.workload.as_str().to_string(),
                    a.workload_version.to_string(),
                    a.threads.to_string(),
                    comparison.baseline.to_string(),
                    comparison.candidate.to_string(),
                    format!("{:.6}", comparison.relative),
                    format!("{:.3}", comparison.percent),
                ]);
                (writer.into_inner().unwrap_or_default(), "csv")
            }
        };
        match hardwarescope::export::publish_bytes(
            &directory,
            "benchmark-comparison",
            extension,
            &payload,
        ) {
            Ok(path) => {
                self.status_message = format!("{} {}", self.tr("history.exported"), path.display())
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.export_failed"))
            }
        }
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
        if self.background_busy() {
            return;
        }
        let database = self.database_path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let language = self.lang();
        let (sender, receiver) = channel();
        let handle = std::thread::Builder::new()
            .name("hardwarescope-export".to_string())
            .spawn(move || {
                let exported = hardwarescope::export::export_comparison(
                    &database,
                    &directory,
                    session,
                    other,
                    &metric,
                    format,
                    &worker_cancel,
                    &worker_progress,
                );
                let _ = sender.send(match exported {
                    Ok(message) => JobOutcome::Exported(message),
                    Err(error) => JobOutcome::failed(language, "history.export_failed", error),
                });
            })
            .ok();
        self.pending_job = Some(receiver);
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
            Some(Err(error)) => {
                self.status_message = format!("{} {error}", self.tr("snapshot.save_failed"))
            }
            None => self.status_message = self.tr("history.storage_missing").to_string(),
        }
    }

    /// Import a snapshot JSON file with bounded size and full validation.
    pub(crate) fn import_snapshot_file(&mut self, path: PathBuf) -> Result<(), String> {
        if !self.profile_owned {
            return Err(self.tr("history.read_only_secondary").to_string());
        }
        let bytes = hardwarescope::file_io::read_regular(
            &path,
            hardwarescope::snapshot::MAX_SNAPSHOT_BYTES as u64,
        )
        .map_err(|error| error.to_string())?;
        let snapshot = hardwarescope::snapshot::HardwareSnapshot::from_json(&bytes)
            .map_err(|error| error.to_string())?;
        let outcome = match &mut self.storage {
            Some(storage) => storage
                .save_snapshot(&snapshot)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            None => Err(self.tr("history.storage_missing").to_string()),
        };
        outcome?;
        self.reload_snapshots();
        Ok(())
    }

    /// Native file chooser for snapshot import.
    pub(crate) fn prompt_snapshot_import(&mut self, cx: &mut Context<Self>) {
        let prompt = SharedString::from(self.tr("snapshot.import").to_string());
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            match app.import_snapshot_file(path) {
                                Ok(()) => {
                                    app.status_message = app.tr("snapshot.imported").to_string()
                                }
                                Err(error) => {
                                    app.status_message =
                                        format!("{} {error}", app.tr("snapshot.import_failed"))
                                }
                            }
                        }
                    }
                    Ok(Ok(None)) => {
                        app.status_message = app.tr("destination.cancelled").to_string()
                    }
                    Ok(Err(error)) => {
                        app.status_message =
                            format!("{} {error}", app.tr("destination.picker_failed"))
                    }
                    Err(error) => {
                        app.status_message =
                            format!("{} {error}", app.tr("destination.picker_failed"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
            Some(Err(error)) => {
                self.status_message = format!("{} {error}", self.tr("history.delete_failed"))
            }
            None => self.status_message = self.tr("history.storage_missing").to_string(),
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
            Ok(path) => {
                self.status_message = format!("{} {}", self.tr("history.exported"), path.display())
            }
            Err(error) => {
                self.status_message = format!("{} {error}", self.tr("history.export_failed"))
            }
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
            Err(error) => {
                self.report.message = Some(format!("{} {error}", self.tr("reports.save_failed")))
            }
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
        self.status_message = self.tr("settings.reset_done").to_string();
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

    pub(crate) fn cycle_alert_metric(&mut self, index: usize) {
        if let Some(rule) = self.settings.alerts.get_mut(index) {
            rule.metric = rule.metric.next();
            self.persist();
        }
    }

    /// Cycle a rule's device binding: aggregate -> each compatible sensor.
    pub(crate) fn cycle_alert_binding(&mut self, index: usize) {
        let Some(rule) = self.settings.alerts.get(index) else {
            return;
        };
        let unit = rule.metric.unit();
        let current = rule.sensor_id.clone();
        let candidates: Vec<String> = self
            .snapshot
            .sensors
            .iter()
            .filter(|sensor| sensor.unit == unit && sensor.availability.is_available())
            .map(|sensor| sensor.id.clone())
            .collect();
        let next = match current {
            None => candidates.first().cloned(),
            Some(current) => match candidates.iter().position(|id| *id == current) {
                Some(position) if position + 1 < candidates.len() => {
                    Some(candidates[position + 1].clone())
                }
                _ => None,
            },
        };
        if let Some(rule) = self.settings.alerts.get_mut(index) {
            rule.sensor_id = next;
        }
        self.persist();
    }

    pub(crate) fn toggle_compact_metric(&mut self, metric: hardwarescope::config::CompactMetric) {
        let metrics = &mut self.settings.compact_metrics;
        if let Some(index) = metrics.iter().position(|value| *value == metric) {
            metrics.remove(index);
        } else {
            metrics.push(metric);
        }
        self.settings.validate();
        self.persist();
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
        if let Some(mut edit) = self.view.snapshot_edit.clone() {
            let keystroke = &event.keystroke;
            let extend = keystroke.modifiers.shift;
            match keystroke.key.as_str() {
                "enter" => {
                    self.view.snapshot_edit = Some(edit);
                    self.commit_snapshot_edit();
                    cx.notify();
                    return;
                }
                "escape" => {
                    self.view.snapshot_edit = None;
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
            self.view.snapshot_edit = Some(edit);
            cx.notify();
            return;
        }
        if self.view.recording_name_focused {
            let keystroke = &event.keystroke;
            let extend = keystroke.modifiers.shift;
            if keystroke.modifiers.control && keystroke.key == "v" {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    self.view.recording_name.paste(&text);
                }
                cx.notify();
                return;
            }
            match keystroke.key.as_str() {
                "escape" | "enter" => self.view.recording_name_focused = false,
                "backspace" => self.view.recording_name.backspace(),
                "delete" => self.view.recording_name.delete(),
                "left" => self.view.recording_name.move_left(extend),
                "right" => self.view.recording_name.move_right(extend),
                "home" => self.view.recording_name.home(extend),
                "end" => self.view.recording_name.end(extend),
                "space" => self.view.recording_name.insert(" "),
                _ => {
                    if let Some(character) = &keystroke.key_char
                        && !keystroke.modifiers.control
                        && !keystroke.modifiers.alt
                    {
                        self.view.recording_name.insert(character);
                    }
                }
            }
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
}

impl Focusable for HardwareScopeApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for HardwareScopeApp {
    fn drop(&mut self) {
        self.shutdown_owned_work();
    }
}

impl HardwareScopeApp {
    /// Stop and join every worker this application owns, then finalize the
    /// recording. Called by `Drop`; tested directly so the sequence does not
    /// depend on entity-drop timing in the harness.
    pub(crate) fn shutdown_owned_work(&mut self) {
        // 1. Cancel and join the benchmark worker.
        self.benchmark.cancel.store(true, Ordering::Relaxed);
        if let Some(handle) = self.benchmark.handle.take() {
            let _ = handle.join();
        }
        // 2. Cancel and join optional local inference.
        self.investigation
            .local_cancel
            .store(true, Ordering::Relaxed);
        if let Some(handle) = self.investigation.local_handle.take() {
            let _ = handle.join();
        }
        // 3. Cancel and join a background export.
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
        self.history_cancel.store(true, Ordering::Relaxed);
        if let Some((_, handle)) = self.history_pending.take() {
            let _ = handle.join();
        }
        // 4. Stop forwarding samples, then flush and close the recording.
        let mut failures: Vec<String> = Vec::new();
        if let Some(engine) = &mut self.engine
            && !engine.stop_recording_sync(Duration::from_secs(2))
        {
            failures.push("sampler did not acknowledge recording detach".to_string());
        }
        if let Some(session) = self.recording.take() {
            let status = session.stop();
            if status.state == hardwarescope::storage::RecordingState::Failed {
                failures.push(
                    status
                        .error
                        .unwrap_or_else(|| "recording finalization failed".to_string()),
                );
            }
        }
        for failure in &failures {
            tracing::error!(%failure, "shutdown did not finalize cleanly");
        }
        self.shutdown_errors = failures;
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
            extra: Vec::new(),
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
            extra: Vec::new(),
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
            extra: Vec::new(),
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
            extra: Vec::new(),
            error: None,
        };
        let follow = analysis.accept(current);
        assert_eq!(analysis.metrics, vec!["m".to_string()]);
        assert_eq!(analysis.series[0].value, Some(3.0));
        assert_eq!(follow, Some((1, "m".to_string())));
    }

    #[test]
    fn tray_effects_map_to_window_commands() {
        use hardwarescope::tray::TrayEffect;
        assert_eq!(
            window_command(TrayEffect::Activate),
            WindowCommand::Activate
        );
        assert_eq!(
            window_command(TrayEffect::Minimize),
            WindowCommand::Minimize
        );
        assert_eq!(window_command(TrayEffect::Quit), WindowCommand::Quit);
        assert_eq!(
            window_command(TrayEffect::SetPaused(true)),
            WindowCommand::None
        );
        assert_eq!(window_command(TrayEffect::None), WindowCommand::None);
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
mod gpui_tests;
