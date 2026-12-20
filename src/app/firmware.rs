//! Desktop Firmware Intelligence state.
//!
//! Queries run on a worker thread against a read-only SQLite connection; the
//! GUI only renders finished results. A newer request cancels the previous
//! one, and late results are discarded by generation.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use hardwarescope::firmware::{
    DiscrepancyRow, FirmwareObservation, FirmwareRevision, ImportedFirmwareDocument,
};
use hardwarescope::model::unix_millis as now_ms;
use hardwarescope::storage::Storage;

/// Age after which displayed data is marked stale.
pub const STALE_AFTER_MS: u64 = 60_000;

/// Visible workspace state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FirmwareState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

/// Completed query data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FirmwareData {
    pub platforms: Vec<String>,
    pub selected_platform: Option<String>,
    pub observations: Vec<FirmwareObservation>,
    pub revisions: Vec<FirmwareRevision>,
    pub imports: Vec<ImportedFirmwareDocument>,
    pub discrepancies: Vec<DiscrepancyRow>,
    pub latest_local: Option<FirmwareObservation>,
    pub generated_at_ms: u64,
}

/// Firmware workspace state.
#[derive(Default)]
pub struct FirmwareUi {
    pub state: FirmwareState,
    pub data: FirmwareData,
    pub loaded_at_ms: u64,
    pub selected_platform: Option<String>,
    pending: Option<Receiver<Result<FirmwareData, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    last_database: Option<PathBuf>,
}

impl FirmwareUi {
    /// Request a refresh on a worker thread. Repeated requests for the same
    /// database while loading or ready are ignored.
    pub fn request(&mut self, database_path: PathBuf) {
        if self.last_database.as_ref() == Some(&database_path)
            && matches!(self.state, FirmwareState::Loading | FirmwareState::Ready)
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
        let platform = self.selected_platform.clone();
        let (sender, receiver) = channel();
        self.pending = Some(receiver);
        self.state = FirmwareState::Loading;
        self.last_database = Some(database_path.clone());
        std::thread::spawn(move || {
            let result = load(&database_path, platform.as_deref(), &cancel);
            // The receiver may already be gone after a newer request.
            let _ = (generation, sender.send(result));
        });
    }

    /// Re-run the current query.
    pub fn refresh(&mut self) {
        self.state = FirmwareState::Idle;
        if let Some(path) = self.last_database.clone() {
            self.request(path);
        }
    }

    /// Select a platform and reload its comparison data.
    pub fn select_platform(&mut self, platform: &str) {
        self.selected_platform = Some(platform.to_string());
        self.refresh();
    }

    /// Cancel a running query.
    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pending = None;
        self.state = FirmwareState::Idle;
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
                self.state = if data.platforms.is_empty() && data.imports.is_empty() {
                    FirmwareState::Empty
                } else {
                    FirmwareState::Ready
                };
                self.data = data;
                true
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.state = FirmwareState::Failed(error);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.state = FirmwareState::Failed("the firmware query worker exited".into());
                true
            }
        }
    }

    /// True when displayed data is older than the freshness window.
    pub fn is_stale(&self) -> bool {
        self.loaded_at_ms > 0
            && self.state == FirmwareState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }
}

/// Synchronous read-only query used by the worker thread (and tests).
pub fn load(
    database_path: &Path,
    platform: Option<&str>,
    cancel: &AtomicBool,
) -> Result<FirmwareData, String> {
    let storage = Storage::open_read_only(database_path).map_err(|error| error.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    let platforms = storage
        .firmware_platforms()
        .map_err(|error| error.to_string())?;
    let selected = platform
        .map(str::to_string)
        .or_else(|| platforms.first().cloned());
    let observations = storage
        .firmware_observations(selected.as_deref(), 200)
        .map_err(|error| error.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    let revisions = storage
        .firmware_revisions(selected.as_deref())
        .map_err(|error| error.to_string())?;
    let imports = storage
        .firmware_imports(200)
        .map_err(|error| error.to_string())?;
    let discrepancies = match &selected {
        Some(platform) => storage
            .firmware_discrepancies(platform)
            .map_err(|error| error.to_string())?,
        None => Vec::new(),
    };
    let latest_local = match &selected {
        Some(platform) => storage
            .latest_firmware_observation(platform)
            .map_err(|error| error.to_string())?,
        None => None,
    };
    Ok(FirmwareData {
        platforms,
        selected_platform: selected,
        observations,
        revisions,
        imports,
        discrepancies,
        latest_local,
        generated_at_ms: now_ms(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::firmware::{FirmwareObservation, ObservationSource};
    use tempfile::TempDir;

    fn database(directory: &TempDir) -> PathBuf {
        let path = directory.path().join("history.sqlite3");
        let mut storage = Storage::open(&path).unwrap();
        storage
            .record_firmware_observation(&FirmwareObservation {
                id: 0,
                platform_identity: "acme|board".into(),
                source: ObservationSource::LocalPhysical,
                source_id: "local".into(),
                collected_at_ms: 1_000,
                firmware_vendor: Some("Acme".into()),
                firmware_version: Some("1.0".into()),
                firmware_revision: Some("R1".into()),
                firmware_date: None,
                system_manufacturer: Some("Acme".into()),
                system_product: Some("Board".into()),
                board_manufacturer: None,
                board_product: None,
                board_version: None,
                architecture: Some("x86_64".into()),
                document_sha256: None,
            })
            .unwrap();
        path
    }

    #[test]
    fn load_reads_persisted_firmware_state() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let data = load(&path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(data.platforms, vec!["acme|board".to_string()]);
        assert_eq!(data.selected_platform.as_deref(), Some("acme|board"));
        assert_eq!(data.observations.len(), 1);
        assert_eq!(data.revisions.len(), 1);
        assert_eq!(
            data.latest_local.unwrap().firmware_version.as_deref(),
            Some("1.0")
        );
    }

    #[test]
    fn worker_updates_state_and_handles_missing_database() {
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        let mut ui = FirmwareUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, FirmwareState::Ready);
        assert_eq!(ui.data.observations.len(), 1);

        let mut missing = FirmwareUi::default();
        missing.request(directory.path().join("absent.sqlite3"));
        for _ in 0..200 {
            if missing.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(missing.state, FirmwareState::Failed(_)));
    }

    #[test]
    fn empty_database_is_an_explicit_empty_state() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("empty.sqlite3");
        Storage::open(&path).unwrap();
        let mut ui = FirmwareUi::default();
        ui.request(path);
        for _ in 0..200 {
            if ui.poll() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(ui.state, FirmwareState::Empty);
    }

    #[test]
    fn firmware_load_state_cost_is_bounded() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("history.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            for platform in 0..50u64 {
                for index in 0..10u64 {
                    storage
                        .record_firmware_observation(&FirmwareObservation {
                            id: 0,
                            platform_identity: format!("vendor-{platform}|board"),
                            source: ObservationSource::LocalPhysical,
                            source_id: "local".into(),
                            collected_at_ms: 1_000 + index,
                            firmware_vendor: Some("Vendor".into()),
                            firmware_version: Some(format!("1.{index}")),
                            firmware_revision: Some("R1".into()),
                            firmware_date: None,
                            system_manufacturer: Some("Vendor".into()),
                            system_product: Some("Board".into()),
                            board_manufacturer: None,
                            board_product: None,
                            board_version: None,
                            architecture: Some("x86_64".into()),
                            document_sha256: None,
                        })
                        .unwrap();
                }
            }
        }
        let started = std::time::Instant::now();
        let data = load(&path, None, &AtomicBool::new(false)).unwrap();
        let elapsed = started.elapsed();
        println!(
            "firmware_state platforms={} observations={} revisions={} load_ms={}",
            data.platforms.len(),
            data.observations.len(),
            data.revisions.len(),
            elapsed.as_millis()
        );
        assert_eq!(data.platforms.len(), 50);
        assert!(elapsed.as_secs() < 10, "load took {elapsed:?}");
    }

    #[test]
    fn cancellation_marks_the_query_cancelled() {
        let cancel = AtomicBool::new(true);
        let directory = TempDir::new().unwrap();
        let path = database(&directory);
        assert_eq!(load(&path, None, &cancel), Err("cancelled".into()));
    }
}
