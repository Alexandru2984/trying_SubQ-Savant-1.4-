//! Desktop Comparison workspace state.
//!
//! Compares the latest two persisted revisions of every behavioral profile and
//! the latest two configuration snapshots. Queries run on a worker thread
//! against a read-only database; the GUI renders finished results only and
//! discards late ones by generation.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use hardwarescope::bench_suite::{Incompatibility, RunComparison, compare_runs};
use hardwarescope::configuration::ConfigurationDiff;
use hardwarescope::diagnosis::{self, EvidenceDiagnosis, EvidenceInput};
use hardwarescope::model::snapshot::Snapshot;
use hardwarescope::model::unix_millis as now_ms;
use hardwarescope::profile::{BehavioralProfile, ProfileComparison, ProfileKey};
use hardwarescope::storage::{ConfigurationSnapshotRow, Storage};

/// Age after which displayed data is marked stale.
pub const STALE_AFTER_MS: u64 = 60_000;
/// Maximum profile keys compared.
pub const MAX_ENTRIES: u32 = 100;

/// Visible workspace state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ComparisonState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

/// One profile comparison between two revisions.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparisonEntry {
    pub key: ProfileKey,
    pub baseline: BehavioralProfile,
    pub candidate: BehavioralProfile,
    pub comparison: ProfileComparison,
}

/// Configuration snapshot pair and its deterministic diff.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigurationComparison {
    pub from: ConfigurationSnapshotRow,
    pub to: ConfigurationSnapshotRow,
    pub diff: ConfigurationDiff,
}

/// Two stored benchmark runs of the same workload.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchmarkComparisonEntry {
    pub workload: String,
    pub baseline_at_ms: u64,
    pub candidate_at_ms: u64,
    pub comparison: Result<RunComparison, Incompatibility>,
}

/// Completed query data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComparisonData {
    pub profiles: Vec<ComparisonEntry>,
    pub configuration: Option<ConfigurationComparison>,
    pub benchmarks: Vec<BenchmarkComparisonEntry>,
    pub findings: Vec<EvidenceDiagnosis>,
    pub generated_at_ms: u64,
}

/// Which comparison is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ComparisonView {
    #[default]
    Profiles,
    Configuration,
    Benchmarks,
    Findings,
}

impl ComparisonView {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Profiles => "profiles",
            Self::Configuration => "configuration",
            Self::Benchmarks => "benchmarks",
            Self::Findings => "findings",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Profiles => Self::Configuration,
            Self::Configuration => Self::Benchmarks,
            Self::Benchmarks => Self::Findings,
            Self::Findings => Self::Profiles,
        }
    }
}

/// Optional narrowing of the profile comparison list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComparisonFilter {
    /// Show only comparisons that are incompatible.
    pub incompatible_only: bool,
}

impl ComparisonFilter {
    pub fn matches(&self, entry: &ComparisonEntry) -> bool {
        !self.incompatible_only || !entry.comparison.compatible
    }

    pub fn matches_benchmark(&self, entry: &BenchmarkComparisonEntry) -> bool {
        !self.incompatible_only || entry.comparison.is_err()
    }
}

/// Comparison workspace state.
#[derive(Default)]
pub struct ComparisonUi {
    pub state: ComparisonState,
    pub data: ComparisonData,
    pub loaded_at_ms: u64,
    pub selected: Option<ProfileKey>,
    pub view: ComparisonView,
    pub filter: ComparisonFilter,
    pending: Option<Receiver<Result<ComparisonData, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    last_database: Option<PathBuf>,
}

impl ComparisonUi {
    pub fn request(&mut self, database_path: PathBuf) {
        if self.last_database.as_ref() == Some(&database_path)
            && matches!(
                self.state,
                ComparisonState::Loading | ComparisonState::Ready
            )
        {
            return;
        }
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        let (sender, receiver) = channel();
        self.pending = Some(receiver);
        self.state = ComparisonState::Loading;
        self.last_database = Some(database_path.clone());
        std::thread::spawn(move || {
            let result = load(&database_path, &cancel);
            let _ = (generation, sender.send(result));
        });
    }

    pub fn refresh(&mut self) {
        self.state = ComparisonState::Idle;
        if let Some(path) = self.last_database.clone() {
            self.request(path);
        }
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pending = None;
        self.state = ComparisonState::Idle;
    }

    pub fn select(&mut self, key: &ProfileKey) {
        self.selected = Some(key.clone());
    }

    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(data)) => {
                self.pending = None;
                self.loaded_at_ms = now_ms();
                self.state = if data.profiles.is_empty() && data.configuration.is_none() {
                    ComparisonState::Empty
                } else {
                    ComparisonState::Ready
                };
                let selection_missing = self
                    .selected
                    .as_ref()
                    .map(|selected| !data.profiles.iter().any(|entry| &entry.key == selected))
                    .unwrap_or(true);
                if selection_missing {
                    self.selected = data.profiles.first().map(|entry| entry.key.clone());
                }
                self.data = data;
                true
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.state = ComparisonState::Failed(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.state = ComparisonState::Failed("the comparison query worker exited".into());
                true
            }
        }
    }

    pub fn is_stale(&self) -> bool {
        self.loaded_at_ms > 0
            && self.state == ComparisonState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }

    pub fn visible_matching(&self, search: &str) -> Vec<&ComparisonEntry> {
        let needle = search.trim().to_ascii_lowercase();
        self.data
            .profiles
            .iter()
            .filter(|entry| {
                self.filter.matches(entry)
                    && (needle.is_empty()
                        || entry.key.label().to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }

    pub fn selected_entry(&self) -> Option<&ComparisonEntry> {
        let selected = self.selected.as_ref()?;
        self.data
            .profiles
            .iter()
            .find(|entry| &entry.key == selected)
    }

    pub fn compatible_count(&self) -> usize {
        self.data
            .profiles
            .iter()
            .filter(|entry| entry.comparison.compatible)
            .count()
    }

    pub fn incompatible_count(&self) -> usize {
        self.data.profiles.len() - self.compatible_count()
    }
}

/// Synchronous read-only query used by the worker thread (and tests).
pub fn load(database_path: &Path, cancel: &AtomicBool) -> Result<ComparisonData, String> {
    let storage = Storage::open_read_only(database_path).map_err(|error| error.to_string())?;
    let keys = storage
        .behavioral_profile_keys(MAX_ENTRIES)
        .map_err(|error| error.to_string())?;
    let mut profiles = Vec::new();
    let mut profile_documents = Vec::new();
    for key in keys {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let revisions = storage
            .behavioral_profile_revisions(&key, 2)
            .map_err(|error| error.to_string())?;
        let mut loaded = Vec::new();
        for revision in revisions {
            if let Some(profile) = storage
                .load_behavioral_profile(revision.id)
                .map_err(|error| error.to_string())?
            {
                loaded.push(profile);
            }
        }
        let (Some(candidate), Some(baseline)) = (loaded.first(), loaded.get(1)) else {
            continue;
        };
        profile_documents.push(baseline.clone());
        profile_documents.push(candidate.clone());
        profiles.push(ComparisonEntry {
            key,
            baseline: baseline.clone(),
            candidate: candidate.clone(),
            comparison: baseline.compare(candidate),
        });
    }
    let configuration = {
        let rows = storage
            .configuration_snapshots(2)
            .map_err(|error| error.to_string())?;
        if rows.len() == 2 {
            storage
                .configuration_diff(rows[1].id, rows[0].id)
                .map_err(|error| error.to_string())?
                .map(|diff| ConfigurationComparison {
                    from: rows[1].clone(),
                    to: rows[0].clone(),
                    diff,
                })
        } else {
            None
        }
    };
    let findings = diagnosis::evaluate(&EvidenceInput::new(
        &Snapshot::default(),
        &profile_documents,
    ))
    .findings;
    let benchmarks = benchmark_comparisons(&storage);
    Ok(ComparisonData {
        profiles,
        configuration,
        benchmarks,
        findings,
        generated_at_ms: now_ms(),
    })
}

/// Newest compatible-or-not pair per workload from stored benchmark results.
fn benchmark_comparisons(storage: &Storage) -> Vec<BenchmarkComparisonEntry> {
    use std::collections::BTreeMap;

    use hardwarescope::bench_suite::ComparableRun;
    use hardwarescope::benchmark::BenchmarkResult;

    let mut by_workload: BTreeMap<String, Vec<(u64, ComparableRun)>> = BTreeMap::new();
    for row in storage.recent_benchmarks(100).unwrap_or_default() {
        let Ok(result) = serde_json::from_str::<BenchmarkResult>(&row.result_json) else {
            continue;
        };
        let Some(run) = crate::ui::page_helpers::comparable_run(&result) else {
            continue;
        };
        by_workload
            .entry(run.workload.to_string())
            .or_default()
            .push((row.created_at_ms, run));
    }
    let mut entries = Vec::new();
    for (workload, mut runs) in by_workload {
        runs.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        if runs.len() < 2 {
            continue;
        }
        let (candidate_at, candidate) = runs[0].clone();
        let (baseline_at, baseline) = runs[1].clone();
        entries.push(BenchmarkComparisonEntry {
            workload,
            baseline_at_ms: baseline_at,
            candidate_at_ms: candidate_at,
            comparison: compare_runs(&baseline, &candidate),
        });
    }
    entries.truncate(50);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::profile::{PowerContext, ProfileObservation, WorkloadContext};
    use tempfile::TempDir;

    fn key(metric: &str) -> ProfileKey {
        ProfileKey::new(
            "cpu:package:0",
            metric,
            "celsius",
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        )
    }

    fn saved(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("history.sqlite3");
        let storage = Storage::open(&path).unwrap();
        for metric in ["cpu.temperature", "gpu.temperature"] {
            let mut previous = None;
            for base in [50.0, 60.0] {
                let observations: Vec<ProfileObservation> = (0..60)
                    .map(|index| {
                        ProfileObservation::new(index * 1_000, Some(base + (index % 5) as f64))
                    })
                    .collect();
                let profile =
                    BehavioralProfile::build(key(metric), &observations, previous.as_ref());
                storage.save_behavioral_profile(&profile).unwrap();
                previous = Some(profile);
            }
        }
        path
    }

    #[test]
    fn load_compares_latest_two_revisions_per_key() {
        let directory = TempDir::new().unwrap();
        let path = saved(&directory);
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(data.profiles.len(), 2);
        let entry = &data.profiles[0];
        assert_eq!(entry.baseline.revision, 1);
        assert_eq!(entry.candidate.revision, 2);
        assert!(entry.comparison.compatible);
        assert!(entry.comparison.median_delta.unwrap() > 0.0);
        assert!(data.configuration.is_none());
    }

    #[test]
    fn filters_and_counts_are_explicit() {
        let directory = TempDir::new().unwrap();
        let path = saved(&directory);
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        let ui = ComparisonUi {
            state: ComparisonState::Ready,
            data,
            ..ComparisonUi::default()
        };
        assert_eq!(ui.compatible_count(), 2);
        assert_eq!(ui.incompatible_count(), 0);
        assert_eq!(ui.visible_matching("").len(), 2);
        assert_eq!(ui.visible_matching("gpu").len(), 1);
        assert_eq!(ui.view.slug(), "profiles");
        assert_eq!(ui.view.next().slug(), "configuration");
    }

    #[test]
    fn worker_updates_state_and_reports_missing_database() {
        let directory = TempDir::new().unwrap();
        let path = saved(&directory);
        let mut ui = ComparisonUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, ComparisonState::Ready);
        assert!(ui.selected.is_some());

        let mut missing = ComparisonUi::default();
        missing.request(directory.path().join("absent.sqlite3"));
        for _ in 0..200 {
            if missing.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(missing.state, ComparisonState::Failed(_)));
    }

    #[test]
    fn load_includes_benchmark_pairs_and_diagnostic_findings() {
        use hardwarescope::benchmark::{BenchmarkResult, Workload};

        let directory = TempDir::new().unwrap();
        let path = saved(&directory);
        {
            let storage = Storage::open(&path).unwrap();
            for (index, throughput) in [100.0, 80.0].iter().enumerate() {
                let result: BenchmarkResult = serde_json::from_value(serde_json::json!({
                    "workload": serde_json::to_value(Workload::CpuInteger).unwrap(),
                    "started_at_ms": 1_000,
                    "duration_ms": 100,
                    "threads": 1,
                    "operations": 100,
                    "operation_unit": "ops/s",
                    "throughput_ops_per_sec": throughput,
                    "workload_parameters": "{}",
                    "adapter_class": "cpu",
                    "cancelled": false,
                    "error": null,
                    "notes": [],
                    "cpu_model": null,
                    "app_version": "test",
                }))
                .unwrap();
                let json = serde_json::to_string(&result).unwrap();
                storage
                    .save_benchmark(1_000 + index as u64, "cpu_integer", "{}", &json)
                    .unwrap();
            }
        }
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(data.benchmarks.len(), 1);
        let comparison = data.benchmarks[0].comparison.as_ref().unwrap();
        assert!(comparison.percent < 0.0);
        assert!(
            !data.findings.is_empty(),
            "temperature drift yields a diagnostic finding"
        );
        assert!(
            data.findings
                .iter()
                .all(|finding| !finding.candidate.confirmed)
        );
    }

    #[test]
    fn empty_database_is_an_explicit_empty_state() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("empty.sqlite3");
        Storage::open(&path).unwrap();
        let mut ui = ComparisonUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, ComparisonState::Empty);
    }
}
