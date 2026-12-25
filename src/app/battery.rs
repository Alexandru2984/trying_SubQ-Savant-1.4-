//! Desktop Battery Analytics state.
//!
//! A bounded worker query loads persisted battery measurements and composes
//! [`BatteryAnalyticsReport`]. The GUI renders only finished results; late
//! results are discarded by generation.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use hardwarescope::energy::DomainKind;
use hardwarescope::energy_profile::{BatteryAnalyticsReport, battery_analytics};
use hardwarescope::storage::Storage;

use super::query::{Polled, Query};

pub const MAX_OBSERVATIONS: u32 = 500;

#[derive(Default)]
pub struct BatteryUi {
    pub query: Query<Option<BatteryAnalyticsReport>>,
    pub report: Option<BatteryAnalyticsReport>,
}

impl BatteryUi {
    pub fn request(&mut self, database: PathBuf) {
        self.query.request(database, load);
    }

    pub fn refresh(&mut self) {
        self.query.refresh(load);
    }

    /// Take a finished background result. Returns true when the UI changed.
    pub fn poll(&mut self) -> bool {
        match self.query.poll(Option::is_none) {
            Polled::Unchanged => return false,
            Polled::Failed => {}
            Polled::Loaded(report) => self.report = report,
        }
        true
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
        .energy_observations(Some(DomainKind::Battery), MAX_OBSERVATIONS)
        .map_err(|error| error.to_string())?;
    let mut measurements = Vec::new();
    for row in rows {
        match storage.load_energy_measurement(row.id) {
            Ok(Some(measurement)) => measurements.push(measurement),
            Ok(None) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    if measurements.is_empty() {
        return Ok(None);
    }
    Ok(Some(battery_analytics(&measurements, &[], 60_000)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::query::QueryState;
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
        assert_eq!(ui.query.state, QueryState::Ready);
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
        assert_eq!(empty.query.state, QueryState::Empty);

        let mut missing = BatteryUi::default();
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
