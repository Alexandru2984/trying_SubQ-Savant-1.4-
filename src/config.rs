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
    pub temperature_unit: TemperatureUnit,
    pub data_unit: DataUnit,
    /// Number of live history points retained per metric.
    pub history_window_points: usize,
    /// Disk recording is opt-in and off by default.
    pub recording_enabled: bool,
    pub recording_retention_days: u32,
    pub favorite_sensors: Vec<String>,
    pub hidden_sensors: Vec<String>,
    pub alerts: Vec<AlertRule>,
    pub benchmark_max_duration_s: u64,
    pub benchmark_max_file_mb: u64,
    pub report_redact: bool,
    pub sidebar_collapsed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            language: Language::from_system(),
            sampling_interval_ms: 1000,
            process_interval_ticks: 2,
            gpu_interval_ticks: 2,
            gpu_policy: GpuPollingPolicy::Conservative,
            temperature_unit: TemperatureUnit::Celsius,
            data_unit: DataUnit::Binary,
            history_window_points: 900,
            recording_enabled: false,
            recording_retention_days: 7,
            favorite_sensors: Vec::new(),
            hidden_sensors: Vec::new(),
            alerts: Vec::new(),
            benchmark_max_duration_s: 30,
            benchmark_max_file_mb: 256,
            report_redact: true,
            sidebar_collapsed: false,
        }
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
        self.history_window_points = self.history_window_points.clamp(60, 86_400);
        self.recording_retention_days = self.recording_retention_days.clamp(1, 365);
        self.benchmark_max_duration_s = clamp(self.benchmark_max_duration_s, 1, 120);
        self.benchmark_max_file_mb = clamp(self.benchmark_max_file_mb, 1, 1024);
        dedupe(&mut self.favorite_sensors);
        dedupe(&mut self.hidden_sensors);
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
        assert_eq!(settings.history_window_points, 86_400);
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
        assert_eq!(loaded.history_window_points, 86_400);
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
