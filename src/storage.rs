//! Local SQLite persistence for opt-in recordings and benchmark results.
//!
//! Ordinary monitoring performs no database writes. Writes are batched in
//! transactions, schemas are versioned through `PRAGMA user_version`, and
//! recordings interrupted by a crash are marked as such on the next start.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::metrics::flatten_snapshot;
use crate::model::snapshot::Snapshot;
use crate::model::unix_millis;

/// Current schema version.
pub const SCHEMA_VERSION: u32 = 2;

/// Number of buffered samples before an automatic flush.
pub const DEFAULT_FLUSH_EVERY: usize = 120;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported database schema version {found} (expected {expected})")]
    UnsupportedSchema { found: u32, expected: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Active,
    Completed,
    Interrupted,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
        }
    }

    fn from_str(text: &str) -> Self {
        match text {
            "completed" => Self::Completed,
            "interrupted" => Self::Interrupted,
            _ => Self::Active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    pub id: i64,
    pub label: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub status: SessionStatus,
    pub interval_ms: u64,
    pub sample_count: u64,
}

/// Exact statistics for one metric in one session.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSummary {
    pub metric: String,
    pub samples: u64,
    pub valid: u64,
    pub missing: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub average: Option<f64>,
    pub first_ms: Option<u64>,
    pub last_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SampleRow {
    pub metric_id: String,
    pub timestamp_ms: u64,
    pub value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BenchmarkRow {
    pub id: i64,
    pub created_at_ms: u64,
    pub workload: String,
    pub parameters_json: String,
    pub result_json: String,
}

/// SQLite-backed application storage.
pub struct Storage {
    connection: Connection,
    path: PathBuf,
}

impl Storage {
    /// Open (or create) the database and run pending migrations.
    ///
    /// Opening never changes recording lifecycle. Interrupted-session recovery
    /// is an explicit startup action performed by the profile owner.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        Self::open_with_timeout(path, Duration::from_secs(5))
    }

    /// Open with an explicit SQLite busy timeout. Recording uses a short
    /// timeout so lock contention cannot stall the application for seconds.
    pub fn open_with_timeout(path: &Path, busy_timeout: Duration) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.busy_timeout(busy_timeout)?;
        let mut storage = Self {
            connection,
            path: path.to_path_buf(),
        };
        storage.migrate()?;
        Ok(storage)
    }

    /// Open an existing database read-only for exports and inspection.
    /// No migration, recovery or write of any kind is performed.
    pub fn open_read_only(path: &Path) -> Result<Self, StorageError> {
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_millis(500))?;
        let storage = Self {
            connection,
            path: path.to_path_buf(),
        };
        let version = storage.schema_version()?;
        if version > SCHEMA_VERSION {
            return Err(StorageError::UnsupportedSchema {
                found: version,
                expected: SCHEMA_VERSION,
            });
        }
        Ok(storage)
    }

    pub fn in_memory() -> Result<Self, StorageError> {
        let connection = Connection::open_in_memory()?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let mut storage = Self {
            connection,
            path: PathBuf::new(),
        };
        storage.migrate()?;
        Ok(storage)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn schema_version(&self) -> Result<u32, StorageError> {
        Ok(self
            .connection
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?
            as u32)
    }

    fn migrate(&mut self) -> Result<(), StorageError> {
        let version = self.schema_version()?;
        if version > SCHEMA_VERSION {
            return Err(StorageError::UnsupportedSchema {
                found: version,
                expected: SCHEMA_VERSION,
            });
        }
        if version < 1 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS sessions (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    label TEXT NOT NULL,
                    started_at_ms INTEGER NOT NULL,
                    ended_at_ms INTEGER,
                    status TEXT NOT NULL,
                    interval_ms INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS samples (
                    session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                    metric_id TEXT NOT NULL,
                    timestamp_ms INTEGER NOT NULL,
                    value REAL,
                    PRIMARY KEY (session_id, metric_id, timestamp_ms)
                );
                CREATE INDEX IF NOT EXISTS samples_session_time
                    ON samples (session_id, timestamp_ms);
                CREATE TABLE IF NOT EXISTS benchmark_results (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    created_at_ms INTEGER NOT NULL,
                    workload TEXT NOT NULL,
                    parameters_json TEXT NOT NULL,
                    result_json TEXT NOT NULL
                );
                PRAGMA user_version = 1;
                "#,
            )?;
            transaction.commit()?;
        }
        if version < 2 {
            // Metric/time-range queries for historical analysis.
            self.connection.execute_batch(
                "CREATE INDEX IF NOT EXISTS samples_session_metric_time
                     ON samples (session_id, metric_id, timestamp_ms);
                 PRAGMA user_version = 2;",
            )?;
        }
        Ok(())
    }

    /// Mark sessions left active by a previous crash as interrupted.
    ///
    /// This must only be called by the process that owns the application
    /// profile, after acquiring the profile lock, so that a concurrent reader
    /// or exporter can never change a live recording's lifecycle.
    pub fn recover_interrupted_sessions(&mut self) -> Result<usize, StorageError> {
        Ok(self.connection.execute(
            "UPDATE sessions SET status = 'interrupted', ended_at_ms = COALESCE(ended_at_ms, started_at_ms) WHERE status = 'active'",
            [],
        )?)
    }

    pub fn start_session(
        &mut self,
        label: &str,
        started_at_ms: u64,
        interval_ms: u64,
    ) -> Result<i64, StorageError> {
        self.connection.execute(
            "INSERT INTO sessions (label, started_at_ms, status, interval_ms) VALUES (?1, ?2, 'active', ?3)",
            params![label, started_at_ms as i64, interval_ms as i64],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Insert a batch of samples atomically.
    pub fn insert_samples(
        &mut self,
        session_id: i64,
        samples: &[SampleRow],
    ) -> Result<usize, StorageError> {
        if samples.is_empty() {
            return Ok(0);
        }
        let transaction = self.connection.transaction()?;
        {
            let mut statement = transaction.prepare(
                "INSERT OR REPLACE INTO samples (session_id, metric_id, timestamp_ms, value)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for sample in samples {
                statement.execute(params![
                    session_id,
                    sample.metric_id,
                    sample.timestamp_ms as i64,
                    sample.value
                ])?;
            }
        }
        transaction.commit()?;
        Ok(samples.len())
    }

    pub fn finish_session(
        &mut self,
        session_id: i64,
        status: SessionStatus,
        ended_at_ms: u64,
    ) -> Result<(), StorageError> {
        self.connection.execute(
            "UPDATE sessions SET status = ?1, ended_at_ms = ?2 WHERE id = ?3",
            params![status.as_str(), ended_at_ms as i64, session_id],
        )?;
        Ok(())
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT s.id, s.label, s.started_at_ms, s.ended_at_ms, s.status, s.interval_ms,
                    (SELECT COUNT(*) FROM samples WHERE session_id = s.id)
             FROM sessions s ORDER BY s.started_at_ms DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                label: row.get(1)?,
                started_at_ms: row.get::<_, i64>(2)? as u64,
                ended_at_ms: row.get::<_, Option<i64>>(3)?.map(|value| value as u64),
                status: SessionStatus::from_str(&row.get::<_, String>(4)?),
                interval_ms: row.get::<_, i64>(5)? as u64,
                sample_count: row.get::<_, i64>(6)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn session_samples(&self, session_id: i64) -> Result<Vec<SampleRow>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT metric_id, timestamp_ms, value FROM samples
             WHERE session_id = ?1 ORDER BY timestamp_ms, metric_id",
        )?;
        let rows = statement.query_map([session_id], |row| {
            Ok(SampleRow {
                metric_id: row.get(0)?,
                timestamp_ms: row.get::<_, i64>(1)? as u64,
                value: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Delete sessions (and cascade their samples) older than the retention.
    pub fn apply_retention(&mut self, days: u32, now_ms: u64) -> Result<usize, StorageError> {
        let cutoff = now_ms.saturating_sub(days as u64 * 86_400_000);
        let deleted = self.connection.execute(
            "DELETE FROM sessions WHERE started_at_ms < ?1 AND status != 'active'",
            [cutoff as i64],
        )?;
        Ok(deleted)
    }

    pub fn delete_session(&mut self, session_id: i64) -> Result<(), StorageError> {
        self.connection
            .execute("DELETE FROM sessions WHERE id = ?1", [session_id])?;
        Ok(())
    }

    pub fn save_benchmark(
        &self,
        created_at_ms: u64,
        workload: &str,
        parameters_json: &str,
        result_json: &str,
    ) -> Result<i64, StorageError> {
        self.connection.execute(
            "INSERT INTO benchmark_results (created_at_ms, workload, parameters_json, result_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![created_at_ms as i64, workload, parameters_json, result_json],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    pub fn benchmarks(&self) -> Result<Vec<BenchmarkRow>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id, created_at_ms, workload, parameters_json, result_json
             FROM benchmark_results ORDER BY created_at_ms DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(BenchmarkRow {
                id: row.get(0)?,
                created_at_ms: row.get::<_, i64>(1)? as u64,
                workload: row.get(2)?,
                parameters_json: row.get(3)?,
                result_json: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Metrics present in a session with their sample counts.
    pub fn session_metrics(&self, session_id: i64) -> Result<Vec<(String, u64)>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT metric_id, COUNT(*) FROM samples WHERE session_id = ?1
             GROUP BY metric_id ORDER BY metric_id",
        )?;
        let rows = statement.query_map([session_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Bounded, peak-preserving series for one metric and time range.
    ///
    /// Each time bucket contributes its real minimum and maximum samples (in
    /// timestamp order); a bucket containing only missing values contributes an
    /// explicit gap. No intermediate value is fabricated.
    pub fn query_series(
        &self,
        session_id: i64,
        metric: &str,
        start_ms: u64,
        end_ms: u64,
        max_points: usize,
    ) -> Result<Vec<crate::history::SeriesPoint>, StorageError> {
        let span = end_ms.saturating_sub(start_ms).max(1);
        let bucket_ms = (span / max_points.max(3) as u64).max(1);
        let mut aggregator = crate::history::BucketAggregator::new(bucket_ms);
        let mut statement = self.connection.prepare(
            "SELECT timestamp_ms, value FROM samples
             WHERE session_id = ?1 AND metric_id = ?2 AND timestamp_ms BETWEEN ?3 AND ?4
             ORDER BY timestamp_ms",
        )?;
        let mut rows =
            statement.query(params![session_id, metric, start_ms as i64, end_ms as i64])?;
        while let Some(row) = rows.next()? {
            aggregator.push(crate::history::SeriesPoint {
                at_ms: row.get::<_, i64>(0)? as u64,
                value: row.get(1)?,
            });
        }
        Ok(aggregator.finish())
    }

    /// Stream samples in bounded batches without loading a whole session.
    ///
    /// The callback returns `Ok(true)` to continue. Returns the number of rows
    /// delivered, including a final partial batch.
    pub fn for_each_sample(
        &self,
        session_id: i64,
        batch_size: usize,
        mut callback: impl FnMut(&[SampleRow]) -> Result<bool, StorageError>,
    ) -> Result<u64, StorageError> {
        let batch_size = batch_size.max(1);
        let mut statement = self.connection.prepare(
            "SELECT metric_id, timestamp_ms, value FROM samples
             WHERE session_id = ?1 ORDER BY timestamp_ms, metric_id",
        )?;
        let mut rows = statement.query([session_id])?;
        let mut batch = Vec::with_capacity(batch_size);
        let mut delivered = 0u64;
        while let Some(row) = rows.next()? {
            batch.push(SampleRow {
                metric_id: row.get(0)?,
                timestamp_ms: row.get::<_, i64>(1)? as u64,
                value: row.get(2)?,
            });
            if batch.len() >= batch_size {
                delivered += batch.len() as u64;
                if !callback(&batch)? {
                    return Ok(delivered);
                }
                batch.clear();
            }
        }
        if !batch.is_empty() {
            delivered += batch.len() as u64;
            callback(&batch)?;
        }
        Ok(delivered)
    }

    /// Exact min/max/mean and counts; `average` is sample-weighted, not
    /// time-weighted.
    pub fn metric_summary(
        &self,
        session_id: i64,
        metric: &str,
    ) -> Result<MetricSummary, StorageError> {
        Ok(self.connection.query_row(
            "SELECT COUNT(*), COUNT(value), MIN(value), MAX(value), AVG(value),
                    MIN(timestamp_ms), MAX(timestamp_ms)
             FROM samples WHERE session_id = ?1 AND metric_id = ?2",
            params![session_id, metric],
            |row| {
                let samples: i64 = row.get(0)?;
                let valid: i64 = row.get(1)?;
                Ok(MetricSummary {
                    metric: metric.to_string(),
                    samples: samples as u64,
                    valid: valid as u64,
                    missing: (samples - valid) as u64,
                    min: row.get(2)?,
                    max: row.get(3)?,
                    average: row.get(4)?,
                    first_ms: row.get::<_, Option<i64>>(5)?.map(|value| value as u64),
                    last_ms: row.get::<_, Option<i64>>(6)?.map(|value| value as u64),
                })
            },
        )?)
    }

    pub fn sample_count(&self, session_id: i64) -> Result<u64, StorageError> {
        Ok(self.connection.query_row(
            "SELECT COUNT(*) FROM samples WHERE session_id = ?1",
            [session_id],
            |row| row.get::<_, i64>(0),
        )? as u64)
    }

    /// Explicitly delete all stored benchmark results.
    pub fn clear_benchmarks(&mut self) -> Result<usize, StorageError> {
        Ok(self
            .connection
            .execute("DELETE FROM benchmark_results", [])?)
    }

    /// Space used by the database and its WAL/SHM companions, in bytes.
    pub fn usage_bytes(&self) -> u64 {
        if self.path.as_os_str().is_empty() {
            return 0;
        }
        let mut total = std::fs::metadata(&self.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        for suffix in ["-wal", "-shm"] {
            let companion = PathBuf::from(format!("{}{suffix}", self.path.display()));
            total += std::fs::metadata(companion)
                .map(|meta| meta.len())
                .unwrap_or(0);
        }
        total
    }

    pub fn table_count(&self) -> Result<u32, StorageError> {
        Ok(self.connection.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )?)
    }
}

/// Buffered recording writer bound to one session.
pub struct RecordingWriter {
    storage: Storage,
    session_id: i64,
    buffer: Vec<SampleRow>,
    flush_every: usize,
    interval_ms: u64,
}

impl RecordingWriter {
    pub fn start(
        path: &Path,
        label: &str,
        started_at_ms: u64,
        interval_ms: u64,
    ) -> Result<Self, StorageError> {
        Self::start_with_timeout(
            path,
            label,
            started_at_ms,
            interval_ms,
            Duration::from_secs(5),
        )
    }

    /// Start a recording with a short busy timeout for background use.
    pub fn start_with_timeout(
        path: &Path,
        label: &str,
        started_at_ms: u64,
        interval_ms: u64,
        busy_timeout: Duration,
    ) -> Result<Self, StorageError> {
        let storage = Storage::open_with_timeout(path, busy_timeout)?;
        Self::from_storage(storage, label, started_at_ms, interval_ms)
    }

    /// Attach a writer to an already opened storage (used by tests and the
    /// recording service).
    pub fn from_storage(
        mut storage: Storage,
        label: &str,
        started_at_ms: u64,
        interval_ms: u64,
    ) -> Result<Self, StorageError> {
        let session_id = storage.start_session(label, started_at_ms, interval_ms)?;
        Ok(Self {
            storage,
            session_id,
            buffer: Vec::new(),
            flush_every: DEFAULT_FLUSH_EVERY,
            interval_ms,
        })
    }

    pub fn session_id(&self) -> i64 {
        self.session_id
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_ms
    }

    pub fn push(
        &mut self,
        metric_id: &str,
        timestamp_ms: u64,
        value: Option<f64>,
    ) -> Result<(), StorageError> {
        self.buffer.push(SampleRow {
            metric_id: metric_id.to_string(),
            timestamp_ms,
            value,
        });
        if self.buffer.len() >= self.flush_every {
            self.flush()?;
        }
        Ok(())
    }

    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    /// Insert one batch of samples.
    pub fn insert_batch(&mut self, samples: &[SampleRow]) -> Result<usize, StorageError> {
        self.storage.insert_samples(self.session_id, samples)
    }

    /// Flush buffered samples.
    ///
    /// The buffer is cleared only after a successful transaction, so a failed
    /// write never silently discards telemetry.
    pub fn flush(&mut self) -> Result<usize, StorageError> {
        if self.buffer.is_empty() {
            return Ok(0);
        }
        let inserted = self.storage.insert_samples(self.session_id, &self.buffer)?;
        self.buffer.clear();
        Ok(inserted)
    }

    /// Flush pending samples and close the session in place, so a transient
    /// database lock can be retried by the caller.
    ///
    /// The session is closed even when the final flush fails, so it cannot stay
    /// `active` forever; the first error is still returned.
    pub fn close(&mut self, status: SessionStatus, ended_at_ms: u64) -> Result<(), StorageError> {
        let flushed = self.flush();
        let closed = self
            .storage
            .finish_session(self.session_id, status, ended_at_ms);
        flushed.and(closed)
    }

    /// Flush pending samples and close the session.
    pub fn finish(mut self, status: SessionStatus, ended_at_ms: u64) -> Result<(), StorageError> {
        self.close(status, ended_at_ms)
    }
}

/// Maximum number of queued sample batches between the sampling worker and
/// the recording writer. Together with the writer's own batch this bounds
/// recording memory.
pub const RECORDING_QUEUE_BATCHES: usize = 8;

/// Lifecycle of a recording, as observed by the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordingState {
    #[default]
    Idle,
    Recording,
    Paused,
    Failed,
    Completed,
}

impl RecordingState {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Idle => "history.idle",
            Self::Recording => "history.active",
            Self::Paused => "history.paused",
            Self::Failed => "history.failed",
            Self::Completed => "history.completed",
        }
    }
}

/// Shared, bounded recording status read by the UI.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordingStatus {
    pub state: RecordingState,
    pub session_id: i64,
    pub started_at_ms: u64,
    pub samples_written: u64,
    /// Batches discarded because the writer could not keep up.
    pub batches_dropped: u64,
    pub error: Option<String>,
}

enum RecordingMessage {
    Samples(Vec<SampleRow>),
    Stop,
}

fn lock_status(status: &Mutex<RecordingStatus>) -> std::sync::MutexGuard<'_, RecordingStatus> {
    status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Producer side of a recording, cloned into the sampling worker.
#[derive(Clone)]
pub struct RecordingFeed {
    sender: SyncSender<RecordingMessage>,
    status: Arc<Mutex<RecordingStatus>>,
    paused: Arc<AtomicBool>,
    /// Set when the owner deliberately stops; late submissions are ignored
    /// instead of being misreported as a worker failure.
    stopping: Arc<AtomicBool>,
}

impl RecordingFeed {
    /// Submit one batch without blocking. The queue is bounded; overflow is
    /// counted and reported rather than growing memory.
    pub fn submit(&self, samples: Vec<SampleRow>) {
        if samples.is_empty()
            || self.paused.load(Ordering::Relaxed)
            || self.stopping.load(Ordering::Relaxed)
        {
            return;
        }
        match self.sender.try_send(RecordingMessage::Samples(samples)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                lock_status(&self.status).batches_dropped += 1;
            }
            Err(TrySendError::Disconnected(_)) => {
                let mut status = lock_status(&self.status);
                if matches!(
                    status.state,
                    RecordingState::Recording | RecordingState::Paused
                ) {
                    status.state = RecordingState::Failed;
                    status
                        .error
                        .get_or_insert_with(|| "recording worker stopped unexpectedly".to_string());
                }
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
        let mut status = lock_status(&self.status);
        status.state = if paused {
            RecordingState::Paused
        } else {
            RecordingState::Recording
        };
    }

    pub fn status(&self) -> RecordingStatus {
        lock_status(&self.status).clone()
    }
}

/// Owns the recording writer thread for one session.
pub struct RecordingSession {
    feed: RecordingFeed,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl RecordingSession {
    /// Open the database, create the session and start the writer thread.
    pub fn start(
        path: &Path,
        label: &str,
        interval_ms: u64,
        busy_timeout: Duration,
    ) -> Result<Self, StorageError> {
        let started_at_ms = unix_millis();
        let storage = Storage::open_with_timeout(path, busy_timeout)?;
        let writer = RecordingWriter::from_storage(storage, label, started_at_ms, interval_ms)?;
        let status = Arc::new(Mutex::new(RecordingStatus {
            state: RecordingState::Recording,
            session_id: writer.session_id(),
            started_at_ms,
            ..Default::default()
        }));
        let (sender, receiver) = sync_channel(RECORDING_QUEUE_BATCHES);
        let worker_status = Arc::clone(&status);
        let handle = std::thread::Builder::new()
            .name("hardwarescope-recording".to_string())
            .spawn(move || recording_worker(writer, receiver, worker_status))?;
        Ok(Self {
            feed: RecordingFeed {
                sender,
                status,
                paused: Arc::new(AtomicBool::new(false)),
                stopping: Arc::new(AtomicBool::new(false)),
            },
            handle: Some(handle),
        })
    }

    pub fn feed(&self) -> RecordingFeed {
        self.feed.clone()
    }

    pub fn status(&self) -> RecordingStatus {
        self.feed.status()
    }

    pub fn set_paused(&self, paused: bool) {
        self.feed.set_paused(paused);
    }

    /// Ask the writer to finish and wait for it. Bounded by the short SQLite
    /// busy timeout, never by an unbounded lock wait.
    pub fn stop(mut self) -> RecordingStatus {
        self.feed.stopping.store(true, Ordering::Relaxed);
        let _ = self.feed.sender.send(RecordingMessage::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.feed.status()
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.feed.stopping.store(true, Ordering::Relaxed);
            let _ = self.feed.sender.send(RecordingMessage::Stop);
            let _ = handle.join();
        }
    }
}

fn recording_worker(
    mut writer: RecordingWriter,
    receiver: Receiver<RecordingMessage>,
    status: Arc<Mutex<RecordingStatus>>,
) {
    let mut failure: Option<String> = None;
    'outer: while let Ok(message) = receiver.recv() {
        match message {
            RecordingMessage::Samples(batch) => {
                let mut attempts = 0u32;
                loop {
                    match writer.insert_batch(&batch) {
                        Ok(count) => {
                            lock_status(&status).samples_written += count as u64;
                            break;
                        }
                        Err(_error) if attempts < 2 => {
                            attempts += 1;
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Err(error) => {
                            failure = Some(format!("database write failed: {error}"));
                            break 'outer;
                        }
                    }
                }
            }
            RecordingMessage::Stop => break,
        }
    }

    let ended_at_ms = unix_millis();
    let close_status = if failure.is_some() {
        SessionStatus::Interrupted
    } else {
        SessionStatus::Completed
    };
    // Report a write failure immediately; closing is retried briefly so a
    // transient lock cannot leave the session `active` forever.
    if let Some(error) = &failure {
        let mut status = lock_status(&status);
        status.state = RecordingState::Failed;
        status.error = Some(error.clone());
    }
    let mut close_result = Ok(());
    for attempt in 0..10 {
        match writer.close(close_status, ended_at_ms) {
            Ok(()) => {
                close_result = Ok(());
                break;
            }
            Err(error) => {
                close_result = Err(error);
                if attempt < 9 {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
    if failure.is_none() {
        let mut status = lock_status(&status);
        match close_result {
            Ok(()) => status.state = RecordingState::Completed,
            Err(error) => {
                status.state = RecordingState::Failed;
                status.error = Some(error.to_string());
            }
        }
    }
}

/// Build recording rows from a coherent snapshot using the same metric model
/// as reports and the CLI.
pub fn sample_rows_from_snapshot(snapshot: &Snapshot) -> Vec<SampleRow> {
    flatten_snapshot(snapshot, snapshot.sampled_at_ms)
        .into_iter()
        .map(|metric| SampleRow {
            metric_id: metric.id,
            timestamp_ms: metric.timestamp_ms,
            value: metric.value,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(metric: &str, at: u64, value: Option<f64>) -> SampleRow {
        SampleRow {
            metric_id: metric.to_string(),
            timestamp_ms: at,
            value,
        }
    }

    #[test]
    fn schema_is_created_and_migration_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite3");
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        assert!(storage.table_count().unwrap() >= 3);
        drop(storage);
        let reopened = Storage::open(&path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn session_and_samples_round_trip() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("test", 1000, 1000).unwrap();
        let inserted = storage
            .insert_samples(
                id,
                &[
                    sample("cpu.usage", 1, Some(12.5)),
                    sample("mem.used", 1, None),
                ],
            )
            .unwrap();
        assert_eq!(inserted, 2);
        let samples = storage.session_samples(id).unwrap();
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].value, Some(12.5));
        assert_eq!(samples[1].value, None, "missing values stay missing");
        storage
            .finish_session(id, SessionStatus::Completed, 2000)
            .unwrap();
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Completed);
        assert_eq!(sessions[0].sample_count, 2);
    }

    #[test]
    fn interrupted_sessions_are_recovered_only_explicitly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            storage.start_session("crashed", 1, 1000).unwrap();
        }
        // Opening another connection (export, inspection) must not change a
        // live or interrupted recording's lifecycle.
        {
            let storage = Storage::open(&path).unwrap();
            assert_eq!(storage.sessions().unwrap()[0].status, SessionStatus::Active);
        }
        {
            let read_only = Storage::open_read_only(&path).unwrap();
            assert_eq!(
                read_only.sessions().unwrap()[0].status,
                SessionStatus::Active
            );
        }
        let mut owner = Storage::open(&path).unwrap();
        assert_eq!(owner.recover_interrupted_sessions().unwrap(), 1);
        assert_eq!(
            owner.sessions().unwrap()[0].status,
            SessionStatus::Interrupted
        );
        // Recovery is idempotent.
        assert_eq!(owner.recover_interrupted_sessions().unwrap(), 0);
    }

    #[test]
    fn read_only_connections_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            storage.start_session("keep", 1, 1000).unwrap();
        }
        let mut read_only = Storage::open_read_only(&path).unwrap();
        assert_eq!(read_only.sessions().unwrap().len(), 1);
        assert!(read_only.start_session("forbidden", 2, 1000).is_err());
    }

    #[test]
    fn failed_flush_keeps_buffered_samples() {
        let storage = Storage::in_memory().unwrap();
        let mut writer = RecordingWriter::from_storage(storage, "test", 1, 1000).unwrap();
        writer
            .storage
            .connection
            .execute_batch(
                "CREATE TRIGGER fail_insert BEFORE INSERT ON samples \
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            )
            .unwrap();
        writer.push("metric", 1, Some(1.0)).unwrap();
        writer.push("metric", 2, Some(2.0)).unwrap();
        assert_eq!(writer.buffered(), 2);
        assert!(writer.flush().is_err());
        assert_eq!(writer.buffered(), 2, "failed write must retain samples");
        writer
            .storage
            .connection
            .execute_batch("DROP TRIGGER fail_insert;")
            .unwrap();
        assert_eq!(writer.flush().unwrap(), 2);
        assert_eq!(writer.buffered(), 0);
    }

    #[test]
    fn streaming_export_is_batched_and_stoppable() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("stream", 1, 1000).unwrap();
        let batch: Vec<SampleRow> = (0..2500)
            .map(|index| sample("cpu.usage", index, Some(index as f64)))
            .collect();
        for chunk in batch.chunks(500) {
            storage.insert_samples(id, chunk).unwrap();
        }
        assert_eq!(storage.sample_count(id).unwrap(), 2500);
        let mut batches = Vec::new();
        let delivered = storage
            .for_each_sample(id, 100, |rows| {
                batches.push(rows.len());
                Ok(true)
            })
            .unwrap();
        assert_eq!(delivered, 2500);
        assert_eq!(batches.iter().sum::<usize>(), 2500);
        assert!(batches.iter().all(|size| *size <= 100));
        // Early stop returns only what was delivered.
        let mut seen = 0usize;
        let delivered = storage
            .for_each_sample(id, 100, |rows| {
                seen += rows.len();
                Ok(seen < 200)
            })
            .unwrap();
        assert_eq!(delivered, 200);
    }

    #[test]
    fn recording_service_writes_all_batches_and_reports_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.sqlite3");
        let session =
            RecordingSession::start(&path, "service", 1000, Duration::from_millis(500)).unwrap();
        let feed = session.feed();
        for index in 0..5u64 {
            feed.submit(vec![sample("metric", index, Some(index as f64))]);
        }
        let status = session.stop();
        assert_eq!(status.state, RecordingState::Completed, "{status:?}");
        assert_eq!(status.samples_written, 5);
        assert_eq!(status.batches_dropped, 0);
        let storage = Storage::open_read_only(&path).unwrap();
        assert_eq!(storage.session_samples(status.session_id).unwrap().len(), 5);
    }

    #[test]
    fn recording_write_failure_is_reported_and_session_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.sqlite3");
        let session =
            RecordingSession::start(&path, "locked", 1000, Duration::from_millis(250)).unwrap();
        let feed = session.feed();
        // Hold a write lock from another connection.
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE;").unwrap();
        feed.submit(vec![sample("metric", 1, Some(1.0))]);
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let mut status = feed.status();
        while status.state == RecordingState::Recording && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            status = feed.status();
        }
        blocker.execute_batch("ROLLBACK;").unwrap();
        drop(blocker);
        assert_eq!(status.state, RecordingState::Failed, "{status:?}");
        assert!(status.error.is_some());
        assert_eq!(status.samples_written, 0);
        let final_status = session.stop();
        assert_eq!(final_status.state, RecordingState::Failed);
        let storage = Storage::open_read_only(&path).unwrap();
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Interrupted);
    }

    #[test]
    fn recording_queue_overflow_is_counted_not_unbounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overflow.sqlite3");
        let session =
            RecordingSession::start(&path, "overflow", 1000, Duration::from_millis(500)).unwrap();
        let feed = session.feed();
        // No consumer can be this slow in practice, but the queue policy must
        // be deterministic: submitting far more batches than the queue holds
        // counts the excess instead of growing memory.
        for index in 0..(RECORDING_QUEUE_BATCHES as u64 * 20) {
            feed.submit(vec![sample("metric", index, Some(index as f64))]);
        }
        let status = session.stop();
        let submitted = RECORDING_QUEUE_BATCHES as u64 * 20;
        assert!(
            status.batches_dropped > 0,
            "the bounded queue must report overflow: {status:?}"
        );
        assert_eq!(status.samples_written + status.batches_dropped, submitted);
    }

    #[test]
    fn retention_keeps_recent_sessions() {
        let mut storage = Storage::in_memory().unwrap();
        let old = storage.start_session("old", 1_000, 1000).unwrap();
        storage
            .finish_session(old, SessionStatus::Completed, 2_000)
            .unwrap();
        let recent = storage
            .start_session("recent", 10_000_000_000, 1000)
            .unwrap();
        storage
            .finish_session(recent, SessionStatus::Completed, 10_000_001_000)
            .unwrap();
        let deleted = storage
            .apply_retention(7, 10_000_000_000 + 86_400_000)
            .unwrap();
        assert_eq!(deleted, 1);
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].label, "recent");
    }

    #[test]
    fn deleting_a_session_cascades_samples() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("x", 1, 1000).unwrap();
        storage
            .insert_samples(id, &[sample("a", 1, Some(1.0))])
            .unwrap();
        storage.delete_session(id).unwrap();
        assert!(storage.session_samples(id).unwrap().is_empty());
    }

    #[test]
    fn historical_queries_are_bounded_and_preserve_peaks() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("history", 0, 1000).unwrap();
        let mut rows = Vec::new();
        for index in 0..10_000u64 {
            let value = if index == 4321 {
                Some(999.0)
            } else if index == 8000 {
                None
            } else {
                Some((index % 50) as f64)
            };
            rows.push(sample("cpu.usage", index * 1000, value));
        }
        for chunk in rows.chunks(500) {
            storage.insert_samples(id, chunk).unwrap();
        }
        let metrics = storage.session_metrics(id).unwrap();
        assert_eq!(metrics, vec![("cpu.usage".to_string(), 10_000)]);

        let summary = storage.metric_summary(id, "cpu.usage").unwrap();
        assert_eq!(summary.samples, 10_000);
        assert_eq!(summary.valid, 9_999);
        assert_eq!(summary.missing, 1);
        assert_eq!(summary.min, Some(0.0));
        assert_eq!(summary.max, Some(999.0));
        assert_eq!(summary.first_ms, Some(0));
        assert_eq!(summary.last_ms, Some(9_999_000));

        let series = storage
            .query_series(id, "cpu.usage", 0, 9_999_000, 100)
            .unwrap();
        assert!(series.len() <= 202, "bounded output, got {}", series.len());
        assert!(
            series.iter().any(|point| point.value == Some(999.0)),
            "peak preserved"
        );
        assert!(series.windows(2).all(|pair| pair[0].at_ms <= pair[1].at_ms));
        // A narrow range around the missing sample keeps the explicit gap.
        let gap = storage
            .query_series(id, "cpu.usage", 8_000_000, 8_001_500, 100)
            .unwrap();
        assert!(
            gap.iter().any(|point| point.value.is_none()),
            "gap preserved: {gap:?}"
        );
        // A metric with no data returns an empty series, not a fabricated zero.
        assert!(
            storage
                .query_series(id, "missing.metric", 0, u64::MAX, 100)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn version_1_database_migrates_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v1.sqlite3");
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, label TEXT NOT NULL,
                        started_at_ms INTEGER NOT NULL, ended_at_ms INTEGER, status TEXT NOT NULL,
                        interval_ms INTEGER NOT NULL);
                     CREATE TABLE samples (session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                        metric_id TEXT NOT NULL, timestamp_ms INTEGER NOT NULL, value REAL,
                        PRIMARY KEY (session_id, metric_id, timestamp_ms));
                     CREATE TABLE benchmark_results (id INTEGER PRIMARY KEY AUTOINCREMENT,
                        created_at_ms INTEGER NOT NULL, workload TEXT NOT NULL,
                        parameters_json TEXT NOT NULL, result_json TEXT NOT NULL);
                     INSERT INTO sessions (label, started_at_ms, status, interval_ms) VALUES ('old', 1, 'completed', 1000);
                     INSERT INTO samples VALUES (1, 'm', 1, 2.5);
                     PRAGMA user_version = 1;",
                )
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), 2);
        assert_eq!(storage.sessions().unwrap()[0].label, "old");
        assert_eq!(storage.session_samples(1).unwrap()[0].value, Some(2.5));
        let index: i64 = storage
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'samples_session_metric_time'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    #[test]
    fn benchmark_results_round_trip() {
        let storage = Storage::in_memory().unwrap();
        storage
            .save_benchmark(123, "cpu_integer", r#"{"duration":1}"#, r#"{"ops":42}"#)
            .unwrap();
        let rows = storage.benchmarks().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].workload, "cpu_integer");
        assert!(rows[0].result_json.contains("42"));
    }

    #[test]
    fn recording_writer_batches_and_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rec.sqlite3");
        let mut writer = RecordingWriter::start(&path, "rec", 100, 1000).unwrap();
        for index in 0..10 {
            writer.push("cpu.usage", index, Some(index as f64)).unwrap();
        }
        assert_eq!(writer.buffered(), 10);
        writer.finish(SessionStatus::Completed, 200).unwrap();
        let storage = Storage::open(&path).unwrap();
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions[0].sample_count, 10);
        assert_eq!(sessions[0].status, SessionStatus::Completed);
        assert!(storage.usage_bytes() > 0);
    }

    #[test]
    fn corrupt_database_is_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.sqlite3");
        std::fs::write(&path, b"this is definitely not a sqlite database").unwrap();
        assert!(Storage::open(&path).is_err());
    }

    #[test]
    fn newer_schema_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("future.sqlite3");
        {
            let connection = Connection::open(&path).unwrap();
            connection.pragma_update(None, "user_version", 99).unwrap();
        }
        assert!(matches!(
            Storage::open(&path),
            Err(StorageError::UnsupportedSchema { found: 99, .. })
        ));
    }
}
