//! Desktop Battery Analytics state.
//!
//! A bounded worker query loads persisted battery measurements and composes
//! [`BatteryAnalyticsReport`]. The GUI renders only finished results; late
//! results are discarded by generation.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use hardwarescope::energy_profile::{BatteryAnalyticsReport, battery_analytics};
use hardwarescope::model::unix_millis as now_ms;
use hardwarescope::storage::Storage;

#[allow(dead_code)] // used by the pending Battery Analytics panel
pub const STALE_AFTER_MS: u64 = 60_000;
pub const MAX_OBSERVATIONS: u32 = 500;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum BatteryState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

#[derive(Default)]
pub struct BatteryUi {
    pub state: BatteryState,
    pub report: Option<BatteryAnalyticsReport>,
    pub loaded_at_ms: u64,
    pending: Option<Receiver<Result<Option<BatteryAnalyticsReport>, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    last_database: Option<PathBuf>,
}

impl BatteryUi {
    pub fn request(&mut self, database_path: PathBuf) {
        if self.last_database.as_ref() == Some(&database_path)
            && matches!(self.state, BatteryState::Loading | BatteryState::Ready)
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
        self.state = BatteryState::Loading;
        self.last_database = Some(database_path.clone());
        std::thread::spawn(move || {
            let result = load(&database_path, &cancel);
            let _ = (generation, sender.send(result));
        });
    }

    #[allow(dead_code)]
    pub fn refresh(&mut self) {
        self.state = BatteryState::Idle;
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
        self.state = BatteryState::Idle;
    }

    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(Some(report))) => {
                self.pending = None;
                self.loaded_at_ms = now_ms();
                self.report = Some(report);
                self.state = BatteryState::Ready;
                true
            }
            Ok(Ok(None)) => {
                self.pending = None;
                self.loaded_at_ms = now_ms();
                self.report = None;
                self.state = BatteryState::Empty;
                true
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.state = BatteryState::Failed(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.state = BatteryState::Failed("the battery query worker exited".into());
                true
            }
        }
    }

    #[allow(dead_code)]
    pub fn is_stale(&self) -> bool {
        self.loaded_at_ms > 0
            && self.state == BatteryState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }
}

/// Bounded synchronous query for the worker thread and tests.
///
/// Charge/discharge windows need live battery samples, so the persisted query
/// reports capacity and runtime evidence only.
pub fn load(
    database_path: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<Option<BatteryAnalyticsReport>, String> {
    let storage = Storage::open_read_only(database_path).map_err(|error| error.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    let rows = storage
        .energy_observations(MAX_OBSERVATIONS)
        .map_err(|error| error.to_string())?;
    let mut measurements = Vec::new();
    for row in rows {
        match storage.load_energy_measurement(row.id) {
            Ok(Some(measurement)) => measurements.push(measurement),
            Ok(None) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let has_battery = measurements
        .iter()
        .any(|measurement| measurement.domain.kind == hardwarescope::energy::DomainKind::Battery);
    if !has_battery {
        return Ok(None);
    }
    Ok(Some(battery_analytics(&measurements, &[], 60_000)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::energy::{
        EnergyUnit, Measurement, MeasurementDomain, MeasurementKind, MeasurementProvenance,
    };
    use tempfile::TempDir;

    fn database(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("history.sqlite3");
        let storage = Storage::open(&path).unwrap();
        let domain = MeasurementDomain::battery("BAT0");
        let provenance = MeasurementProvenance::new("power_supply", "sysfs", Some("BAT0"));
        let mut measurements = Vec::new();
        for (at, full) in [(1_000, 50.0), (2_000, 45.0)] {
            measurements.push(
                Measurement::energy_state(
                    domain.clone(),
                    Some(EnergyUnit::WattHours.to_joules(full)),
                    MeasurementKind::BatteryEnergyState,
                    at,
                    provenance.clone(),
                )
                .with_note("Reported full-charge energy"),
            );
            measurements.push(Measurement::power(
                domain.clone(),
                Some(10.0),
                at,
                provenance.clone(),
            ));
        }
        storage.save_energy_measurements(&measurements).unwrap();
        path
    }

    #[test]
    fn worker_loads_battery_analytics() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut ui = BatteryUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, BatteryState::Ready);
        let report = ui.report.unwrap();
        assert_eq!(report.capacity.points.len(), 2);
        assert!((report.capacity.observed_change_percent.unwrap() + 10.0).abs() < 1e-9);
        // Two power observations are not enough for a runtime estimate.
        assert!(report.runtime.is_err());
    }

    #[test]
    fn empty_and_missing_databases_are_explicit() {
        let directory = TempDir::new().unwrap();
        let empty_path = directory.path().join("empty.sqlite3");
        Storage::open(&empty_path).unwrap();
        let mut empty = BatteryUi::default();
        empty.request(empty_path);
        for _ in 0..200 {
            if empty.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(empty.state, BatteryState::Empty);

        let mut missing = BatteryUi::default();
        missing.request(directory.path().join("absent.sqlite3"));
        for _ in 0..200 {
            if missing.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(missing.state, BatteryState::Failed(_)));
    }
}
