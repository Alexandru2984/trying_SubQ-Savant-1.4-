//! Local SQLite persistence for opt-in recordings and benchmark results.
//!
//! Ordinary monitoring performs no database writes. Writes are batched in
//! transactions, schemas are versioned through `PRAGMA user_version`, and
//! recordings interrupted by a crash are marked as such on the next start.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

/// Current schema version.
pub const SCHEMA_VERSION: u32 = 1;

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
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut storage = Self {
            connection,
            path: path.to_path_buf(),
        };
        storage.migrate()?;
        storage.mark_interrupted_sessions()?;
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
        Ok(())
    }

    /// Mark sessions left active by a previous crash as interrupted.
    pub fn mark_interrupted_sessions(&mut self) -> Result<usize, StorageError> {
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
        let mut storage = Storage::open(path)?;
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

    pub fn flush(&mut self) -> Result<usize, StorageError> {
        let samples = std::mem::take(&mut self.buffer);
        self.storage.insert_samples(self.session_id, &samples)
    }

    /// Flush pending samples and close the session.
    pub fn finish(mut self, status: SessionStatus, ended_at_ms: u64) -> Result<(), StorageError> {
        self.flush()?;
        self.storage
            .finish_session(self.session_id, status, ended_at_ms)
    }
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
    fn interrupted_sessions_are_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            storage.start_session("crashed", 1, 1000).unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Interrupted);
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
