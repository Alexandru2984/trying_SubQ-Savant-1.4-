//! Bounded persistent spool for offline telemetry delivery.
//!
//! Each telemetry batch is one JSON file written atomically (temporary file,
//! fsync, rename). Limits on batch count, bytes and age are enforced on every
//! write. When a limit forces data out, an explicit loss record is written so
//! incomplete history is never mistaken for complete history.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::protocol::{TelemetryBatch, now_ms};

const BATCH_PREFIX: &str = "batch-";
const LOST_PREFIX: &str = "lost-";
const CORRUPT_PREFIX: &str = "corrupt-";
const SUFFIX: &str = ".json";
const MAX_LOSS_RECORDS: usize = 256;
const MAX_QUARANTINED: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum SpoolError {
    #[error("spool directory {0} could not be used: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("spooled batch is malformed: {0}")]
    Malformed(String),
    #[error("spool batch id is invalid")]
    InvalidBatchId,
}

/// Spool limits from agent configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpoolLimits {
    pub max_batches: usize,
    pub max_bytes: u64,
    pub max_age_ms: u64,
}

/// One pending batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolEntry {
    pub batch_id: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub created_ms: u64,
}

/// Current spool usage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpoolStats {
    pub batches: u64,
    pub bytes: u64,
    pub oldest_ms: Option<u64>,
    pub lost_records: u64,
    pub lost_batches: u64,
    pub quarantined: u64,
}

/// Result of pushing a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Stored,
    AlreadyPresent,
}

/// A bounded directory-backed spool.
#[derive(Debug, Clone)]
pub struct Spool {
    directory: PathBuf,
    limits: SpoolLimits,
}

impl Spool {
    /// Open (creating if needed) a spool directory.
    pub fn open(directory: &Path, limits: SpoolLimits) -> Result<Self, SpoolError> {
        if limits.max_batches == 0 || limits.max_bytes == 0 {
            return Err(SpoolError::Io(
                directory.into(),
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "spool limits must be greater than zero",
                ),
            ));
        }
        fs::create_dir_all(directory).map_err(|error| SpoolError::Io(directory.into(), error))?;
        let spool = Self {
            directory: directory.to_path_buf(),
            limits,
        };
        spool.enforce(now_ms())?;
        Ok(spool)
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn limits(&self) -> SpoolLimits {
        self.limits
    }

    /// Persist a batch, enforcing all limits.
    pub fn push(&mut self, batch: &TelemetryBatch) -> Result<PushOutcome, SpoolError> {
        validate_batch_id(&batch.batch_id)?;
        let path = self.batch_path(&batch.batch_id);
        if path.exists() {
            return Ok(PushOutcome::AlreadyPresent);
        }
        let body =
            serde_json::to_vec(batch).map_err(|error| SpoolError::Malformed(error.to_string()))?;
        self.write_atomic(&path, &body)?;
        self.enforce(now_ms())?;
        Ok(PushOutcome::Stored)
    }

    /// Pending batches, oldest first.
    pub fn pending(&self) -> Result<Vec<SpoolEntry>, SpoolError> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.directory)
            .map_err(|error| SpoolError::Io(self.directory.clone(), error))?
        {
            let entry = entry.map_err(|error| SpoolError::Io(self.directory.clone(), error))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(batch_id) = name
                .strip_prefix(BATCH_PREFIX)
                .and_then(|rest| rest.strip_suffix(SUFFIX))
            {
                let metadata = entry
                    .metadata()
                    .map_err(|error| SpoolError::Io(entry.path(), error))?;
                entries.push(SpoolEntry {
                    batch_id: batch_id.to_string(),
                    path: entry.path(),
                    bytes: metadata.len(),
                    created_ms: modified_ms(&metadata),
                });
            }
        }
        entries.sort_by(|left, right| {
            left.created_ms
                .cmp(&right.created_ms)
                .then_with(|| left.batch_id.cmp(&right.batch_id))
        });
        Ok(entries)
    }

    /// Read a pending batch back, validating it as untrusted input.
    pub fn read(&self, batch_id: &str) -> Result<Option<TelemetryBatch>, SpoolError> {
        validate_batch_id(batch_id)?;
        let path = self.batch_path(batch_id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(SpoolError::Io(path, error)),
        };
        let batch: TelemetryBatch = serde_json::from_slice(&bytes)
            .map_err(|error| SpoolError::Malformed(error.to_string()))?;
        if batch.batch_id != batch_id {
            return Err(SpoolError::Malformed(
                "batch file name does not match its identifier".into(),
            ));
        }
        // Bounds from the protocol apply to spool files too.
        let frame = super::protocol::ClientFrame {
            protocol: super::protocol::PROTOCOL_VERSION,
            request_id: "spool".into(),
            sent_at_ms: now_ms().max(1),
            auth: None,
            message: super::protocol::ClientMessage::Telemetry(batch.clone()),
        };
        frame
            .validate()
            .map_err(|error| SpoolError::Malformed(error.to_string()))?;
        Ok(Some(batch))
    }

    /// Remove an acknowledged batch.
    pub fn acknowledge(&mut self, batch_id: &str) -> Result<bool, SpoolError> {
        validate_batch_id(batch_id)?;
        let path = self.batch_path(batch_id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(SpoolError::Io(path, error)),
        }
    }

    /// Move an unreadable batch out of the delivery queue so one corrupt file
    /// cannot block all later telemetry. The file is retained for inspection.
    pub fn quarantine(&mut self, batch_id: &str) -> Result<Option<PathBuf>, SpoolError> {
        validate_batch_id(batch_id)?;
        let path = self.batch_path(batch_id);
        if !path.exists() {
            return Ok(None);
        }
        let target = self
            .directory
            .join(format!("{CORRUPT_PREFIX}{batch_id}-{}{SUFFIX}", now_ms()));
        fs::rename(&path, &target).map_err(|error| SpoolError::Io(path, error))?;
        self.trim_oldest(CORRUPT_PREFIX, MAX_QUARANTINED)?;
        Ok(Some(target))
    }

    /// Enforce age, count and byte limits, recording every discarded batch.
    pub fn enforce(&self, now: u64) -> Result<Vec<String>, SpoolError> {
        let mut dropped = Vec::new();
        let mut entries = self.pending()?;

        // Age first.
        entries.retain(|entry| {
            let expired = now.saturating_sub(entry.created_ms) > self.limits.max_age_ms;
            if expired {
                dropped.push(entry.batch_id.clone());
            }
            !expired
        });

        // Only batches that survived the age limit count against the others.
        let mut count = entries.len();
        let mut total_bytes: u64 = entries.iter().map(|entry| entry.bytes).sum();
        for oldest in entries {
            if count <= self.limits.max_batches && total_bytes <= self.limits.max_bytes {
                break;
            }
            count -= 1;
            total_bytes = total_bytes.saturating_sub(oldest.bytes);
            dropped.push(oldest.batch_id);
        }

        for batch_id in &dropped {
            let path = self.batch_path(batch_id);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(SpoolError::Io(path, error)),
            }
            self.record_loss(batch_id, now)?;
        }
        Ok(dropped)
    }

    /// Explicit record that a batch interval was lost.
    fn record_loss(&self, batch_id: &str, now: u64) -> Result<(), SpoolError> {
        let path = self
            .directory
            .join(format!("{LOST_PREFIX}{now}-{batch_id}{SUFFIX}"));
        let body = format!(
            "{{\"format\":\"hardwarescope.spool-loss\",\"batch_id\":{},\"recorded_at_ms\":{now}}}\n",
            serde_json::to_string(batch_id).unwrap_or_else(|_| "\"unknown\"".into())
        );
        self.write_atomic(&path, body.as_bytes())?;
        self.trim_oldest(LOST_PREFIX, MAX_LOSS_RECORDS)
    }

    /// Keep only the most recently modified `keep` files with this prefix.
    fn trim_oldest(&self, prefix: &str, keep: usize) -> Result<(), SpoolError> {
        let mut records: Vec<(u64, PathBuf)> = fs::read_dir(&self.directory)
            .map_err(|error| SpoolError::Io(self.directory.clone(), error))?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                entry::name_matches(&entry.file_name(), prefix, SUFFIX)
                    .then(|| entry.metadata().ok())
                    .flatten()
                    .map(|metadata| (modified_ms(&metadata), entry.path()))
            })
            .collect();
        records.sort();
        let excess = records.len().saturating_sub(keep);
        for (_, oldest) in records.into_iter().take(excess) {
            fs::remove_file(&oldest).map_err(|error| SpoolError::Io(oldest, error))?;
        }
        Ok(())
    }

    /// Usage and loss accounting.
    pub fn stats(&self) -> Result<SpoolStats, SpoolError> {
        let entries = self.pending()?;
        let lost_records = fs::read_dir(&self.directory)
            .map_err(|error| SpoolError::Io(self.directory.clone(), error))?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name();
                entry::name_matches(&name, LOST_PREFIX, SUFFIX).then_some(())
            })
            .count() as u64;
        let quarantined = fs::read_dir(&self.directory)
            .map_err(|error| SpoolError::Io(self.directory.clone(), error))?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name();
                entry::name_matches(&name, CORRUPT_PREFIX, SUFFIX).then_some(())
            })
            .count() as u64;
        Ok(SpoolStats {
            batches: entries.len() as u64,
            bytes: entries.iter().map(|entry| entry.bytes).sum(),
            oldest_ms: entries.first().map(|entry| entry.created_ms),
            lost_records,
            lost_batches: lost_records,
            quarantined,
        })
    }

    /// Remove all loss records after an operator has reviewed them.
    pub fn clear_loss_records(&self) -> Result<usize, SpoolError> {
        let mut removed = 0;
        for entry in fs::read_dir(&self.directory)
            .map_err(|error| SpoolError::Io(self.directory.clone(), error))?
        {
            let entry = entry.map_err(|error| SpoolError::Io(self.directory.clone(), error))?;
            let name = entry.file_name();
            if entry::name_matches(&name, LOST_PREFIX, SUFFIX) {
                fs::remove_file(entry.path())
                    .map_err(|error| SpoolError::Io(entry.path(), error))?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn batch_path(&self, batch_id: &str) -> PathBuf {
        self.directory
            .join(format!("{BATCH_PREFIX}{batch_id}{SUFFIX}"))
    }

    fn write_atomic(&self, path: &Path, body: &[u8]) -> Result<(), SpoolError> {
        let temporary = path.with_extension("tmp");
        {
            let mut file = fs::File::create(&temporary)
                .map_err(|error| SpoolError::Io(temporary.clone(), error))?;
            file.write_all(body)
                .map_err(|error| SpoolError::Io(temporary.clone(), error))?;
            file.sync_all()
                .map_err(|error| SpoolError::Io(temporary.clone(), error))?;
        }
        fs::rename(&temporary, path).map_err(|error| SpoolError::Io(path.into(), error))
    }
}

fn validate_batch_id(batch_id: &str) -> Result<(), SpoolError> {
    if batch_id.is_empty()
        || batch_id.len() > 64
        || !batch_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(SpoolError::InvalidBatchId);
    }
    Ok(())
}

fn modified_ms(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

mod entry {
    use std::ffi::OsStr;

    pub fn name_matches(name: &OsStr, prefix: &str, suffix: &str) -> bool {
        let name = name.to_string_lossy();
        name.starts_with(prefix) && name.ends_with(suffix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::availability::Availability;
    use tempfile::TempDir;

    fn batch(id: &str) -> TelemetryBatch {
        TelemetryBatch {
            batch_id: id.into(),
            host_id: "h_0123456789abcdef0123456789abcdef".into(),
            agent_instance_id: "i_1".into(),
            session_id: "s_1".into(),
            boot_id: "boot-1".into(),
            sequence: 1,
            collected_at_ms: 1_000,
            samples: vec![super::super::protocol::MetricSample {
                metric: "cpu.utilization".into(),
                device: None,
                labels: Default::default(),
                unit: "percent".into(),
                value: Some(1.0),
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
        }
    }

    fn limits(max_batches: usize, max_bytes: u64) -> SpoolLimits {
        SpoolLimits {
            max_batches,
            max_bytes,
            max_age_ms: 60_000,
        }
    }

    #[test]
    fn batches_round_trip_and_are_acknowledged() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        assert_eq!(spool.push(&batch("b_1")).unwrap(), PushOutcome::Stored);
        assert_eq!(
            spool.push(&batch("b_1")).unwrap(),
            PushOutcome::AlreadyPresent
        );
        assert_eq!(spool.read("b_1").unwrap().unwrap().batch_id, "b_1");
        assert!(spool.acknowledge("b_1").unwrap());
        assert!(!spool.acknowledge("b_1").unwrap());
        assert!(spool.pending().unwrap().is_empty());
    }

    #[test]
    fn count_limit_drops_oldest_and_records_loss() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(2, 1_000_000)).unwrap();
        for id in ["b_1", "b_2", "b_3"] {
            spool.push(&batch(id)).unwrap();
        }
        let pending = spool.pending().unwrap();
        assert_eq!(pending.len(), 2);
        assert!(!pending.iter().any(|entry| entry.batch_id == "b_1"));
        let stats = spool.stats().unwrap();
        assert_eq!(stats.batches, 2);
        assert!(stats.lost_records >= 1);
    }

    #[test]
    fn byte_limit_is_enforced() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(100, 900)).unwrap();
        for id in ["b_1", "b_2", "b_3", "b_4"] {
            spool.push(&batch(id)).unwrap();
        }
        let stats = spool.stats().unwrap();
        assert!(stats.bytes <= 900);
        assert!(stats.batches < 4);
        assert!(stats.lost_records >= 1);
    }

    #[test]
    fn age_limit_is_enforced() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        spool.push(&batch("b_1")).unwrap();
        let future = now_ms() + 120_000;
        let dropped = spool.enforce(future).unwrap();
        assert_eq!(dropped, vec!["b_1".to_string()]);
        assert_eq!(spool.stats().unwrap().batches, 0);
    }

    fn age(directory: &TempDir, id: &str, age: std::time::Duration) {
        let file = fs::File::options()
            .write(true)
            .open(directory.path().join(format!("batch-{id}.json")))
            .unwrap();
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }

    #[test]
    fn expired_batches_do_not_evict_fresh_ones() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        spool.push(&batch("b_old")).unwrap();
        let size = spool.stats().unwrap().bytes;
        age(&directory, "b_old", std::time::Duration::from_secs(120));

        // Room for one batch only: the expired one must not count.
        let mut spool = Spool {
            directory: directory.path().to_path_buf(),
            limits: limits(10, size + size / 2),
        };
        spool.push(&batch("b_new")).unwrap();
        let pending = spool.pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].batch_id, "b_new");
    }

    #[test]
    fn quarantined_files_are_bounded() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        for index in 0..MAX_QUARANTINED + 5 {
            let id = format!("b_{index}");
            fs::write(directory.path().join(format!("batch-{id}.json")), b"{").unwrap();
            assert!(spool.quarantine(&id).unwrap().is_some());
        }
        assert_eq!(spool.stats().unwrap().quarantined, MAX_QUARANTINED as u64);
    }

    #[test]
    fn opening_a_fully_expired_oversized_spool_does_not_panic() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        for id in ["b_1", "b_2"] {
            spool.push(&batch(id)).unwrap();
            age(&directory, id, std::time::Duration::from_secs(120));
        }
        let spool = Spool::open(directory.path(), limits(10, 1)).unwrap();
        assert_eq!(spool.stats().unwrap().batches, 0);
        assert_eq!(spool.stats().unwrap().lost_records, 2);
    }

    #[test]
    fn reopening_preserves_pending_batches() {
        let directory = TempDir::new().unwrap();
        {
            let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
            spool.push(&batch("b_1")).unwrap();
        }
        let spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        assert_eq!(spool.pending().unwrap().len(), 1);
    }

    #[test]
    fn invalid_ids_and_malformed_files_are_rejected() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        assert!(matches!(
            spool.push(&batch("../escape")),
            Err(SpoolError::InvalidBatchId)
        ));
        fs::write(directory.path().join("batch-b_9.json"), b"{broken").unwrap();
        assert!(matches!(spool.read("b_9"), Err(SpoolError::Malformed(_))));
    }

    #[test]
    fn corrupt_batches_are_quarantined_and_retained() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(10, 1_000_000)).unwrap();
        fs::write(directory.path().join("batch-b_9.json"), b"{broken").unwrap();
        assert!(matches!(spool.read("b_9"), Err(SpoolError::Malformed(_))));
        let quarantined = spool.quarantine("b_9").unwrap().unwrap();
        assert!(quarantined.exists());
        assert!(!directory.path().join("batch-b_9.json").exists());
        assert!(spool.pending().unwrap().is_empty());
        assert_eq!(spool.stats().unwrap().quarantined, 1);
        assert_eq!(spool.quarantine("b_9").unwrap(), None);
    }

    #[test]
    fn loss_records_can_be_cleared_after_review() {
        let directory = TempDir::new().unwrap();
        let mut spool = Spool::open(directory.path(), limits(1, 1_000_000)).unwrap();
        spool.push(&batch("b_1")).unwrap();
        spool.push(&batch("b_2")).unwrap();
        assert!(spool.stats().unwrap().lost_records >= 1);
        assert!(spool.clear_loss_records().unwrap() >= 1);
        assert_eq!(spool.stats().unwrap().lost_records, 0);
    }
}
