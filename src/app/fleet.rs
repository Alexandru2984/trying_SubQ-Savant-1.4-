//! Desktop fleet view state.
//!
//! The desktop opens the collector database strictly read-only. It never
//! migrates, writes or deletes collector data, and the whole application stays
//! usable when no collector is configured.

use std::path::PathBuf;

use hardwarescope::fleet::alerts::AlertEventRow;
use hardwarescope::fleet::protocol::now_ms;
use hardwarescope::fleet::storage::{
    ContainerRow, FleetStorage, HostSummary, ServiceCheckRow, ServiceRow, StoredEvent,
};

/// Aggregated counters shown at the top of the fleet workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetTotals {
    pub hosts: usize,
    pub online: usize,
    pub disconnected: usize,
    pub open_alerts: usize,
    pub containers: usize,
    pub failed_services: usize,
}

/// Fleet workspace state.
#[derive(Debug, Default)]
pub struct FleetUi {
    pub database_path: Option<PathBuf>,
    pub hosts: Vec<HostSummary>,
    pub selected: Option<String>,
    pub events: Vec<StoredEvent>,
    pub alerts: Vec<AlertEventRow>,
    pub containers: Vec<ContainerRow>,
    pub services: Vec<ServiceRow>,
    pub checks: Vec<ServiceCheckRow>,
    pub error: Option<String>,
    pub loaded_at_ms: u64,
}

impl FleetUi {
    pub fn new(database_path: Option<PathBuf>) -> Self {
        Self {
            database_path,
            ..Self::default()
        }
    }

    /// Reload hosts and the selected host's details from the collector
    /// database. Errors are reported in the UI instead of panicking.
    pub fn reload(&mut self) {
        self.error = None;
        self.hosts.clear();
        self.events.clear();
        self.alerts.clear();
        self.containers.clear();
        self.services.clear();
        self.checks.clear();
        let Some(path) = self.database_path.clone() else {
            self.error = Some("No collector database is configured.".into());
            return;
        };
        if !path.exists() {
            self.error = Some(format!(
                "Collector database {} does not exist.",
                path.display()
            ));
            return;
        }
        let storage = match FleetStorage::open_read_only(&path) {
            Ok(storage) => storage,
            Err(error) => {
                self.error = Some(format!("Collector database could not be opened: {error}"));
                return;
            }
        };
        self.loaded_at_ms = now_ms();
        match storage.host_summaries(self.loaded_at_ms, 15_000, 60_000) {
            Ok(hosts) => self.hosts = hosts,
            Err(error) => {
                self.error = Some(format!("Host list could not be read: {error}"));
                return;
            }
        }
        if self
            .selected
            .as_ref()
            .is_none_or(|selected| !self.hosts.iter().any(|host| &host.host.host_id == selected))
        {
            self.selected = self.hosts.first().map(|host| host.host.host_id.clone());
        }
        self.reload_details(&storage);
    }

    fn reload_details(&mut self, storage: &FleetStorage) {
        let Some(selected) = self.selected.clone() else {
            return;
        };
        self.events = storage.events(&selected, None, 200).unwrap_or_default();
        self.alerts = storage.alert_history(&selected, 100).unwrap_or_default();
        self.containers = storage.containers(&selected).unwrap_or_default();
        self.services = storage.services(&selected).unwrap_or_default();
        self.checks = storage.service_checks(&selected).unwrap_or_default();
    }

    /// Select one host and reload its details.
    pub fn select(&mut self, host_id: &str) {
        self.selected = Some(host_id.to_string());
        if let Some(path) = &self.database_path
            && let Ok(storage) = FleetStorage::open_read_only(path)
        {
            self.reload_details(&storage);
        }
    }

    pub fn selected_summary(&self) -> Option<&HostSummary> {
        let selected = self.selected.as_ref()?;
        self.hosts
            .iter()
            .find(|host| &host.host.host_id == selected)
    }

    pub fn totals(&self) -> FleetTotals {
        let mut totals = FleetTotals {
            hosts: self.hosts.len(),
            ..FleetTotals::default()
        };
        for host in &self.hosts {
            match host.availability {
                hardwarescope::fleet::storage::AgentAvailability::Online => totals.online += 1,
                hardwarescope::fleet::storage::AgentAvailability::Revoked
                | hardwarescope::fleet::storage::AgentAvailability::Disabled
                | hardwarescope::fleet::storage::AgentAvailability::Unknown => {}
                _ => totals.disconnected += 1,
            }
            totals.open_alerts += host.open_alerts as usize;
            totals.containers += host.containers as usize;
            totals.failed_services += host.failed_services as usize;
        }
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::fleet::protocol::{HostRegistration, MetricSample, TelemetryBatch};
    use hardwarescope::model::availability::Availability;
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    const HOST: &str = "h_12121212121212121212121212121212";

    fn database(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("fleet.db");
        let storage = FleetStorage::open(&path).unwrap();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "edge-1".into(),
                    group: "prod".into(),
                    ..Default::default()
                },
                HOST,
                1,
                1_000,
            )
            .unwrap();
        storage
            .ingest_batch(
                &TelemetryBatch {
                    batch_id: "b_1".into(),
                    host_id: HOST.into(),
                    agent_instance_id: "i_1".into(),
                    session_id: "s_1".into(),
                    boot_id: "boot-1".into(),
                    sequence: 1,
                    collected_at_ms: 1_000,
                    samples: vec![MetricSample {
                        metric: "cpu.utilization".into(),
                        device: None,
                        labels: BTreeMap::new(),
                        unit: "percent".into(),
                        value: Some(12.0),
                        availability: Availability::Available,
                        source: "test".into(),
                        timestamp_ms: 1_000,
                    }],
                    events: Vec::new(),
                    anomalies: Vec::new(),
                    collector_health: Vec::new(),
                    containers: Vec::new(),
                    services: Vec::new(),
                    service_checks: Vec::new(),
                },
                "hash",
                1_100,
            )
            .unwrap();
        path
    }

    #[test]
    fn loads_hosts_read_only_and_selects_the_first() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        assert_eq!(fleet.error, None);
        assert_eq!(fleet.hosts.len(), 1);
        assert_eq!(fleet.selected.as_deref(), Some(HOST));
        assert_eq!(fleet.totals().hosts, 1);
        assert_eq!(fleet.selected_summary().unwrap().samples, 1);
    }

    #[test]
    fn missing_or_invalid_database_is_reported() {
        let mut fleet = FleetUi::default();
        fleet.reload();
        assert!(fleet.error.is_some());

        let directory = TempDir::new().unwrap();
        let mut fleet = FleetUi::new(Some(directory.path().join("absent.db")));
        fleet.reload();
        assert!(fleet.error.unwrap().contains("does not exist"));
    }

    #[test]
    fn unreadable_database_is_reported_not_panicked() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("garbage.db");
        std::fs::write(&path, b"not a database").unwrap();
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        assert!(fleet.error.is_some());
    }

    #[test]
    fn switching_selection_reloads_details() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut fleet = FleetUi::new(Some(path));
        fleet.reload();
        fleet.select(HOST);
        assert_eq!(fleet.selected.as_deref(), Some(HOST));
        assert!(fleet.events.is_empty());
    }
}
