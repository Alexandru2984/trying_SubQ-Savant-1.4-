//! Desktop Energy workspace state over persisted power/energy observations.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use hardwarescope::storage::{EnergyObservationRow, Storage};

use super::query::{Polled, Query};

pub const MAX_ROWS: u32 = 500;

#[derive(Default)]
pub struct EnergyUi {
    pub query: Query<Vec<EnergyObservationRow>>,
    pub rows: Vec<EnergyObservationRow>,
    /// Domain-kind filter; `None` shows every domain.
    pub domain: Option<String>,
}

impl EnergyUi {
    pub fn request(&mut self, database: PathBuf) {
        self.query.request(database, load);
    }

    pub fn refresh(&mut self) {
        self.query.refresh(load);
    }

    /// Take a finished background result. Returns true when the UI changed.
    pub fn poll(&mut self) -> bool {
        match self.query.poll(Vec::is_empty) {
            Polled::Unchanged => return false,
            Polled::Failed => {}
            Polled::Loaded(rows) => self.rows = rows,
        }
        true
    }

    pub fn visible(&self) -> Vec<&EnergyObservationRow> {
        self.rows
            .iter()
            .filter(|row| {
                self.domain
                    .as_ref()
                    .is_none_or(|domain| row.domain.starts_with(domain))
            })
            .collect()
    }

    /// Distinct domain kinds in the loaded window, sorted.
    pub fn domains(&self) -> Vec<String> {
        let mut domains: Vec<String> = self
            .rows
            .iter()
            .map(|row| {
                row.domain
                    .split(':')
                    .next()
                    .unwrap_or(&row.domain)
                    .to_string()
            })
            .collect();
        domains.sort();
        domains.dedup();
        domains
    }
}

/// Synchronous bounded query for the worker thread and tests.
pub fn load(
    database_path: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<Vec<EnergyObservationRow>, String> {
    let storage = Storage::open_read_only(database_path).map_err(|error| error.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    storage
        .energy_observations(None, MAX_ROWS)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::query::QueryState;
    use hardwarescope::energy::cpu_power_measurements;
    use hardwarescope::model::snapshot::PowerDomainSample;
    use tempfile::TempDir;

    fn database(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("history.sqlite3");
        let storage = Storage::open(&path).unwrap();
        let domains = [PowerDomainSample {
            id: "intel-rapl:0".into(),
            name: "package-0".into(),
            availability: hardwarescope::model::availability::Availability::Available,
            energy_joules_total: Some(100.0),
            average_power_w: Some(10.0),
            max_energy_range_j: Some(1_000.0),
        }];
        storage
            .save_energy_measurements(&cpu_power_measurements(&domains, 5_000))
            .unwrap();
        path
    }

    #[test]
    fn worker_loads_and_filters_domains() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut ui = EnergyUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.query.state, QueryState::Ready);
        assert_eq!(ui.rows.len(), 2);
        let domains = ui.domains();
        assert_eq!(domains, vec!["cpu_package".to_string()]);
        ui.domain = Some("cpu_package".into());
        assert_eq!(ui.visible().len(), 2);
        ui.domain = Some("gpu".into());
        assert!(ui.visible().is_empty());
        ui.domain = None;
        assert_eq!(ui.visible().len(), 2);
    }

    #[test]
    fn missing_and_empty_databases_are_explicit() {
        let directory = TempDir::new().unwrap();
        let mut missing = EnergyUi::default();
        missing.request(directory.path().join("absent.sqlite3"));
        for _ in 0..200 {
            if missing.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(missing.query.state, QueryState::Failed(_)));

        let empty_path = directory.path().join("empty.sqlite3");
        Storage::open(&empty_path).unwrap();
        let mut empty = EnergyUi::default();
        empty.request(empty_path);
        for _ in 0..200 {
            if empty.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(empty.query.state, QueryState::Empty);
    }
}
