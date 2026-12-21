//! Desktop Health Trends state.
//!
//! Reuses the bounded Behavioral Profiles query and adds trend-specific
//! filtering. Queries run on a worker thread against a read-only database; the
//! GUI only renders finished results and late results are discarded by
//! generation.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use hardwarescope::model::unix_millis as now_ms;
use hardwarescope::profile::ProfileKey;
use hardwarescope::trends::{TrendDirection, TrendState};

use super::profiles::{ProfileEntry, load};

/// Age after which displayed data is marked stale.
pub const STALE_AFTER_MS: u64 = 60_000;

/// Visible workspace state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TrendsState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

/// Trend filters applied together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrendsFilter {
    pub state: Option<TrendState>,
    pub direction: Option<TrendDirection>,
}

impl TrendsFilter {
    pub fn matches(&self, entry: &ProfileEntry) -> bool {
        let state_ok = self
            .state
            .map(|state| state == entry.trend.state)
            .unwrap_or(true);
        let direction_ok = self
            .direction
            .map(|direction| direction == entry.trend.direction)
            .unwrap_or(true);
        state_ok && direction_ok
    }

    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.state.is_some() || self.direction.is_some()
    }
}

/// Health Trends workspace state.
#[derive(Default)]
pub struct TrendsUi {
    pub state: TrendsState,
    pub entries: Vec<ProfileEntry>,
    pub loaded_at_ms: u64,
    pub selected: Option<ProfileKey>,
    pub filter: TrendsFilter,
    pending: Option<Receiver<Result<Vec<ProfileEntry>, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    last_database: Option<PathBuf>,
}

impl TrendsUi {
    pub fn request(&mut self, database_path: PathBuf) {
        if self.last_database.as_ref() == Some(&database_path)
            && matches!(self.state, TrendsState::Loading | TrendsState::Ready)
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
        self.state = TrendsState::Loading;
        self.last_database = Some(database_path.clone());
        std::thread::spawn(move || {
            let result = load(&database_path, &cancel).map(|data| data.entries);
            let _ = (generation, sender.send(result));
        });
    }

    pub fn refresh(&mut self) {
        self.state = TrendsState::Idle;
        if let Some(path) = self.last_database.clone() {
            self.request(path);
        }
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pending = None;
        self.state = TrendsState::Idle;
    }

    pub fn select(&mut self, key: &ProfileKey) {
        self.selected = Some(key.clone());
    }

    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(entries)) => {
                self.pending = None;
                self.loaded_at_ms = now_ms();
                self.state = if entries.is_empty() {
                    TrendsState::Empty
                } else {
                    TrendsState::Ready
                };
                let selection_missing = self
                    .selected
                    .as_ref()
                    .map(|selected| !entries.iter().any(|entry| &entry.key == selected))
                    .unwrap_or(true);
                if selection_missing {
                    self.selected = entries.first().map(|entry| entry.key.clone());
                }
                self.entries = entries;
                true
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.state = TrendsState::Failed(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.state = TrendsState::Failed("the trend query worker exited".into());
                true
            }
        }
    }

    pub fn is_stale(&self) -> bool {
        self.loaded_at_ms > 0
            && self.state == TrendsState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }

    pub fn visible_matching(&self, search: &str) -> Vec<&ProfileEntry> {
        let needle = search.trim().to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                self.filter.matches(entry)
                    && (needle.is_empty()
                        || entry.key.label().to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }

    pub fn selected_entry(&self) -> Option<&ProfileEntry> {
        let selected = self.selected.as_ref()?;
        self.entries.iter().find(|entry| &entry.key == selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::profile::{
        BehavioralProfile, PowerContext, ProfileObservation, WorkloadContext,
    };
    use hardwarescope::storage::Storage;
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

    fn seeded(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("history.sqlite3");
        let storage = Storage::open(&path).unwrap();
        let mut profiles: Vec<BehavioralProfile> = Vec::new();
        for index in 0..4 {
            let base = if index == 0 { 50.0 } else { 60.0 };
            let observations: Vec<ProfileObservation> = (0..60)
                .map(|sample| {
                    ProfileObservation::new(
                        index as u64 * 60_000 + sample * 1_000,
                        Some(base + (sample % 5) as f64),
                    )
                })
                .collect();
            let profile = BehavioralProfile::build(key(), &observations, profiles.last());
            profiles.push(profile);
        }
        for profile in &profiles {
            storage.save_behavioral_profile(profile).unwrap();
        }
        path
    }

    #[test]
    fn worker_loads_trends_and_selects_the_first_key() {
        let directory = TempDir::new().unwrap();
        let path = seeded(&directory);
        let mut ui = TrendsUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, TrendsState::Ready);
        assert_eq!(ui.selected.as_ref(), Some(&key()));
        let entry = ui.selected_entry().unwrap();
        assert_eq!(entry.trend.state, TrendState::PersistentChange);
        assert_eq!(entry.trend.direction, TrendDirection::Rising);
    }

    #[test]
    fn filters_narrow_by_state_and_direction() {
        let directory = TempDir::new().unwrap();
        let path = seeded(&directory);
        let data = load(&path, &AtomicBool::new(false)).unwrap();
        let ui = TrendsUi {
            state: TrendsState::Ready,
            entries: data.entries,
            ..TrendsUi::default()
        };
        assert_eq!(ui.visible_matching("").len(), 1);
        let mut filter = TrendsFilter {
            state: Some(TrendState::Stable),
            ..Default::default()
        };
        assert!(ui.entries.iter().all(|entry| !filter.matches(entry)));
        filter.state = Some(TrendState::PersistentChange);
        assert!(filter.matches(&ui.entries[0]));
        filter.direction = Some(TrendDirection::Falling);
        assert!(!filter.matches(&ui.entries[0]));
        assert!(filter.is_active());
        assert!(ui.visible_matching("no-such-metric").is_empty());
    }

    #[test]
    fn empty_and_missing_databases_are_explicit() {
        let directory = TempDir::new().unwrap();
        let empty = directory.path().join("empty.sqlite3");
        Storage::open(&empty).unwrap();
        let mut ui = TrendsUi::default();
        ui.request(empty);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, TrendsState::Empty);

        let mut missing = TrendsUi::default();
        missing.request(directory.path().join("absent.sqlite3"));
        for _ in 0..200 {
            if missing.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(missing.state, TrendsState::Failed(_)));
    }
}
