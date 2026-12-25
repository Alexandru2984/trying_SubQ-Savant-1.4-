//! Desktop Energy workspace state over persisted power/energy observations.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use hardwarescope::model::unix_millis as now_ms;
use hardwarescope::storage::{EnergyObservationRow, Storage};

#[allow(dead_code)] // used by the pending Energy workspace panel
pub const STALE_AFTER_MS: u64 = 60_000;
pub const MAX_ROWS: u32 = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum EnergyState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

#[derive(Default)]
pub struct EnergyUi {
    pub state: EnergyState,
    pub rows: Vec<EnergyObservationRow>,
    pub loaded_at_ms: u64,
    /// Domain-kind filter; `None` shows every domain.
    #[allow(dead_code)]
    pub domain: Option<String>,
    #[allow(dead_code)]
    pub search: String,
    pending: Option<Receiver<Result<Vec<EnergyObservationRow>, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    last_database: Option<PathBuf>,
}

impl EnergyUi {
    pub fn request(&mut self, database_path: PathBuf) {
        if self.last_database.as_ref() == Some(&database_path)
            && matches!(self.state, EnergyState::Loading | EnergyState::Ready)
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
        self.state = EnergyState::Loading;
        self.last_database = Some(database_path.clone());
        std::thread::spawn(move || {
            let result = load(&database_path, &cancel);
            let _ = (generation, sender.send(result));
        });
    }

    #[allow(dead_code)]
    pub fn refresh(&mut self) {
        self.state = EnergyState::Idle;
        if let Some(path) = self.last_database.clone() {
            self.request(path);
        }
    }

    #[allow(dead_code)]
    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pending = None;
        self.state = EnergyState::Idle;
    }

    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(rows)) => {
                self.pending = None;
                self.loaded_at_ms = now_ms();
                self.state = if rows.is_empty() {
                    EnergyState::Empty
                } else {
                    EnergyState::Ready
                };
                self.rows = rows;
                true
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.state = EnergyState::Failed(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.state = EnergyState::Failed("the energy query worker exited".into());
                true
            }
        }
    }

    #[allow(dead_code)]
    pub fn is_stale(&self) -> bool {
        self.loaded_at_ms > 0
            && self.state == EnergyState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }

    #[allow(dead_code)]
    pub fn visible(&self) -> Vec<&EnergyObservationRow> {
        let needle = self.search.trim().to_ascii_lowercase();
        self.rows
            .iter()
            .filter(|row| {
                self.domain
                    .as_ref()
                    .map(|domain| row.domain.starts_with(domain))
                    .unwrap_or(true)
                    && (needle.is_empty()
                        || row.domain.to_ascii_lowercase().contains(&needle)
                        || row.source.to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Distinct domain kinds in the loaded window, sorted.
    #[allow(dead_code)]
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
        assert_eq!(ui.state, EnergyState::Ready);
        assert_eq!(ui.rows.len(), 2);
        let domains = ui.domains();
        assert_eq!(domains, vec!["cpu_package".to_string()]);
        ui.domain = Some("cpu_package".into());
        assert_eq!(ui.visible().len(), 2);
        ui.domain = Some("gpu".into());
        assert!(ui.visible().is_empty());
        ui.domain = None;
        ui.search = "powercap".into();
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
        assert!(matches!(missing.state, EnergyState::Failed(_)));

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
        assert_eq!(empty.state, EnergyState::Empty);
    }
}
