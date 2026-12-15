//! GPUI application shell: state, lifecycle, sampling and user actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{
    App, Context, FocusHandle, Focusable, IntoElement, KeyDownEvent, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::*, px,
};

use hardwarescope::alerts::{
    AlertEngine, AlertEvent, AlertMetric, AlertRule, values_from_snapshot,
};
use hardwarescope::benchmark::{
    BenchmarkConfig, BenchmarkLimits, BenchmarkResult, Workload, run_benchmark,
};
use hardwarescope::config::{
    Language, Settings, ThemePreference, database_path, profile_dir, settings_path,
};
use hardwarescope::history::{MetricHistory, Stats};
use hardwarescope::i18n::t;
use hardwarescope::metrics::flatten_snapshot;
use hardwarescope::model::snapshot::{Inventory, Snapshot};
use hardwarescope::model::unix_millis;
use hardwarescope::platform::linux::gpu::GpuPollingPolicy;
use hardwarescope::report::{ReportData, ReportFormat, ReportOptions, ReportScope};
use hardwarescope::sampling::SamplingEngine;
use hardwarescope::storage::{RecordingWriter, SessionRow, SessionStatus, Storage};
use hardwarescope::ui_state::{Page, ViewState};

use crate::ui::components::*;
use crate::ui::theme::Theme;

/// Metrics retained in live history; the per-metric ring is bounded anyway.
const MAX_TRACKED_METRICS: usize = 512;

pub(crate) struct BenchmarkUi {
    pub workload: Workload,
    pub duration_s: u64,
    pub threads: usize,
    pub file_mb: u64,
    pub storage_confirmed: bool,
    pub running: bool,
    pub progress: Arc<AtomicU8>,
    pub cancel: Arc<AtomicBool>,
    pub receiver: Option<Receiver<BenchmarkResult>>,
    pub results: Vec<BenchmarkResult>,
}

impl BenchmarkUi {
    fn new() -> Self {
        Self {
            workload: Workload::CpuInteger,
            duration_s: 5,
            threads: 1,
            file_mb: 16,
            storage_confirmed: false,
            running: false,
            progress: Arc::new(AtomicU8::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            receiver: None,
            results: Vec::new(),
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
    pub(crate) alert_events: Vec<AlertEvent>,
    pub(crate) storage: Option<Storage>,
    pub(crate) sessions: Vec<SessionRow>,
    pub(crate) recording: Option<RecordingWriter>,
    pub(crate) benchmark: BenchmarkUi,
    pub(crate) report: ReportUi,
    pub(crate) theme: Theme,
    pub(crate) system_prefers_dark: bool,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) status_message: String,
    pub(crate) pending_message: Option<Receiver<String>>,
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
        let storage = Storage::open(&database_path()).ok();
        let sessions = storage
            .as_ref()
            .and_then(|storage| storage.sessions().ok())
            .unwrap_or_default();
        let mut app = Self {
            view: ViewState::from_settings(&settings),
            settings,
            inventory,
            snapshot: Snapshot::default(),
            engine: Some(engine),
            histories: HashMap::new(),
            sensor_stats: HashMap::new(),
            alert_engine: AlertEngine::new(),
            alert_events: Vec::new(),
            storage,
            sessions,
            recording: None,
            benchmark: BenchmarkUi::new(),
            report: ReportUi::new(),
            theme,
            system_prefers_dark,
            focus_handle: cx.focus_handle(),
            status_message: String::new(),
            pending_message: None,
            started_at: std::time::Instant::now(),
            reported_first_sample: false,
            ui_font,
            mono_font,
        };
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
                        app.poll();
                        cx.notify();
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
    pub(crate) fn poll(&mut self) {
        let latest = self.engine.as_mut().and_then(|engine| engine.try_latest());
        if let Some(snapshot) = latest {
            self.ingest(snapshot);
        }
        let received = self
            .benchmark
            .receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(result) = received {
            self.benchmark.running = false;
            self.benchmark.receiver = None;
            if let Some(storage) = &self.storage {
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
        }
        if let Some(receiver) = &self.pending_message
            && let Ok(message) = receiver.try_recv()
        {
            self.status_message = message;
            self.pending_message = None;
        }
    }

    fn ingest(&mut self, snapshot: Snapshot) {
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
        self.alert_events.extend(events);

        if let Some(recording) = &mut self.recording {
            for metric in &flattened {
                let _ = recording.push(&metric.id, timestamp, metric.value);
            }
        }
        self.snapshot = snapshot;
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

    fn persist(&mut self) {
        if let Err(error) = self.settings.save_to(&settings_path()) {
            self.status_message = format!("Could not save settings: {error}");
        }
    }

    fn restart_engine(&mut self) {
        if let Some(mut engine) = self.engine.take() {
            engine.shutdown();
        }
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
        self.restart_engine();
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

    pub(crate) fn toggle_favorite(&mut self, id: &str) {
        self.view.toggle_favorite(id);
        self.settings.favorite_sensors = self.view.favorite_sensors.iter().cloned().collect();
        self.settings.favorite_sensors.sort();
        self.persist();
    }

    pub(crate) fn toggle_hidden(&mut self, id: &str) {
        self.view.toggle_hidden(id);
        self.settings.hidden_sensors = self.view.hidden_sensors.iter().cloned().collect();
        self.settings.hidden_sensors.sort();
        self.persist();
    }

    pub(crate) fn reset_sensor_stats(&mut self) {
        self.sensor_stats.clear();
        for history in self.histories.values_mut() {
            history.reset_stats();
        }
    }

    pub(crate) fn toggle_recording(&mut self) {
        if let Some(writer) = self.recording.take() {
            match writer.finish(SessionStatus::Completed, unix_millis()) {
                Ok(()) => self.status_message = "Recording saved".to_string(),
                Err(error) => self.status_message = format!("Recording failed: {error}"),
            }
            self.reload_sessions();
        } else {
            match RecordingWriter::start(
                &database_path(),
                "Manual recording",
                unix_millis(),
                self.settings.sampling_interval_ms,
            ) {
                Ok(writer) => {
                    self.recording = Some(writer);
                    self.status_message = "Recording started".to_string();
                }
                Err(error) => self.status_message = format!("Could not start recording: {error}"),
            }
        }
    }

    fn reload_sessions(&mut self) {
        self.sessions = self
            .storage
            .as_ref()
            .and_then(|storage| storage.sessions().ok())
            .unwrap_or_default();
    }

    pub(crate) fn delete_session(&mut self, session_id: i64) {
        if let Some(storage) = &mut self.storage {
            match storage.delete_session(session_id) {
                Ok(()) => {
                    self.status_message = "Session deleted".to_string();
                    self.reload_sessions();
                }
                Err(error) => self.status_message = format!("Delete failed: {error}"),
            }
        }
    }

    pub(crate) fn export_session(&mut self, session_id: i64, format: ReportFormat) {
        let path = profile_dir().join("exports");
        let database = database_path();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let message = export_session_blocking(&database, &path, session_id, format)
                .unwrap_or_else(|error| format!("Export failed: {error}"));
            let _ = sender.send(message);
        });
        self.pending_message = Some(receiver);
    }

    pub(crate) fn start_benchmark(&mut self) {
        if self.benchmark.running {
            return;
        }
        let workload = self.benchmark.workload;
        if workload.is_storage() && !self.benchmark.storage_confirmed {
            self.status_message = "Confirm the storage destination before running".to_string();
            return;
        }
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
            storage_dir: workload.is_storage().then(std::env::temp_dir),
            storage_file_bytes: self.benchmark.file_mb * 1024 * 1024,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU8::new(0));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = run_benchmark(&config, &limits, worker_cancel, worker_progress);
            let _ = sender.send(result);
        });
        self.benchmark.cancel = cancel;
        self.benchmark.progress = progress;
        self.benchmark.receiver = Some(receiver);
        self.benchmark.running = true;
    }

    pub(crate) fn cancel_benchmark(&mut self) {
        self.benchmark
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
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
        let data = ReportData {
            generated_at_ms: unix_millis(),
            app_version: hardwarescope::VERSION,
            inventory: Some(&self.inventory),
            snapshot: Some(&self.snapshot),
            metrics: &metrics,
            benchmarks: &benchmarks,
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
        let directory = profile_dir().join("reports");
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.report.message = Some(format!("Could not create report directory: {error}"));
            return;
        }
        let path = directory.join(format!(
            "hardwarescope-report-{}.{}",
            unix_millis(),
            self.report.format.extension()
        ));
        match std::fs::write(&path, preview) {
            Ok(()) => {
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
        self.restart_engine();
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

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.view.search_focused {
            return;
        }
        let keystroke = &event.keystroke;
        match keystroke.key.as_str() {
            "escape" => self.view.search_focused = false,
            "backspace" => {
                self.view.search.pop();
            }
            "space" => self.view.search.push(' '),
            _ => {
                if let Some(character) = &keystroke.key_char
                    && !keystroke.modifiers.control
                    && !keystroke.modifiers.alt
                {
                    self.view.search.push_str(character);
                }
            }
        }
        cx.notify();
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
        let placeholder = self.tr("common.search");
        let text = self.view.search.clone();
        div()
            .id("global-search")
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
                    .child(if text.is_empty() {
                        placeholder.to_string()
                    } else {
                        text
                    }),
            )
            .when(focused, |this| {
                this.child(div().w(px(1.0)).h(px(13.0)).bg(theme.accent))
            })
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
            .map(|engine| engine.dropped_snapshots())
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
        .id(SharedString::from(format!("compact-{marker}")))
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
        if let Some(writer) = self.recording.take() {
            let _ = writer.finish(SessionStatus::Completed, unix_millis());
        }
    }
}

fn export_session_blocking(
    database: &std::path::Path,
    directory: &std::path::Path,
    session_id: i64,
    format: ReportFormat,
) -> Result<String, String> {
    let storage = Storage::open(database).map_err(|error| error.to_string())?;
    let samples = storage
        .session_samples(session_id)
        .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let extension = match format {
        ReportFormat::Json => "json",
        _ => "csv",
    };
    let path: PathBuf = directory.join(format!("session-{session_id}.{extension}"));
    match format {
        ReportFormat::Json => {
            let values: Vec<serde_json::Value> = samples
                .iter()
                .map(|sample| {
                    serde_json::json!({
                        "metric": sample.metric_id,
                        "timestamp_ms": sample.timestamp_ms,
                        "value": sample.value,
                    })
                })
                .collect();
            let json = serde_json::to_string_pretty(&values).map_err(|error| error.to_string())?;
            std::fs::write(&path, json).map_err(|error| error.to_string())?;
        }
        _ => {
            let mut writer = csv::Writer::from_path(&path).map_err(|error| error.to_string())?;
            writer
                .write_record(["metric", "timestamp_ms", "value"])
                .map_err(|error| error.to_string())?;
            for sample in &samples {
                writer
                    .write_record([
                        hardwarescope::report::csv_safe(&sample.metric_id),
                        sample.timestamp_ms.to_string(),
                        sample
                            .value
                            .map(|value| value.to_string())
                            .unwrap_or_default(),
                    ])
                    .map_err(|error| error.to_string())?;
            }
            writer.flush().map_err(|error| error.to_string())?;
        }
    }
    Ok(format!("Exported {}", path.display()))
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
    fn benchmark_ui_starts_with_bounded_defaults() {
        let ui = BenchmarkUi::new();
        assert!(!ui.running);
        assert!(!ui.storage_confirmed);
        assert_eq!(ui.duration_s, 5);
        assert!(ui.results.is_empty());
    }
}
