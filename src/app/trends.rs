//! Desktop Health Trends state.
//!
//! Reuses the bounded Behavioral Profiles query and adds trend-specific
//! filtering. Queries run on a worker thread against a read-only database; the
//! GUI only renders finished results and late results are discarded by
//! generation.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use hardwarescope::profile::ProfileKey;
use hardwarescope::trends::{TrendDirection, TrendState};

use super::profiles::{ProfileEntry, keep_selection, load};
use super::query::{Polled, Query};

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
    pub query: Query<Vec<ProfileEntry>>,
    pub entries: Vec<ProfileEntry>,
    pub selected: Option<ProfileKey>,
    pub filter: TrendsFilter,
}

impl TrendsUi {
    pub fn request(&mut self, database: PathBuf) {
        self.query.request(database, load_entries);
    }

    pub fn refresh(&mut self) {
        self.query.refresh(load_entries);
    }

    /// Take a finished background result. Returns true when the UI changed.
    pub fn poll(&mut self) -> bool {
        match self.query.poll(Vec::is_empty) {
            Polled::Unchanged => return false,
            Polled::Failed => {}
            Polled::Loaded(entries) => {
                keep_selection(&mut self.selected, entries.iter().map(|entry| &entry.key));
                self.entries = entries;
            }
        }
        true
    }

    pub fn select(&mut self, key: &ProfileKey) {
        self.selected = Some(key.clone());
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

fn load_entries(database: &Path, cancel: &AtomicBool) -> Result<Vec<ProfileEntry>, String> {
    load(database, cancel).map(|data| data.entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::query::QueryState;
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
        assert_eq!(ui.query.state, QueryState::Ready);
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
        assert_eq!(ui.query.state, QueryState::Empty);

        let mut missing = TrendsUi::default();
        missing.request(directory.path().join("absent.sqlite3"));
        for _ in 0..200 {
            if missing.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(missing.query.state, QueryState::Failed(_)));
    }
}
