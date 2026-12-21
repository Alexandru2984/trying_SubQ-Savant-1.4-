//! Desktop Behavioral Profiles state.
//!
//! Queries run on a worker thread against a read-only SQLite connection; the
//! GUI only renders finished results. A newer request cancels the previous one
//! and late results are discarded by generation.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use hardwarescope::model::unix_millis as now_ms;
use hardwarescope::profile::{BehavioralProfile, ProfileKey, ProfileLifecycle};
use hardwarescope::storage::Storage;
use hardwarescope::trends::{MetricTrend, TrendState, build_trend};

/// Age after which displayed data is marked stale.
pub const STALE_AFTER_MS: u64 = 60_000;
/// Maximum profile keys loaded into the workspace.
pub const MAX_ENTRIES: u32 = 100;
/// Maximum revisions loaded per key for trend reconstruction.
pub const MAX_TREND_REVISIONS: u32 = 50;

/// Visible workspace state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProfilesState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

/// One profile key with its latest two revisions and derived trend.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileEntry {
    pub key: ProfileKey,
    pub latest: BehavioralProfile,
    pub previous: Option<BehavioralProfile>,
    pub trend: MetricTrend,
}

impl ProfileEntry {
    pub fn comparison(&self) -> Option<hardwarescope::profile::ProfileComparison> {
        self.previous
            .as_ref()
            .map(|previous| previous.compare(&self.latest))
    }
}

/// Completed query data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProfilesData {
    pub entries: Vec<ProfileEntry>,
    pub generated_at_ms: u64,
}

/// User-visible filters. All fields are applied together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfilesFilter {
    pub search: String,
    pub lifecycle: Option<ProfileLifecycle>,
    pub trend: Option<TrendState>,
}

impl ProfilesFilter {
    pub fn matches(&self, entry: &ProfileEntry) -> bool {
        let needle = self.search.trim().to_ascii_lowercase();
        let search_ok = needle.is_empty()
            || entry.key.label().to_ascii_lowercase().contains(&needle)
            || entry
                .latest
                .drift
                .as_ref()
                .map(|drift| drift.explanation.to_ascii_lowercase())
                .unwrap_or_default()
                .contains(&needle);
        let lifecycle_ok = self
            .lifecycle
            .map(|lifecycle| lifecycle == entry.latest.lifecycle)
            .unwrap_or(true);
        let trend_ok = self
            .trend
            .map(|trend| trend == entry.trend.state)
            .unwrap_or(true);
        search_ok && lifecycle_ok && trend_ok
    }

    pub fn is_active(&self) -> bool {
        !self.search.trim().is_empty() || self.lifecycle.is_some() || self.trend.is_some()
    }
}

/// Behavioral Profiles workspace state.
#[derive(Default)]
pub struct ProfilesUi {
    pub state: ProfilesState,
    pub data: ProfilesData,
    pub loaded_at_ms: u64,
    pub selected: Option<ProfileKey>,
    pub filter: ProfilesFilter,
    pending: Option<Receiver<Result<ProfilesData, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    last_database: Option<PathBuf>,
}

impl ProfilesUi {
    /// Request a refresh on a worker thread. Repeated requests for the same
    /// database while loading or ready are ignored.
    pub fn request(&mut self, database_path: PathBuf) {
        if self.last_database.as_ref() == Some(&database_path)
            && matches!(self.state, ProfilesState::Loading | ProfilesState::Ready)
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
        self.state = ProfilesState::Loading;
        self.last_database = Some(database_path.clone());
        std::thread::spawn(move || {
            let result = load(&database_path, &cancel);
            let _ = (generation, sender.send(result));
        });
    }

    pub fn refresh(&mut self) {
        self.state = ProfilesState::Idle;
        if let Some(path) = self.last_database.clone() {
            self.request(path);
        }
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pending = None;
        self.state = ProfilesState::Idle;
    }

    /// Select one key; details are already in memory.
    pub fn select(&mut self, key: &ProfileKey) {
        self.selected = Some(key.clone());
    }

    /// Drain a finished background result. Returns true when the UI changed.
    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(data)) => {
                self.pending = None;
                self.loaded_at_ms = now_ms();
                self.state = if data.entries.is_empty() {
                    ProfilesState::Empty
                } else {
                    ProfilesState::Ready
                };
                let selection_missing = self
                    .selected
                    .as_ref()
                    .map(|selected| !data.entries.iter().any(|entry| &entry.key == selected))
                    .unwrap_or(true);
                if selection_missing {
                    self.selected = data.entries.first().map(|entry| entry.key.clone());
                }
                self.data = data;
                true
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.state = ProfilesState::Failed(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.state = ProfilesState::Failed("the profile query worker exited".into());
                true
            }
        }
    }

    pub fn is_stale(&self) -> bool {
        self.loaded_at_ms > 0
            && self.state == ProfilesState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }

    #[cfg(test)]
    pub fn visible(&self) -> Vec<&ProfileEntry> {
        self.visible_matching(&self.filter.search)
    }

    /// Entries matching the persisted filters plus an explicit search text
    /// (the global search field is owned by the shell).
    pub fn visible_matching(&self, search: &str) -> Vec<&ProfileEntry> {
        let filter = ProfilesFilter {
            search: search.to_string(),
            ..self.filter.clone()
        };
        self.data
            .entries
            .iter()
            .filter(|entry| filter.matches(entry))
            .collect()
    }

    pub fn selected_entry(&self) -> Option<&ProfileEntry> {
        let selected = self.selected.as_ref()?;
        self.data
            .entries
            .iter()
            .find(|entry| &entry.key == selected)
    }

    /// Number of entries hidden by the current filter.
    #[cfg(test)]
    pub fn hidden_count(&self) -> usize {
        self.data.entries.len().saturating_sub(self.visible().len())
    }
}

/// Synchronous read-only query used by the worker thread (and tests).
pub fn load(database_path: &Path, cancel: &AtomicBool) -> Result<ProfilesData, String> {
    let storage = Storage::open_read_only(database_path).map_err(|error| error.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    let keys = storage
        .behavioral_profile_keys(MAX_ENTRIES)
        .map_err(|error| error.to_string())?;
    let configuration_diff = {
        let rows = storage.configuration_snapshots(2).unwrap_or_default();
        if rows.len() == 2 {
            storage
                .configuration_diff(rows[1].id, rows[0].id)
                .unwrap_or(None)
        } else {
            None
        }
    };
    let mut entries = Vec::new();
    for key in keys {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let revisions = storage
            .behavioral_profile_revisions(&key, MAX_TREND_REVISIONS)
            .map_err(|error| error.to_string())?;
        let mut profiles = Vec::new();
        for revision in revisions {
            match storage.load_behavioral_profile(revision.id) {
                Ok(Some(profile)) => profiles.push(profile),
                Ok(None) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        let Some(latest) = profiles.first().cloned() else {
            continue;
        };
        let previous = profiles.get(1).cloned();
        let trend = build_trend(&key, &profiles, configuration_diff.as_ref());
        entries.push(ProfileEntry {
            key,
            latest,
            previous,
            trend,
        });
    }
    Ok(ProfilesData {
        entries,
        generated_at_ms: now_ms(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::profile::{PowerContext, ProfileObservation, WorkloadContext};
    use tempfile::TempDir;

    fn key() -> ProfileKey {
        ProfileKey::new(
            "cpu:package:0",
            "cpu.temperature",
            "celsius",
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        )
    }

    fn observations(base: f64) -> Vec<ProfileObservation> {
        (0..60)
            .map(|index| ProfileObservation::new(index * 1_000, Some(base + (index % 5) as f64)))
            .collect()
    }

    fn seeded(directory: &TempDir, revisions: usize) -> PathBuf {
        let path = directory.path().join("history.sqlite3");
        let storage = Storage::open(&path).unwrap();
        let mut profiles: Vec<BehavioralProfile> = Vec::new();
        for index in 0..revisions {
            let offset = if index == 0 { 0.0 } else { 40.0 };
            let profile =
                BehavioralProfile::build(key(), &observations(50.0 + offset), profiles.last());
            profiles.push(profile);
        }
        for profile in &profiles {
            storage.save_behavioral_profile(profile).unwrap();
        }
        path
    }

    #[test]
    fn load_reads_latest_two_revisions_and_a_trend() {
        let directory = TempDir::new().unwrap();
        let path = seeded(&directory, 4);
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(data.entries.len(), 1);
        let entry = &data.entries[0];
        assert_eq!(entry.latest.revision, 4);
        assert_eq!(entry.previous.as_ref().unwrap().revision, 3);
        assert_eq!(entry.trend.points.len(), 4);
        assert_eq!(entry.trend.state, TrendState::PersistentChange);
        assert!(entry.comparison().unwrap().compatible);
    }

    #[test]
    fn empty_database_is_an_explicit_empty_state() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("empty.sqlite3");
        Storage::open(&path).unwrap();
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        assert!(data.entries.is_empty());
    }

    #[test]
    fn missing_database_is_an_explicit_error() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("absent.sqlite3");
        assert!(load(&path, &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn cancelled_query_does_not_return_partial_data() {
        let directory = TempDir::new().unwrap();
        let path = seeded(&directory, 2);
        let cancel = AtomicBool::new(true);
        assert!(load(&path, &cancel).is_err());
    }

    #[test]
    fn filters_narrow_by_search_lifecycle_and_trend() {
        let directory = TempDir::new().unwrap();
        let path = seeded(&directory, 4);
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        let mut ui = ProfilesUi {
            state: ProfilesState::Ready,
            data,
            ..ProfilesUi::default()
        };
        assert_eq!(ui.visible().len(), 1);
        ui.filter.search = "temperature".into();
        assert_eq!(ui.visible().len(), 1);
        ui.filter.search = "no-such-metric".into();
        assert!(ui.visible().is_empty());
        assert_eq!(ui.hidden_count(), 1);
        ui.filter.search.clear();
        ui.filter.lifecycle = Some(ProfileLifecycle::Invalidated);
        assert!(ui.visible().is_empty());
        ui.filter.lifecycle = None;
        ui.filter.trend = Some(TrendState::PersistentChange);
        assert_eq!(ui.visible().len(), 1);
        ui.filter.trend = Some(TrendState::Stable);
        assert!(ui.visible().is_empty());
        assert!(ui.filter.is_active());
    }

    #[test]
    fn worker_updates_state_and_selection() {
        let directory = TempDir::new().unwrap();
        let path = seeded(&directory, 2);
        let mut ui = ProfilesUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, ProfilesState::Ready);
        assert_eq!(ui.selected.as_ref(), Some(&key()));
        assert!(ui.selected_entry().is_some());
    }
}
