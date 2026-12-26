//! Recorded power and temperature around a stored incident.
//!
//! The time before the incident is compared with the time from its start on.
//! A difference is an observation; it does not show what caused the incident.
//! Only recordings are used, so an incident outside of them has no context.

use crate::energy::Measurement;
use crate::energy_profile::{EnergyProfileSet, build_energy_profiles};
use crate::evidence::{EvidencePoint, EvidenceSeries};
use crate::incident::Incident;
use crate::model::Unit;
use crate::storage::{Storage, StorageError};

/// Compared time before the incident, and the shortest time after its start.
/// Energy measurements are stored once a minute.
pub const MARGIN_MS: u64 = 10 * 60 * 1_000;
/// Longest time used after the start of an incident.
pub const MAX_AFTER_MS: u64 = 60 * 60 * 1_000;
/// Longest pause between two energy measurements that is still integrated.
const MAX_ENERGY_GAP_MS: u64 = 3 * 60 * 1_000;
const MAX_ENERGY_MEASUREMENTS: u32 = 5_000;
const MAX_SERIES: usize = 8;
const MAX_POINTS: usize = 1_500;

/// Recorded values of one metric in one of the two windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowStats {
    pub samples: u64,
    pub mean: f64,
    pub peak: f64,
}

/// One power or temperature metric around the incident. A window without
/// recorded values is `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextRow {
    pub metric_id: String,
    pub unit: Unit,
    pub before: Option<WindowStats>,
    pub after: Option<WindowStats>,
}

impl ContextRow {
    /// Change of the mean, when both windows have values.
    pub fn change(&self) -> Option<f64> {
        Some(self.after?.mean - self.before?.mean)
    }

    /// Metric name without the technical category of a sensor.
    pub fn label(&self) -> String {
        self.metric_id
            .replace(":sensor.category.temperature:", " · ")
            .replace(":sensor.category.power:", " · ")
    }
}

/// Compared time range: `start` to `incident` against `incident` to `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextWindow {
    pub start_ms: u64,
    pub incident_ms: u64,
    pub end_ms: u64,
}

impl ContextWindow {
    pub fn of(incident: &Incident) -> Self {
        let start = incident.started_at_ms;
        let length = incident
            .ended_at_ms
            .unwrap_or(incident.updated_at_ms)
            .saturating_sub(start)
            .clamp(MARGIN_MS, MAX_AFTER_MS);
        Self {
            start_ms: start.saturating_sub(MARGIN_MS),
            incident_ms: start,
            end_ms: start.saturating_add(length),
        }
    }
}

/// Unit of a metric that belongs to the context: power and temperature.
pub fn context_unit(metric_id: &str) -> Option<Unit> {
    if metric_id.contains(":sensor.category.temperature:") || metric_id.ends_with(".temperature") {
        Some(Unit::Celsius)
    } else if metric_id.contains(":sensor.category.power:") || metric_id.ends_with(".power") {
        Some(Unit::Watts)
    } else {
        None
    }
}

/// Recorded power and temperature metrics, largest change first.
pub fn load_rows(
    storage: &Storage,
    window: ContextWindow,
) -> Result<Vec<ContextRow>, StorageError> {
    let mut rows: Vec<ContextRow> = Vec::new();
    for (metric_id, after, stats) in storage.window_stats(window)? {
        let Some(unit) = context_unit(&metric_id) else {
            continue;
        };
        let index = match rows.iter().position(|row| row.metric_id == metric_id) {
            Some(index) => index,
            None => {
                rows.push(ContextRow {
                    metric_id,
                    unit,
                    before: None,
                    after: None,
                });
                rows.len() - 1
            }
        };
        if after {
            rows[index].after = Some(stats);
        } else {
            rows[index].before = Some(stats);
        }
    }
    let size = |row: &ContextRow| row.change().map_or(-1.0, f64::abs);
    rows.sort_by(|left, right| {
        size(right)
            .total_cmp(&size(left))
            .then_with(|| left.metric_id.cmp(&right.metric_id))
    });
    Ok(rows)
}

/// Energy per domain in the whole range, for an evidence bundle.
pub fn load_energy(
    storage: &Storage,
    window: ContextWindow,
) -> Result<Option<EnergyProfileSet>, StorageError> {
    let measurements: Vec<Measurement> = storage.energy_measurements_between(
        window.start_ms,
        window.end_ms,
        MAX_ENERGY_MEASUREMENTS,
    )?;
    Ok((!measurements.is_empty()).then(|| build_energy_profiles(&measurements, MAX_ENERGY_GAP_MS)))
}

/// Temperature and power series of the metrics that changed most. A long
/// range keeps the minimum and maximum of every interval.
pub fn load_series(
    storage: &Storage,
    window: ContextWindow,
) -> Result<Vec<EvidenceSeries>, StorageError> {
    let sessions = storage.sessions_between(window.start_ms, window.end_ms)?;
    let mut series = Vec::new();
    for row in load_rows(storage, window)?.into_iter().take(MAX_SERIES) {
        let mut points: Vec<EvidencePoint> = Vec::new();
        for session in &sessions {
            points.extend(
                storage
                    .query_series(
                        *session,
                        &row.metric_id,
                        window.start_ms,
                        window.end_ms,
                        MAX_POINTS / sessions.len().max(1),
                    )?
                    .into_iter()
                    .map(|point| EvidencePoint {
                        at_ms: point.at_ms,
                        value: point.value,
                    }),
            );
        }
        points.sort_by_key(|point| point.at_ms);
        points.dedup_by_key(|point| point.at_ms);
        series.push(EvidenceSeries {
            label: row.label(),
            metric_id: row.metric_id,
            unit: row.unit.symbol().to_string(),
            aggregate_resolution_ms: None,
            points,
        });
    }
    Ok(series)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::incident::{EventCategory, IncidentEvent, IncidentSeverity, Provenance};
    use crate::storage::SampleRow;

    const START: u64 = 100 * 60 * 1_000;
    const CPU: &str = "k10temp:sensor.category.temperature:Tctl";

    fn incident(updated_at_ms: u64) -> Incident {
        let mut incident = crate::assistant::single_event_incident(IncidentEvent::new(
            START,
            EventCategory::Thermal,
            IncidentSeverity::Warning,
            "investigation.event.thermal",
            Provenance::live("test"),
        ));
        incident.updated_at_ms = updated_at_ms;
        incident
    }

    fn storage() -> Storage {
        let mut storage = Storage::in_memory().unwrap();
        let session = storage
            .start_session("test", START - MARGIN_MS, 1_000)
            .unwrap();
        let sample = |metric_id: &str, at_ms: u64, value: Option<f64>| SampleRow {
            metric_id: metric_id.to_string(),
            timestamp_ms: at_ms,
            value,
        };
        let mut samples = Vec::new();
        for minute in 1..=5 {
            let before = START - minute * 60_000;
            let after = START + minute * 60_000;
            samples.push(sample(CPU, before, Some(50.0)));
            samples.push(sample(CPU, after, Some(80.0 + minute as f64)));
            samples.push(sample("gpu.pci:1.power", after, Some(30.0)));
            samples.push(sample("cpu.usage", after, Some(99.0)));
        }
        samples.push(sample(CPU, START + 30_000, None));
        // Outside of the compared range.
        samples.push(sample(CPU, START + 2 * MARGIN_MS, Some(500.0)));
        storage.insert_samples(session, &samples).unwrap();
        storage
    }

    #[test]
    fn the_window_is_bounded_for_short_and_long_incidents() {
        let short = ContextWindow::of(&incident(START + 1));
        assert_eq!(short.start_ms, START - MARGIN_MS);
        assert_eq!(short.end_ms, START + MARGIN_MS);
        let long = ContextWindow::of(&incident(START + 100 * MAX_AFTER_MS));
        assert_eq!(long.end_ms, START + MAX_AFTER_MS);
    }

    #[test]
    fn rows_compare_only_recorded_values() {
        let rows = load_rows(&storage(), ContextWindow::of(&incident(START))).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].metric_id, CPU);
        assert_eq!(rows[0].label(), "k10temp · Tctl");
        assert_eq!(rows[0].unit, Unit::Celsius);
        assert_eq!(rows[0].change(), Some(33.0));
        let after = rows[0].after.unwrap();
        assert_eq!((after.samples, after.peak), (5, 85.0));
        // Without values before the incident there is no change, not zero.
        assert_eq!(rows[1].unit, Unit::Watts);
        assert_eq!(rows[1].before, None);
        assert_eq!(rows[1].change(), None);
    }

    #[test]
    fn bundle_series_stay_inside_the_window() {
        let window = ContextWindow::of(&incident(START));
        let series = load_series(&storage(), window).unwrap();
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].unit, "°C");
        assert!(
            series[0]
                .points
                .iter()
                .all(|point| { point.at_ms >= window.start_ms && point.at_ms <= window.end_ms })
        );
        assert!(
            load_series(&Storage::in_memory().unwrap(), window)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn energy_is_loaded_only_for_the_window() {
        use crate::energy::{MeasurementDomain, MeasurementProvenance};

        let storage = Storage::in_memory().unwrap();
        let window = ContextWindow::of(&incident(START));
        assert_eq!(load_energy(&storage, window).unwrap(), None);
        let at = |at_ms: u64, watts: f64| {
            let provenance = MeasurementProvenance::new("test", "test", None);
            Measurement::power(
                MeasurementDomain::cpu_package(),
                Some(watts),
                at_ms,
                provenance,
            )
        };
        storage
            .save_energy_measurements(&[
                at(START, 20.0),
                at(START + 60_000, 20.0),
                at(START + 60 * MARGIN_MS, 900.0),
            ])
            .unwrap();
        let energy = load_energy(&storage, window).unwrap().unwrap();
        assert_eq!(energy.domains.len(), 1);
        assert_eq!(energy.domains[0].peak_power_watts, Some(20.0));
        assert_eq!(energy.domains[0].integrated_energy_joules, Some(1_200.0));
    }
}
