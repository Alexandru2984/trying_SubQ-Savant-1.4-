//! User settings: validated, bounded and persisted as JSON in the XDG
//! configuration directory. Tests always use an isolated profile.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::alerts::AlertRule;
use crate::platform::linux::gpu::GpuPollingPolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Dark,
    Light,
}

/// Concrete theme after resolving the system preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedTheme {
    Dark,
    Light,
}

impl ThemePreference {
    pub fn resolve(self, system_prefers_dark: bool) -> ResolvedTheme {
        match self {
            Self::Dark => ResolvedTheme::Dark,
            Self::Light => ResolvedTheme::Light,
            Self::System => {
                if system_prefers_dark {
                    ResolvedTheme::Dark
                } else {
                    ResolvedTheme::Light
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    English,
    Romanian,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Romanian => "ro",
        }
    }

    /// Read the user's locale from the standard locale variables only.
    pub fn from_system() -> Self {
        for variable in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(variable)
                && value.to_ascii_lowercase().starts_with("ro")
            {
                return Self::Romanian;
            }
        }
        Self::English
    }

    pub fn next(self) -> Self {
        match self {
            Self::English => Self::Romanian,
            Self::Romanian => Self::English,
        }
    }
}

/// User-facing anomaly sensitivity. It scales statistical thresholds only; it
/// never changes a hardware limit or a collector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalySensitivity {
    Conservative,
    #[default]
    Balanced,
    Sensitive,
}

impl AnomalySensitivity {
    pub fn next(self) -> Self {
        match self {
            Self::Conservative => Self::Balanced,
            Self::Balanced => Self::Sensitive,
            Self::Sensitive => Self::Conservative,
        }
    }

    /// Multiplier applied to z-score thresholds. Lower means more sensitive.
    pub fn threshold_scale(self) -> f64 {
        match self {
            Self::Conservative => 1.5,
            Self::Balanced => 1.0,
            Self::Sensitive => 0.7,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Conservative => "settings.anomaly.conservative",
            Self::Balanced => "settings.anomaly.balanced",
            Self::Sensitive => "settings.anomaly.sensitive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemperatureUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

impl TemperatureUnit {
    pub fn convert(self, celsius: f64) -> f64 {
        match self {
            Self::Celsius => celsius,
            Self::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Celsius => "°C",
            Self::Fahrenheit => "°F",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Celsius => Self::Fahrenheit,
            Self::Fahrenheit => Self::Celsius,
        }
    }
}

/// Overview cards the user can add, remove, reorder and pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardCard {
    CpuUsage,
    CpuTemperature,
    CpuFrequency,
    MemoryUsage,
    SwapUsage,
    GpuUsage,
    GpuTemperature,
    GpuPower,
    Network,
    StorageActivity,
    Battery,
    Uptime,
}

impl DashboardCard {
    pub const ALL: [Self; 12] = [
        Self::CpuUsage,
        Self::CpuTemperature,
        Self::CpuFrequency,
        Self::MemoryUsage,
        Self::SwapUsage,
        Self::GpuUsage,
        Self::GpuTemperature,
        Self::GpuPower,
        Self::Network,
        Self::StorageActivity,
        Self::Battery,
        Self::Uptime,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::CpuUsage => "cpu_usage",
            Self::CpuTemperature => "cpu_temperature",
            Self::CpuFrequency => "cpu_frequency",
            Self::MemoryUsage => "memory_usage",
            Self::SwapUsage => "swap_usage",
            Self::GpuUsage => "gpu_usage",
            Self::GpuTemperature => "gpu_temperature",
            Self::GpuPower => "gpu_power",
            Self::Network => "network",
            Self::StorageActivity => "storage_activity",
            Self::Battery => "battery",
            Self::Uptime => "uptime",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::CpuUsage => "overview.cpu_usage",
            Self::CpuTemperature => "overview.cpu_temperature",
            Self::CpuFrequency => "overview.cpu_frequency",
            Self::MemoryUsage => "overview.memory_usage",
            Self::SwapUsage => "overview.swap_usage",
            Self::GpuUsage => "overview.gpu_usage",
            Self::GpuTemperature => "overview.gpu_temperature",
            Self::GpuPower => "overview.gpu_power",
            Self::Network => "overview.network",
            Self::StorageActivity => "overview.storage_activity",
            Self::Battery => "overview.battery",
            Self::Uptime => "overview.uptime",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardDensity {
    Compact,
    #[default]
    Comfortable,
}

impl DashboardDensity {
    pub fn next(self) -> Self {
        match self {
            Self::Compact => Self::Comfortable,
            Self::Comfortable => Self::Compact,
        }
    }
}

/// Time span shown by live charts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartWindow {
    S30,
    #[default]
    S60,
    M5,
    M15,
    H1,
}

impl ChartWindow {
    pub const ALL: [Self; 5] = [Self::S30, Self::S60, Self::M5, Self::M15, Self::H1];

    pub fn seconds(self) -> u64 {
        match self {
            Self::S30 => 30,
            Self::S60 => 60,
            Self::M5 => 300,
            Self::M15 => 900,
            Self::H1 => 3600,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::S30 => "30 s",
            Self::S60 => "60 s",
            Self::M5 => "5 min",
            Self::M15 => "15 min",
            Self::H1 => "1 h",
        }
    }

    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|value| *value == self)
            .unwrap_or(1);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

/// One named dashboard configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceProfile {
    pub name: String,
    pub cards: Vec<DashboardCard>,
    pub pinned: Vec<DashboardCard>,
    pub density: DashboardDensity,
    pub chart_window: ChartWindow,
    pub selected_gpu_id: Option<String>,
}

impl WorkspaceProfile {
    pub fn from_settings(name: impl Into<String>, settings: &Settings) -> Self {
        Self {
            name: name.into(),
            cards: settings.dashboard_cards.clone(),
            pinned: settings.dashboard_pinned.clone(),
            density: settings.dashboard_density,
            chart_window: settings.chart_window,
            selected_gpu_id: settings.selected_gpu_id.clone(),
        }
    }

    fn template(name: &str, cards: &[DashboardCard]) -> Self {
        Self {
            name: name.to_string(),
            cards: cards.to_vec(),
            pinned: Vec::new(),
            density: DashboardDensity::Comfortable,
            chart_window: ChartWindow::S60,
            selected_gpu_id: None,
        }
    }
}

/// Initial workspace templates. They reference only implemented metrics.
pub fn default_workspaces(settings: &Settings) -> Vec<WorkspaceProfile> {
    use DashboardCard::*;
    vec![
        WorkspaceProfile::from_settings("General monitoring", settings),
        WorkspaceProfile::template(
            "CPU diagnostics",
            &[CpuUsage, CpuTemperature, CpuFrequency, MemoryUsage, Uptime],
        ),
        WorkspaceProfile::template(
            "GPU monitoring",
            &[GpuUsage, GpuTemperature, GpuPower, CpuUsage, Uptime],
        ),
        WorkspaceProfile::template(
            "Storage monitoring",
            &[StorageActivity, MemoryUsage, CpuUsage, Uptime],
        ),
        WorkspaceProfile::template(
            "Power efficiency",
            &[Battery, GpuPower, CpuFrequency, MemoryUsage],
        ),
        WorkspaceProfile::template(
            "Benchmark observation",
            &[
                CpuUsage,
                CpuTemperature,
                GpuUsage,
                GpuTemperature,
                MemoryUsage,
                StorageActivity,
            ],
        ),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataUnit {
    #[default]
    Binary,
    Decimal,
}

impl DataUnit {
    pub fn next(self) -> Self {
        match self {
            Self::Binary => Self::Decimal,
            Self::Decimal => Self::Binary,
        }
    }
}

/// Metrics selectable for the compact monitoring window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactMetric {
    Cpu,
    Gpu,
    Memory,
    Network,
    Storage,
    Battery,
}

impl CompactMetric {
    pub const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Gpu,
        Self::Memory,
        Self::Network,
        Self::Storage,
        Self::Battery,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Memory => "memory",
            Self::Network => "network",
            Self::Storage => "storage",
            Self::Battery => "battery",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Cpu => "compact.cpu",
            Self::Gpu => "compact.gpu",
            Self::Memory => "compact.memory",
            Self::Network => "compact.network",
            Self::Storage => "compact.storage",
            Self::Battery => "compact.battery",
        }
    }
}

fn default_compact_metrics() -> Vec<CompactMetric> {
    CompactMetric::ALL.to_vec()
}

/// All persisted preferences with safe defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemePreference,
    pub language: Language,
    pub sampling_interval_ms: u64,
    pub process_interval_ticks: u32,
    pub gpu_interval_ticks: u32,
    pub gpu_policy: GpuPollingPolicy,
    pub anomaly_sensitivity: AnomalySensitivity,
    /// Remembered overview GPU (PCI-based stable id).
    pub selected_gpu_id: Option<String>,
    pub temperature_unit: TemperatureUnit,
    pub data_unit: DataUnit,
    /// Number of live history points retained per metric.
    pub history_window_points: usize,
    pub dashboard_cards: Vec<DashboardCard>,
    pub dashboard_pinned: Vec<DashboardCard>,
    pub dashboard_density: DashboardDensity,
    pub chart_window: ChartWindow,
    /// Metrics shown in the compact window (empty hides all).
    #[serde(default = "default_compact_metrics")]
    pub compact_metrics: Vec<CompactMetric>,
    /// Named dashboard workspaces; at least one always exists.
    /// Field-level default (not the container default) so an older profile
    /// without this key migrates from its live dashboard configuration.
    #[serde(default)]
    pub workspaces: Vec<WorkspaceProfile>,
    #[serde(default)]
    pub active_workspace: usize,
    /// Disk recording is opt-in and off by default.
    pub recording_enabled: bool,
    pub recording_retention_days: u32,
    pub favorite_sensors: Vec<String>,
    pub hidden_sensors: Vec<String>,
    pub collapsed_sensor_groups: Vec<String>,
    /// Recording metric selection persisted across restarts.
    pub recording_record_all: bool,
    pub recording_metrics: Vec<String>,
    pub alerts: Vec<AlertRule>,
    pub benchmark_max_duration_s: u64,
    pub benchmark_max_file_mb: u64,
    /// Explicitly selected destination directories (never silently defaulted).
    pub benchmark_directory: Option<std::path::PathBuf>,
    /// Persisted user-defined benchmark suites.
    pub benchmark_suites: Vec<crate::bench_suite::BenchmarkSuite>,
    pub selected_suite: usize,
    pub report_directory: Option<std::path::PathBuf>,
    pub export_directory: Option<std::path::PathBuf>,
    /// Optional user-supplied local inference executable. No model is bundled.
    #[serde(default)]
    pub local_inference_command: Option<std::path::PathBuf>,
    pub report_redact: bool,
    pub sidebar_collapsed: bool,
    /// Desktop notifications are opt-in.
    pub notifications_enabled: bool,
    /// Optional path to a self-hosted collector database, opened read-only.
    #[serde(default)]
    pub fleet_database_path: Option<std::path::PathBuf>,
    /// Optional collector management endpoint (host:port).
    #[serde(default)]
    pub fleet_management_address: Option<String>,
    /// Bearer token file for the management endpoint (0600).
    #[serde(default)]
    pub fleet_management_token_file: Option<std::path::PathBuf>,
    /// CA certificate used to verify the management endpoint.
    #[serde(default)]
    pub fleet_management_ca_certificate: Option<std::path::PathBuf>,
    /// DNS name in the management server certificate (default localhost).
    #[serde(default)]
    pub fleet_management_server_name: Option<String>,
    /// Optional owner grant file (read-only) for displaying grant status.
    #[serde(default)]
    pub fleet_grant_file: Option<std::path::PathBuf>,
    /// Owner Ed25519 public key (hex) used to verify grants for display.
    #[serde(default)]
    pub fleet_owner_public_key: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let mut settings = Self {
            theme: ThemePreference::System,
            language: Language::from_system(),
            sampling_interval_ms: 1000,
            process_interval_ticks: 2,
            gpu_interval_ticks: 2,
            gpu_policy: GpuPollingPolicy::Conservative,
            anomaly_sensitivity: AnomalySensitivity::Balanced,
            selected_gpu_id: None,
            temperature_unit: TemperatureUnit::Celsius,
            data_unit: DataUnit::Binary,
            history_window_points: 900,
            dashboard_cards: DashboardCard::ALL.to_vec(),
            dashboard_pinned: Vec::new(),
            dashboard_density: DashboardDensity::Comfortable,
            chart_window: ChartWindow::S60,
            compact_metrics: default_compact_metrics(),
            workspaces: Vec::new(),
            active_workspace: 0,
            recording_enabled: false,
            recording_retention_days: 7,
            favorite_sensors: Vec::new(),
            hidden_sensors: Vec::new(),
            collapsed_sensor_groups: Vec::new(),
            recording_record_all: true,
            recording_metrics: Vec::new(),
            alerts: Vec::new(),
            benchmark_max_duration_s: 30,
            benchmark_max_file_mb: 256,
            benchmark_directory: None,
            benchmark_suites: crate::bench_suite::BenchmarkSuite::templates(),
            selected_suite: 0,
            report_directory: None,
            export_directory: None,
            local_inference_command: None,
            report_redact: true,
            sidebar_collapsed: false,
            notifications_enabled: false,
            fleet_database_path: None,
            fleet_management_address: None,
            fleet_management_token_file: None,
            fleet_management_ca_certificate: None,
            fleet_management_server_name: None,
            fleet_grant_file: None,
            fleet_owner_public_key: None,
        };
        settings.validate();
        settings
    }
}

fn clamp(value: u64, min: u64, max: u64) -> u64 {
    value.clamp(min, max)
}

impl Settings {
    /// Clamp untrusted values so configuration can never cause unbounded
    /// resource use.
    pub fn validate(&mut self) {
        self.sampling_interval_ms = clamp(self.sampling_interval_ms, 250, 10_000);
        self.process_interval_ticks = self.process_interval_ticks.clamp(1, 30);
        self.gpu_interval_ticks = self.gpu_interval_ticks.clamp(1, 30);
        // Aggregate bound: at most 384 tracked metrics x 7200 points.
        self.history_window_points = self.history_window_points.clamp(60, 7200);
        self.recording_retention_days = self.recording_retention_days.clamp(1, 365);
        self.benchmark_max_duration_s = clamp(self.benchmark_max_duration_s, 1, 120);
        self.benchmark_max_file_mb = clamp(self.benchmark_max_file_mb, 1, 1024);
        for directory in [
            &mut self.benchmark_directory,
            &mut self.report_directory,
            &mut self.export_directory,
        ] {
            if directory
                .as_ref()
                .is_some_and(|path| path.as_os_str().is_empty())
            {
                *directory = None;
            }
        }
        dedupe(&mut self.favorite_sensors);
        dedupe(&mut self.hidden_sensors);
        dedupe(&mut self.collapsed_sensor_groups);
        dedupe(&mut self.recording_metrics);
        dedupe_dashboard(&mut self.dashboard_cards);
        dedupe_dashboard(&mut self.dashboard_pinned);
        self.dashboard_cards.truncate(24);
        self.dashboard_pinned
            .retain(|card| self.dashboard_cards.contains(card));
        if self.workspaces.is_empty() {
            // Migration: existing dashboard preferences become the first workspace.
            self.workspaces = default_workspaces(self);
        }
        for workspace in &mut self.workspaces {
            dedupe_dashboard(&mut workspace.cards);
            dedupe_dashboard(&mut workspace.pinned);
            workspace.cards.truncate(24);
            workspace
                .pinned
                .retain(|card| workspace.cards.contains(card));
            if workspace.name.trim().is_empty() {
                workspace.name = "Workspace".to_string();
            }
        }
        self.workspaces.truncate(24);
        // Unique visible names.
        let mut seen = std::collections::HashSet::new();
        for workspace in &mut self.workspaces {
            let mut name = workspace.name.clone();
            let mut suffix = 2;
            while !seen.insert(name.clone()) {
                name = format!("{} ({suffix})", workspace.name);
                suffix += 1;
            }
            workspace.name = name;
        }
        self.active_workspace = self.active_workspace.min(self.workspaces.len() - 1);
        let mut seen_metrics = std::collections::HashSet::new();
        self.compact_metrics
            .retain(|metric| seen_metrics.insert(*metric));
        self.compact_metrics.truncate(CompactMetric::ALL.len());
        self.benchmark_suites
            .retain(|suite| suite.validate().is_ok());
        self.benchmark_suites
            .truncate(crate::bench_suite::BenchmarkSuite::MAX_SUITES);
        if !self.benchmark_suites.is_empty() {
            self.selected_suite = self.selected_suite.min(self.benchmark_suites.len() - 1);
        } else {
            self.selected_suite = 0;
        }
        self.alerts = self
            .alerts
            .drain(..)
            .take(32)
            .map(AlertRule::validated)
            .collect();
    }

    pub fn sampling_config(&self) -> crate::inventory::SamplingConfig {
        crate::inventory::SamplingConfig::validated(
            self.sampling_interval_ms,
            self.process_interval_ticks,
            self.gpu_interval_ticks,
        )
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(contents) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut settings: Self = serde_json::from_str(&contents).unwrap_or_default();
        settings.validate();
        settings
    }

    /// Write atomically (unique task-owned temporary file + rename) so an
    /// interrupted or concurrent save cannot corrupt the previous settings.
    ///
    /// `create_new` ensures a pre-existing symlink at the temporary name is
    /// never followed. Renaming replaces the destination entry itself, so a
    /// symlinked settings path is replaced rather than written through.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "settings.json".to_string());
        let temporary = parent.join(format!(
            ".{file_name}.{}.tmp",
            crate::export::unique_token()
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let outcome = (|| {
            use std::io::Write as _;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, path)
        })();
        if outcome.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        outcome
    }
}

fn dedupe_dashboard(values: &mut Vec<DashboardCard>) {
    let mut seen = std::collections::HashSet::new();
    values.retain(|value| seen.insert(*value));
}

fn dedupe(values: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    values.retain(|value| {
        let trimmed = value.trim();
        !trimmed.is_empty() && seen.insert(trimmed.to_string())
    });
    for value in values.iter_mut() {
        *value = value.trim().to_string();
    }
}

/// Base directory for this application's configuration and data.
///
/// `HARDWARESCOPE_PROFILE_DIR` exists for tests and portable runs; the default
/// follows the XDG directories.
pub fn profile_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("HARDWARESCOPE_PROFILE_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("dev", "HardwareScope", "HardwareScope")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".hardwarescope"))
}

pub fn settings_path() -> PathBuf {
    profile_dir().join("settings.json")
}

pub fn database_path() -> PathBuf {
    profile_dir().join("hardwarescope.sqlite3")
}

/// Advisory lock identifying the single owner of this profile.
pub fn profile_lock_path() -> PathBuf {
    profile_dir().join("hardwarescope.lock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe() {
        let settings = Settings::default();
        assert!(!settings.recording_enabled);
        assert_eq!(settings.sampling_interval_ms, 1000);
        assert_eq!(settings.gpu_policy, GpuPollingPolicy::Conservative);
        assert!(settings.report_redact);
    }

    #[test]
    fn validation_bounds_untrusted_values() {
        let mut settings = Settings {
            sampling_interval_ms: 0,
            process_interval_ticks: 0,
            gpu_interval_ticks: 999,
            history_window_points: usize::MAX,
            recording_retention_days: 0,
            benchmark_max_duration_s: 10_000,
            benchmark_max_file_mb: 0,
            ..Settings::default()
        };
        settings.validate();
        assert_eq!(settings.sampling_interval_ms, 250);
        assert_eq!(settings.process_interval_ticks, 1);
        assert_eq!(settings.gpu_interval_ticks, 30);
        assert_eq!(settings.history_window_points, 7200);
        assert_eq!(settings.recording_retention_days, 1);
        assert_eq!(settings.benchmark_max_duration_s, 120);
        assert_eq!(settings.benchmark_max_file_mb, 1);
    }

    #[test]
    fn round_trip_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings {
            theme: ThemePreference::Light,
            language: Language::Romanian,
            favorite_sensors: vec!["coretemp:x".to_string()],
            ..Settings::default()
        };
        settings.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn corrupt_settings_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        std::fs::write(&path, "").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
    }

    #[test]
    fn invalid_persisted_values_are_clamped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"sampling_interval_ms": 1, "history_window_points": 99999999}"#,
        )
        .unwrap();
        let loaded = Settings::load_from(&path);
        assert_eq!(loaded.sampling_interval_ms, 250);
        assert_eq!(loaded.history_window_points, 7200);
    }

    #[test]
    fn duplicate_sensor_entries_are_removed() {
        let mut settings = Settings {
            favorite_sensors: vec![" a ".into(), "a".into(), "".into(), "b".into()],
            ..Settings::default()
        };
        settings.validate();
        assert_eq!(
            settings.favorite_sensors,
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn dashboard_defaults_and_validation() {
        let mut settings = Settings::default();
        assert_eq!(settings.dashboard_cards.len(), DashboardCard::ALL.len());
        settings.dashboard_cards = vec![
            DashboardCard::CpuUsage,
            DashboardCard::CpuUsage,
            DashboardCard::Network,
        ];
        settings.dashboard_pinned = vec![DashboardCard::Battery, DashboardCard::Network];
        settings.validate();
        assert_eq!(
            settings.dashboard_cards,
            vec![DashboardCard::CpuUsage, DashboardCard::Network]
        );
        assert_eq!(settings.dashboard_pinned, vec![DashboardCard::Network]);
    }

    #[test]
    fn workspace_templates_are_seeded_and_migrated() {
        let settings = Settings::default();
        assert_eq!(settings.workspaces.len(), 6);
        assert_eq!(settings.workspaces[0].name, "General monitoring");
        assert_eq!(settings.workspaces[0].cards, settings.dashboard_cards);

        // An existing 0.3/0.4-era profile has no workspaces field: its custom
        // dashboard becomes the first workspace.
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value.as_object_mut().unwrap().remove("workspaces");
        value.as_object_mut().unwrap().remove("active_workspace");
        value["dashboard_cards"] = serde_json::json!(["network"]);
        let mut migrated: Settings = serde_json::from_value(value).unwrap();
        migrated.validate();
        assert_eq!(migrated.workspaces[0].cards, vec![DashboardCard::Network]);

        // Duplicate names become unique and the active index is clamped.
        migrated.workspaces.push(migrated.workspaces[0].clone());
        migrated.active_workspace = 999;
        migrated.validate();
        assert!(migrated.workspaces.last().unwrap().name.ends_with("(2)"));
        assert!(migrated.active_workspace < migrated.workspaces.len());
    }

    #[test]
    fn chart_windows_cover_documented_ranges() {
        assert_eq!(ChartWindow::S30.seconds(), 30);
        assert_eq!(ChartWindow::M5.seconds(), 300);
        assert_eq!(ChartWindow::H1.seconds(), 3600);
        assert_eq!(ChartWindow::S30.next(), ChartWindow::S60);
        assert_eq!(ChartWindow::H1.next(), ChartWindow::S30);
    }

    #[test]
    fn theme_resolution() {
        assert_eq!(ThemePreference::Dark.resolve(false), ResolvedTheme::Dark);
        assert_eq!(ThemePreference::Light.resolve(true), ResolvedTheme::Light);
        assert_eq!(ThemePreference::System.resolve(true), ResolvedTheme::Dark);
        assert_eq!(ThemePreference::System.resolve(false), ResolvedTheme::Light);
    }

    #[test]
    fn temperature_conversion() {
        assert_eq!(TemperatureUnit::Celsius.convert(42.0), 42.0);
        assert!((TemperatureUnit::Fahrenheit.convert(0.0) - 32.0).abs() < 1e-9);
        assert!((TemperatureUnit::Fahrenheit.convert(100.0) - 212.0).abs() < 1e-9);
    }

    #[test]
    fn language_cycles() {
        assert_eq!(Language::English.next(), Language::Romanian);
        assert_eq!(Language::Romanian.next(), Language::English);
        assert_eq!(Language::Romanian.code(), "ro");
    }

    #[test]
    fn concurrent_saves_leave_valid_settings_and_no_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut handles = Vec::new();
        for index in 0..8u64 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let settings = Settings {
                    sampling_interval_ms: 250 + index * 250,
                    ..Settings::default()
                };
                settings.save_to(&path).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let loaded = Settings::load_from(&path);
        assert!((250..=2000).contains(&loaded.sampling_interval_ms));
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }

    #[test]
    fn failed_save_preserves_existing_settings() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel = dir.path().join("sentinel.txt");
        std::fs::write(&sentinel, b"keep").unwrap();
        // A directory as destination makes the final rename fail.
        let target = dir.path().join("settings-dir");
        std::fs::create_dir(&target).unwrap();
        assert!(Settings::default().save_to(&target).is_err());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
        let temp_leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(temp_leftovers, 0);
    }

    #[cfg(unix)]
    #[test]
    fn save_replaces_a_symlink_instead_of_writing_through_it() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.json");
        std::fs::write(&victim, b"original").unwrap();
        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        Settings::default().save_to(&link).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"original");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_file()
        );
    }
}
