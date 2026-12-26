//! Local SQLite persistence for opt-in recordings and benchmark results.
//!
//! Ordinary monitoring performs no database writes. Writes are batched in
//! transactions, schemas are versioned through `PRAGMA user_version`, and
//! recordings interrupted by a crash are marked as such on the next start.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension as _, params, params_from_iter};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::benchmark::BenchmarkTelemetryLink;
use crate::health::HealthProfile;
use crate::incident::{
    Diagnosis, EventCategory, Incident, IncidentEvent, IncidentSeverity, Provenance,
    ResolutionStatus, TimelineFilter,
};
use crate::metrics::flatten_snapshot;
use crate::model::snapshot::Snapshot;
use crate::model::unix_millis;

/// Current schema version.
pub const SCHEMA_VERSION: u32 = 14;

/// Resolution maintained continuously by database triggers while recording.
/// Exact p95 is available after an explicit rebuild because a percentile cannot
/// be maintained exactly from min/max/mean alone.
pub const CONTINUOUS_AGGREGATE_RESOLUTION_MS: u32 = 60_000;

/// Largest timestamp representable by SQLite's signed INTEGER.
pub const MAX_TIMESTAMP_MS: u64 = i64::MAX as u64;

fn to_sql_timestamp(value: u64) -> Result<i64, StorageError> {
    i64::try_from(value).map_err(|_| StorageError::InvalidTimestamp(value))
}

fn from_sql_timestamp(value: i64) -> Result<u64, StorageError> {
    u64::try_from(value).map_err(|_| StorageError::CorruptTimestamp(value))
}

fn from_sql_optional_timestamp(value: Option<i64>) -> Result<Option<u64>, StorageError> {
    value.map(from_sql_timestamp).transpose()
}

fn bounded_json<T: Serialize>(value: &T) -> Result<String, StorageError> {
    let json = serde_json::to_string(value)
        .map_err(|error| StorageError::InvalidIncident(error.to_string()))?;
    if json.len() > MAX_INCIDENT_JSON_BYTES {
        return Err(StorageError::InvalidIncident(format!(
            "JSON section exceeds {MAX_INCIDENT_JSON_BYTES} bytes"
        )));
    }
    Ok(json)
}

fn parse_json_vec<T: DeserializeOwned>(text: &str, what: &str) -> Result<Vec<T>, StorageError> {
    serde_json::from_str(text)
        .map_err(|error| StorageError::InvalidIncident(format!("{what}: {error}")))
}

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
    #[error("timestamp {0} is outside the supported SQLite range")]
    InvalidTimestamp(u64),
    #[error("database contains an invalid negative timestamp {0}")]
    CorruptTimestamp(i64),
    #[error("invalid time range: start {start} is after end {end}")]
    InvalidRange { start: u64, end: u64 },
    #[error("invalid hardware snapshot: {0}")]
    InvalidSnapshot(String),
    #[error("invalid recording metadata: {0}")]
    InvalidMetadata(String),
    #[error("invalid incident data: {0}")]
    InvalidIncident(String),
    #[error("database integrity check failed: {0}")]
    CorruptDatabase(String),
    #[error("invalid health profile: {0}")]
    InvalidHealth(String),
    #[error("invalid percentile fraction {0}")]
    InvalidFraction(f64),
    #[error("invalid behavioral profile: {0}")]
    InvalidProfile(String),
    #[error("invalid energy measurement: {0}")]
    InvalidEnergy(String),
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
    pub description: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub status: SessionStatus,
    pub interval_ms: u64,
    pub sample_count: u64,
}

/// Exact statistics for one metric in one session.
#[derive(Debug, Clone, Default, PartialEq)]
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

/// Result of an explicit session deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    NotFound,
    /// The session is still being recorded and was left untouched.
    ProtectedActive,
}

/// Bounded session-list filter.
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub search: Option<String>,
    pub status: Option<SessionStatus>,
}

/// One persisted configuration snapshot (metadata only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigurationSnapshotRow {
    pub id: i64,
    pub observed_at_ms: u64,
    pub app_version: String,
    pub format_version: u32,
    pub digest: String,
    pub component_count: u32,
}

/// One persisted power/energy observation (metadata only).
#[derive(Debug, Clone, PartialEq)]
pub struct EnergyObservationRow {
    pub id: i64,
    pub at_ms: u64,
    pub domain: String,
    pub kind: String,
    pub quality: String,
    pub power_watts: Option<f64>,
    pub energy_joules: Option<f64>,
    pub source: String,
    pub digest: String,
}

/// One persisted behavioral profile revision (metadata only).
#[derive(Debug, Clone, PartialEq)]
pub struct BehavioralProfileRow {
    pub id: i64,
    pub key: crate::profile::ProfileKey,
    pub revision: u32,
    pub created_at_ms: u64,
    pub lifecycle: String,
    pub confidence: String,
    pub valid_samples: u64,
    pub median: Option<f64>,
    pub mad: Option<f64>,
    pub digest: String,
}

/// Metadata of a saved hardware snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSnapshot {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub created_at_ms: u64,
    pub format_version: u32,
}

/// Sessions that a retention policy would remove.
#[derive(Debug, Clone, PartialEq)]
pub struct RetentionPreview {
    pub sessions: Vec<SessionRow>,
    pub total_samples: u64,
}

/// One bounded page of sessions plus the total matching count.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionPage {
    pub sessions: Vec<SessionRow>,
    pub total: u64,
}

/// Resolutions rebuilt by default for historical recordings.
pub const DEFAULT_AGGREGATE_RESOLUTIONS_MS: [u32; 3] = [10_000, 60_000, 300_000];
/// Upper bound for values retained while computing one aggregate bucket.
pub const MAX_AGGREGATE_BUCKET_VALUES: usize = 8192;
/// Largest accepted incident payload section.
pub const MAX_INCIDENT_JSON_BYTES: usize = 4 * 1024 * 1024;

/// One multi-resolution aggregate bucket.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregatePoint {
    pub metric_id: String,
    pub resolution_ms: u32,
    pub bucket_start_ms: u64,
    pub bucket_end_ms: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub p95: Option<f64>,
    pub samples: u64,
    pub missing: u64,
}

/// Incident metadata for a bounded list view.
#[derive(Debug, Clone, PartialEq)]
pub struct IncidentRow {
    pub id: i64,
    pub external_id: String,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub severity: IncidentSeverity,
    pub status: ResolutionStatus,
    pub title_key: String,
    pub summary: String,
    pub components: Vec<String>,
    pub event_count: u64,
}

/// Metadata for a persisted health profile.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedHealthProfile {
    pub id: i64,
    pub external_id: String,
    pub created_at_ms: u64,
    pub session_id: Option<i64>,
    pub app_version: String,
    pub overall_state: crate::health::HealthState,
    pub component_count: u32,
}

/// A persisted timeline event plus its incident identifier.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredTimelineEvent {
    pub incident_external_id: String,
    pub event: IncidentEvent,
}

#[derive(Debug, Default)]
struct AggregateAccumulator {
    values: Vec<f64>,
    valid: u64,
    missing: u64,
    sum: f64,
    min: Option<f64>,
    max: Option<f64>,
    p95_overflow: bool,
}

impl AggregateAccumulator {
    fn observe(&mut self, value: Option<f64>) {
        match value.filter(|value| value.is_finite()) {
            Some(value) => {
                self.valid = self.valid.saturating_add(1);
                self.sum += value;
                self.min = Some(self.min.map_or(value, |current| current.min(value)));
                self.max = Some(self.max.map_or(value, |current| current.max(value)));
                if self.values.len() < MAX_AGGREGATE_BUCKET_VALUES {
                    self.values.push(value);
                } else {
                    self.p95_overflow = true;
                }
            }
            None => self.missing = self.missing.saturating_add(1),
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn flush(
        &mut self,
        statement: &mut rusqlite::Statement<'_>,
        session_id: i64,
        metric_id: &str,
        resolution_ms: i64,
        bucket_start_ms: i64,
    ) -> Result<(), StorageError> {
        let mean = (self.valid > 0).then(|| self.sum / self.valid as f64);
        let p95 = if self.p95_overflow || self.valid == 0 {
            None
        } else {
            self.values.sort_by(f64::total_cmp);
            Some(nearest_rank(&self.values, 0.95))
        };
        statement.execute(params![
            session_id,
            metric_id,
            resolution_ms,
            bucket_start_ms,
            bucket_start_ms.saturating_add(resolution_ms.saturating_sub(1)),
            self.min,
            self.max,
            mean,
            p95,
            self.valid as i64,
            self.missing as i64,
        ])?;
        self.reset();
        Ok(())
    }
}

fn nearest_rank(sorted: &[f64], fraction: f64) -> f64 {
    let rank = ((sorted.len() as f64 * fraction).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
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

    /// Current `PRAGMA user_version` of the opened database.
    pub fn schema_version(&self) -> Result<u32, StorageError> {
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
            // Metric/time-range queries for historical analysis. Transactional
            // like every other step so an interruption cannot leave an index
            // without its version marker.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE INDEX IF NOT EXISTS samples_session_metric_time
                     ON samples (session_id, metric_id, timestamp_ms);
                 PRAGMA user_version = 2;",
            )?;
            transaction.commit()?;
        }
        if version < 3 {
            // The explicit index duplicated the PRIMARY KEY index
            // (session_id, metric_id, timestamp_ms); EXPLAIN QUERY PLAN shows
            // SQLite already uses the primary-key index for historical range
            // queries. Remove it atomically to avoid write amplification.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "DROP INDEX IF EXISTS samples_session_metric_time;
                 PRAGMA user_version = 3;",
            )?;
            transaction.commit()?;
        }
        if version < 4 {
            // Saved hardware configuration snapshots.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS hardware_snapshots (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     name TEXT NOT NULL,
                     description TEXT NOT NULL DEFAULT '',
                     created_at_ms INTEGER NOT NULL,
                     format_version INTEGER NOT NULL,
                     payload TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS hardware_snapshots_created
                     ON hardware_snapshots (created_at_ms DESC, id DESC);
                 PRAGMA user_version = 4;",
            )?;
            transaction.commit()?;
        }
        if version < 5 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "ALTER TABLE sessions ADD COLUMN description TEXT NOT NULL DEFAULT '';
                 PRAGMA user_version = 5;",
            )?;
            transaction.commit()?;
        }
        if version < 6 {
            // Investigation incidents, their evidence-bearing events and
            // multi-resolution historical aggregates. Additive only: existing
            // recordings and snapshots are untouched.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS incidents (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     external_id TEXT NOT NULL UNIQUE,
                     started_at_ms INTEGER NOT NULL,
                     updated_at_ms INTEGER NOT NULL,
                     ended_at_ms INTEGER,
                     severity TEXT NOT NULL,
                     status TEXT NOT NULL,
                     title_key TEXT NOT NULL,
                     summary TEXT NOT NULL DEFAULT '',
                     components_json TEXT NOT NULL DEFAULT '[]',
                     session_id INTEGER REFERENCES sessions(id) ON DELETE SET NULL,
                     created_at_ms INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS incidents_started
                     ON incidents (started_at_ms DESC, id DESC);
                 CREATE INDEX IF NOT EXISTS incidents_status
                     ON incidents (status, started_at_ms DESC);
                 CREATE TABLE IF NOT EXISTS incident_events (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     event_id TEXT NOT NULL UNIQUE,
                     incident_id INTEGER NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
                     at_ms INTEGER NOT NULL,
                     monotonic_ms INTEGER,
                     last_seen_ms INTEGER NOT NULL,
                     category TEXT NOT NULL,
                     severity TEXT NOT NULL,
                     component TEXT,
                     sensor_id TEXT,
                     title_key TEXT NOT NULL,
                     summary TEXT NOT NULL DEFAULT '',
                     duration_ms INTEGER,
                     resolution TEXT NOT NULL,
                     provenance_source TEXT NOT NULL,
                     replay INTEGER NOT NULL DEFAULT 0,
                     synthetic INTEGER NOT NULL DEFAULT 0,
                     occurrence_count INTEGER NOT NULL DEFAULT 1,
                     evidence_json TEXT NOT NULL DEFAULT '[]'
                 );
                 CREATE INDEX IF NOT EXISTS incident_events_time
                     ON incident_events (at_ms DESC, id DESC);
                 CREATE INDEX IF NOT EXISTS incident_events_component
                     ON incident_events (component, at_ms DESC);
                 CREATE INDEX IF NOT EXISTS incident_events_category
                     ON incident_events (category, at_ms DESC);
                 CREATE INDEX IF NOT EXISTS incident_events_severity
                     ON incident_events (severity, at_ms DESC);
                 CREATE INDEX IF NOT EXISTS incident_events_incident
                     ON incident_events (incident_id, at_ms);
                 CREATE TABLE IF NOT EXISTS incident_diagnoses (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     incident_id INTEGER NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
                     diagnosis_id TEXT NOT NULL,
                     payload_json TEXT NOT NULL,
                     UNIQUE(incident_id, diagnosis_id)
                 );
                 CREATE TABLE IF NOT EXISTS metric_aggregates (
                     session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                     metric_id TEXT NOT NULL,
                     resolution_ms INTEGER NOT NULL,
                     bucket_start_ms INTEGER NOT NULL,
                     bucket_end_ms INTEGER NOT NULL,
                     min_value REAL,
                     max_value REAL,
                     mean_value REAL,
                     p95_value REAL,
                     sample_count INTEGER NOT NULL,
                     missing_count INTEGER NOT NULL,
                     PRIMARY KEY (session_id, metric_id, resolution_ms, bucket_start_ms)
                 );
                 CREATE INDEX IF NOT EXISTS metric_aggregates_session
                     ON metric_aggregates (session_id, resolution_ms, bucket_start_ms);
                 PRAGMA user_version = 6;",
            )?;
            transaction.commit()?;
        }
        if version < 7 {
            // Continuously maintain one coarse aggregate resolution from the
            // recording stream. Duplicate UPSERTs recompute their bucket so
            // retries cannot double-count. Exact p95 remains a rebuild concern.
            let resolution = CONTINUOUS_AGGREGATE_RESOLUTION_MS;
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(&format!(
                r#"
                CREATE TRIGGER IF NOT EXISTS samples_aggregate_insert
                AFTER INSERT ON samples
                WHEN NEW.metric_id NOT LIKE 'marker.%'
                BEGIN
                    INSERT INTO metric_aggregates (
                        session_id, metric_id, resolution_ms, bucket_start_ms, bucket_end_ms,
                        min_value, max_value, mean_value, p95_value, sample_count, missing_count
                    ) VALUES (
                        NEW.session_id, NEW.metric_id, {resolution},
                        (NEW.timestamp_ms / {resolution}) * {resolution},
                        ((NEW.timestamp_ms / {resolution}) * {resolution}) + {resolution} - 1,
                        NEW.value, NEW.value, NEW.value, NULL,
                        CASE WHEN NEW.value IS NULL THEN 0 ELSE 1 END,
                        CASE WHEN NEW.value IS NULL THEN 1 ELSE 0 END
                    )
                    ON CONFLICT(session_id, metric_id, resolution_ms, bucket_start_ms)
                    DO UPDATE SET
                        bucket_end_ms = excluded.bucket_end_ms,
                        min_value = CASE
                            WHEN metric_aggregates.min_value IS NULL THEN excluded.min_value
                            WHEN excluded.min_value IS NULL THEN metric_aggregates.min_value
                            ELSE MIN(metric_aggregates.min_value, excluded.min_value)
                        END,
                        max_value = CASE
                            WHEN metric_aggregates.max_value IS NULL THEN excluded.max_value
                            WHEN excluded.max_value IS NULL THEN metric_aggregates.max_value
                            ELSE MAX(metric_aggregates.max_value, excluded.max_value)
                        END,
                        mean_value = CASE
                            WHEN metric_aggregates.sample_count + excluded.sample_count = 0
                                THEN NULL
                            WHEN metric_aggregates.mean_value IS NULL THEN excluded.mean_value
                            WHEN excluded.mean_value IS NULL THEN metric_aggregates.mean_value
                            ELSE (metric_aggregates.mean_value * metric_aggregates.sample_count
                                  + excluded.mean_value * excluded.sample_count)
                                 / (metric_aggregates.sample_count + excluded.sample_count)
                        END,
                        p95_value = NULL,
                        sample_count = metric_aggregates.sample_count + excluded.sample_count,
                        missing_count = metric_aggregates.missing_count + excluded.missing_count;
                END;

                CREATE TRIGGER IF NOT EXISTS samples_aggregate_update
                AFTER UPDATE OF value ON samples
                WHEN NEW.metric_id NOT LIKE 'marker.%'
                BEGIN
                    DELETE FROM metric_aggregates
                     WHERE session_id = NEW.session_id
                       AND metric_id = NEW.metric_id
                       AND resolution_ms = {resolution}
                       AND bucket_start_ms = (NEW.timestamp_ms / {resolution}) * {resolution};
                    INSERT INTO metric_aggregates (
                        session_id, metric_id, resolution_ms, bucket_start_ms, bucket_end_ms,
                        min_value, max_value, mean_value, p95_value, sample_count, missing_count
                    )
                    SELECT NEW.session_id, NEW.metric_id, {resolution},
                           (NEW.timestamp_ms / {resolution}) * {resolution},
                           ((NEW.timestamp_ms / {resolution}) * {resolution}) + {resolution} - 1,
                           MIN(value), MAX(value), AVG(value), NULL,
                           COUNT(value), SUM(value IS NULL)
                      FROM samples
                     WHERE session_id = NEW.session_id
                       AND metric_id = NEW.metric_id
                       AND timestamp_ms >= (NEW.timestamp_ms / {resolution}) * {resolution}
                       AND timestamp_ms <= ((NEW.timestamp_ms / {resolution}) * {resolution}) + {resolution} - 1;
                END;

                PRAGMA user_version = 7;"#
            ))?;
            transaction.commit()?;
        }
        if version < 8 {
            // Longitudinal hardware health profiles. Payloads are validated
            // before insertion and again on load.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS health_profiles (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     external_id TEXT NOT NULL UNIQUE,
                     created_at_ms INTEGER NOT NULL,
                     session_id INTEGER REFERENCES sessions(id) ON DELETE SET NULL,
                     app_version TEXT NOT NULL,
                     overall_state TEXT NOT NULL,
                     component_count INTEGER NOT NULL,
                     payload_json TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS health_profiles_created
                     ON health_profiles (created_at_ms DESC, id DESC);
                 CREATE INDEX IF NOT EXISTS health_profiles_session
                     ON health_profiles (session_id, created_at_ms DESC);
                 CREATE TABLE IF NOT EXISTS benchmark_telemetry (
                     benchmark_result_id INTEGER PRIMARY KEY
                         REFERENCES benchmark_results(id) ON DELETE CASCADE,
                     session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                     start_ms INTEGER NOT NULL,
                     end_ms INTEGER NOT NULL,
                     warmup_end_ms INTEGER
                 );
                 CREATE INDEX IF NOT EXISTS benchmark_telemetry_session
                     ON benchmark_telemetry (session_id, start_ms, end_ms);
                 PRAGMA user_version = 8;",
            )?;
            transaction.commit()?;
        }
        if version < 9 {
            // Firmware observations, imported FirmwareScope metadata and
            // longitudinal revision history. Additive only.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS firmware_observations (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     platform_identity TEXT NOT NULL,
                     source TEXT NOT NULL,
                     source_id TEXT NOT NULL,
                     collected_at_ms INTEGER NOT NULL,
                     firmware_vendor TEXT,
                     firmware_version TEXT,
                     firmware_revision TEXT,
                     firmware_date TEXT,
                     system_manufacturer TEXT,
                     system_product TEXT,
                     board_manufacturer TEXT,
                     board_product TEXT,
                     board_version TEXT,
                     architecture TEXT,
                     document_sha256 TEXT,
                     UNIQUE(source_id, collected_at_ms, platform_identity)
                 );
                 CREATE INDEX IF NOT EXISTS firmware_observations_platform
                     ON firmware_observations (platform_identity, collected_at_ms DESC);
                 CREATE TABLE IF NOT EXISTS firmware_revisions (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     platform_identity TEXT NOT NULL,
                     revision_label TEXT NOT NULL,
                     first_observed_ms INTEGER NOT NULL,
                     last_observed_ms INTEGER NOT NULL,
                     observation_count INTEGER NOT NULL,
                     previous_revision TEXT,
                     transition_uncertain_start_ms INTEGER,
                     transition_uncertain_end_ms INTEGER,
                     UNIQUE(platform_identity, revision_label)
                 );
                 CREATE INDEX IF NOT EXISTS firmware_revisions_platform
                     ON firmware_revisions (platform_identity, last_observed_ms DESC);
                 CREATE TABLE IF NOT EXISTS firmware_imports (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     imported_at_ms INTEGER NOT NULL,
                     source_name TEXT NOT NULL,
                     source_version TEXT NOT NULL,
                     document_id TEXT NOT NULL,
                     document_type TEXT NOT NULL,
                     observation_domain TEXT NOT NULL,
                     contract_version INTEGER NOT NULL,
                     contract_minor INTEGER NOT NULL,
                     document_sha256 TEXT NOT NULL UNIQUE,
                     file_name TEXT NOT NULL,
                     platform_identity TEXT NOT NULL,
                     firmware_vendor TEXT,
                     firmware_version TEXT,
                     firmware_revision TEXT,
                     payload_json TEXT NOT NULL,
                     raw_json TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS firmware_imports_platform
                     ON firmware_imports (platform_identity, imported_at_ms DESC);
                 PRAGMA user_version = 9;",
            )?;
            transaction.commit()?;
        }
        if version < 10 {
            // Benchmark campaign metadata. Steps live inside the bounded
            // payload JSON; indexed columns support listing and lookup.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS campaigns (
                     campaign_id TEXT PRIMARY KEY,
                     name TEXT NOT NULL,
                     created_at_ms INTEGER NOT NULL,
                     updated_at_ms INTEGER NOT NULL,
                     step_count INTEGER NOT NULL,
                     payload_json TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS campaigns_created
                     ON campaigns (created_at_ms DESC, campaign_id);
                 PRAGMA user_version = 10;",
            )?;
            transaction.commit()?;
        }
        if version < 11 {
            // Analyst-authored cross-domain investigation hypotheses. Links
            // live inside the bounded payload JSON.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS hypotheses (
                     id TEXT PRIMARY KEY,
                     incident_id TEXT NOT NULL,
                     title TEXT NOT NULL,
                     status TEXT NOT NULL,
                     created_at_ms INTEGER NOT NULL,
                     updated_at_ms INTEGER NOT NULL,
                     link_count INTEGER NOT NULL,
                     payload_json TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS hypotheses_incident
                     ON hypotheses (incident_id, updated_at_ms DESC);
                 PRAGMA user_version = 11;",
            )?;
            transaction.commit()?;
        }
        if version < 12 {
            // Persistent hardware configuration snapshots. Payloads are
            // validated on write and again on load; the digest deduplicates
            // identical observations.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS configuration_snapshots (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     observed_at_ms INTEGER NOT NULL,
                     app_version TEXT NOT NULL,
                     format_version INTEGER NOT NULL,
                     digest TEXT NOT NULL UNIQUE,
                     component_count INTEGER NOT NULL,
                     payload_json TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS configuration_snapshots_time
                     ON configuration_snapshots (observed_at_ms DESC, id DESC);
                 PRAGMA user_version = 12;",
            )?;
            transaction.commit()?;
        }
        if version < 13 {
            // Behavioral profile revisions. One row per revision keeps the
            // baseline history inspectable while pruning bounds its growth.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS behavioral_profiles (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     component_id TEXT NOT NULL,
                     metric_id TEXT NOT NULL,
                     unit TEXT NOT NULL,
                     workload TEXT NOT NULL,
                     power TEXT NOT NULL,
                     revision INTEGER NOT NULL,
                     created_at_ms INTEGER NOT NULL,
                     lifecycle TEXT NOT NULL,
                     confidence TEXT NOT NULL,
                     valid_samples INTEGER NOT NULL,
                     median REAL,
                     mad REAL,
                     digest TEXT NOT NULL UNIQUE,
                     payload_json TEXT NOT NULL,
                     UNIQUE(component_id, metric_id, unit, workload, power, revision)
                 );
                 CREATE INDEX IF NOT EXISTS behavioral_profiles_key
                     ON behavioral_profiles (component_id, metric_id, created_at_ms DESC, id DESC);
                 CREATE INDEX IF NOT EXISTS behavioral_profiles_time
                     ON behavioral_profiles (created_at_ms DESC, id DESC);
                 PRAGMA user_version = 13;",
            )?;
            transaction.commit()?;
        }
        if version < 14 {
            // Bounded power/energy observations. Derived summaries stay
            // rebuildable; this table is the persisted evidence.
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS energy_observations (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     at_ms INTEGER NOT NULL,
                     domain_kind TEXT NOT NULL,
                     domain_identity TEXT,
                     measurement_kind TEXT NOT NULL,
                     quality TEXT NOT NULL,
                     power_watts REAL,
                     energy_joules REAL,
                     interval_ms INTEGER,
                     source TEXT NOT NULL,
                     interface TEXT NOT NULL,
                     hardware_identity TEXT,
                     counter_max_joules REAL,
                     note TEXT,
                     digest TEXT NOT NULL UNIQUE,
                     payload_json TEXT NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS energy_observations_time
                     ON energy_observations (at_ms DESC, id DESC);
                 CREATE INDEX IF NOT EXISTS energy_observations_domain
                     ON energy_observations (domain_kind, domain_identity, at_ms DESC);
                 PRAGMA user_version = 14;",
            )?;
            transaction.commit()?;
        }
        Ok(())
    }

    /// Mark sessions left active by a previous crash as interrupted.
    ///
    /// The end time is deliberately left unknown (`NULL`): the process cannot
    /// know when the crashed recording actually stopped, and inventing
    /// `started_at_ms` would fabricate a zero-length session.
    ///
    /// This must only be called by the process that owns the application
    /// profile, after acquiring the profile lock, so that a concurrent reader
    /// or exporter can never change a live recording's lifecycle.
    pub fn recover_interrupted_sessions(&mut self) -> Result<usize, StorageError> {
        Ok(self.connection.execute(
            "UPDATE sessions SET status = 'interrupted' WHERE status = 'active'",
            [],
        )?)
    }

    pub fn start_session(
        &mut self,
        label: &str,
        started_at_ms: u64,
        interval_ms: u64,
    ) -> Result<i64, StorageError> {
        self.start_session_with_metadata(label, "", started_at_ms, interval_ms)
    }

    /// Start a recording with a user-visible name and description.
    pub fn start_session_with_metadata(
        &mut self,
        label: &str,
        description: &str,
        started_at_ms: u64,
        interval_ms: u64,
    ) -> Result<i64, StorageError> {
        if label.trim().is_empty() {
            return Err(StorageError::InvalidMetadata(
                "recording name must not be empty".to_string(),
            ));
        }
        self.connection.execute(
            "INSERT INTO sessions (label, description, started_at_ms, status, interval_ms)
             VALUES (?1, ?2, ?3, 'active', ?4)",
            params![
                label.trim(),
                description,
                to_sql_timestamp(started_at_ms)?,
                interval_ms as i64
            ],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Rename a recording and replace its description.
    pub fn rename_session(
        &mut self,
        session_id: i64,
        label: &str,
        description: &str,
    ) -> Result<usize, StorageError> {
        if label.trim().is_empty() {
            return Err(StorageError::InvalidMetadata(
                "recording name must not be empty".to_string(),
            ));
        }
        Ok(self.connection.execute(
            "UPDATE sessions SET label = ?1, description = ?2 WHERE id = ?3",
            params![label.trim(), description, session_id],
        )?)
    }

    /// Insert a batch of observations atomically.
    ///
    /// Returns the number of submitted observations, which is not necessarily
    /// the number of distinct stored rows: a repeated (session, metric,
    /// timestamp) observation updates the existing row (idempotent retry) and
    /// is counted once in [`Storage::sample_count`] but once per submission
    /// here. The two quantities are deliberately distinguished.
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
                "INSERT INTO samples (session_id, metric_id, timestamp_ms, value)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(session_id, metric_id, timestamp_ms)
                 DO UPDATE SET value = excluded.value",
            )?;
            for sample in samples {
                statement.execute(params![
                    session_id,
                    sample.metric_id,
                    to_sql_timestamp(sample.timestamp_ms)?,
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
            params![status.as_str(), to_sql_timestamp(ended_at_ms)?, session_id],
        )?;
        Ok(())
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT s.id, s.label, s.description, s.started_at_ms, s.ended_at_ms, s.status, s.interval_ms,
                    (SELECT COUNT(*) FROM samples WHERE session_id = s.id)
             FROM sessions s ORDER BY s.started_at_ms DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                label: row.get(1)?,
                description: row.get(2)?,
                started_at_ms: row.get::<_, i64>(3)? as u64,
                ended_at_ms: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
                status: SessionStatus::from_str(&row.get::<_, String>(5)?),
                interval_ms: row.get::<_, i64>(6)? as u64,
                sample_count: row.get::<_, i64>(7)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Bounded, stable session listing with optional search and status filter.
    ///
    /// Ordered by start time (newest first) with the id as a tie-breaker so
    /// pagination cannot skip or repeat rows.
    pub fn sessions_page(
        &self,
        limit: u32,
        offset: u32,
        filter: &SessionFilter,
    ) -> Result<SessionPage, StorageError> {
        let limit = limit.clamp(1, 100);
        let search = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(escape_like);
        let status = filter.status.map(|status| status.as_str().to_string());
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM sessions
             WHERE (?1 IS NULL OR label LIKE '%' || ?1 || '%' ESCAPE '\\')
               AND (?2 IS NULL OR status = ?2)",
            params![search, status],
            |row| row.get(0),
        )?;
        let mut statement = self.connection.prepare(
            "SELECT s.id, s.label, s.description, s.started_at_ms, s.ended_at_ms, s.status, s.interval_ms,
                    (SELECT COUNT(*) FROM samples WHERE session_id = s.id)
             FROM sessions s
             WHERE (?1 IS NULL OR s.label LIKE '%' || ?1 || '%' ESCAPE '\\')
               AND (?2 IS NULL OR s.status = ?2)
             ORDER BY s.started_at_ms DESC, s.id DESC
             LIMIT ?3 OFFSET ?4",
        )?;
        let rows = statement.query_map(params![search, status, limit, offset], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                label: row.get(1)?,
                description: row.get(2)?,
                started_at_ms: row.get::<_, i64>(3)? as u64,
                ended_at_ms: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
                status: SessionStatus::from_str(&row.get::<_, String>(5)?),
                interval_ms: row.get::<_, i64>(6)? as u64,
                sample_count: row.get::<_, i64>(7)? as u64,
            })
        })?;
        Ok(SessionPage {
            sessions: rows.collect::<Result<Vec<_>, _>>()?,
            total: total as u64,
        })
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
    ///
    /// The window is clamped to at least one day, exactly like
    /// [`Storage::retention_preview`], so a zero or bogus value can never
    /// delete every finished session while the preview shows none.
    pub fn apply_retention(&mut self, days: u32, now_ms: u64) -> Result<usize, StorageError> {
        let cutoff = now_ms.saturating_sub(days.max(1) as u64 * 86_400_000);
        let transaction = self.connection.transaction()?;
        let deleted = transaction.execute(
            "DELETE FROM sessions WHERE started_at_ms < ?1 AND status != 'active'",
            [cutoff as i64],
        )?;
        transaction.execute(
            "DELETE FROM energy_observations WHERE at_ms < ?1",
            [cutoff as i64],
        )?;
        transaction.commit()?;
        Ok(deleted)
    }

    /// Delete a finished session and its samples.
    ///
    /// Active sessions are protected at the persistence boundary, not only in
    /// the interface, so a stale selection cannot delete a live recording.
    /// Non-active sessions older than the retention window, without deleting
    /// anything. Active recordings are never eligible.
    pub fn retention_preview(
        &self,
        days: u32,
        now_ms: u64,
    ) -> Result<RetentionPreview, StorageError> {
        let cutoff = now_ms.saturating_sub(days.max(1) as u64 * 86_400_000);
        let mut statement = self.connection.prepare(
            "SELECT s.id, s.label, s.description, s.started_at_ms, s.ended_at_ms, s.status, s.interval_ms,
                    (SELECT COUNT(*) FROM samples WHERE session_id = s.id)
             FROM sessions s
             WHERE s.started_at_ms < ?1 AND s.status != 'active'
             ORDER BY s.started_at_ms ASC, s.id ASC",
        )?;
        let rows = statement.query_map([i64::try_from(cutoff).unwrap_or(i64::MAX)], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                label: row.get(1)?,
                description: row.get(2)?,
                started_at_ms: row.get::<_, i64>(3)? as u64,
                ended_at_ms: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
                status: SessionStatus::from_str(&row.get::<_, String>(5)?),
                interval_ms: row.get::<_, i64>(6)? as u64,
                sample_count: row.get::<_, i64>(7)? as u64,
            })
        })?;
        let sessions: Vec<SessionRow> = rows.collect::<Result<Vec<_>, _>>()?;
        let total_samples = sessions.iter().map(|session| session.sample_count).sum();
        Ok(RetentionPreview {
            sessions,
            total_samples,
        })
    }

    /// Delete an explicit set of sessions. Active sessions in the set are
    /// skipped and reported by the returned count.
    pub fn delete_sessions(&mut self, ids: &[i64]) -> Result<usize, StorageError> {
        let transaction = self.connection.transaction()?;
        let mut deleted = 0;
        for id in ids {
            deleted += transaction.execute(
                "DELETE FROM sessions WHERE id = ?1 AND status != 'active'",
                [id],
            )?;
        }
        transaction.commit()?;
        Ok(deleted)
    }

    pub fn delete_session(&mut self, session_id: i64) -> Result<DeleteOutcome, StorageError> {
        let transaction = self.connection.transaction()?;
        let status: Option<String> = transaction
            .query_row(
                "SELECT status FROM sessions WHERE id = ?1",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        let outcome = match status.as_deref() {
            None => DeleteOutcome::NotFound,
            Some("active") => DeleteOutcome::ProtectedActive,
            Some(_) => {
                let deleted = transaction.execute(
                    "DELETE FROM sessions WHERE id = ?1 AND status != 'active'",
                    [session_id],
                )?;
                if deleted > 0 {
                    DeleteOutcome::Deleted
                } else {
                    DeleteOutcome::NotFound
                }
            }
        };
        transaction.commit()?;
        Ok(outcome)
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

    /// Bounded newest benchmark results, for timelines and recent views.
    pub fn recent_benchmarks(&self, limit: u32) -> Result<Vec<BenchmarkRow>, StorageError> {
        let limit = limit.clamp(1, 500);
        let mut statement = self.connection.prepare(
            "SELECT id, created_at_ms, workload, parameters_json, result_json
             FROM benchmark_results ORDER BY created_at_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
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

    /// Link a persisted benchmark result to its recorded telemetry window.
    pub fn save_benchmark_telemetry(
        &self,
        benchmark_result_id: i64,
        link: &BenchmarkTelemetryLink,
    ) -> Result<(), StorageError> {
        if link.start_ms > link.end_ms {
            return Err(StorageError::InvalidRange {
                start: link.start_ms,
                end: link.end_ms,
            });
        }
        self.connection.execute(
            "INSERT INTO benchmark_telemetry (
                 benchmark_result_id, session_id, start_ms, end_ms, warmup_end_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(benchmark_result_id) DO UPDATE SET
                 session_id = excluded.session_id,
                 start_ms = excluded.start_ms,
                 end_ms = excluded.end_ms,
                 warmup_end_ms = excluded.warmup_end_ms",
            params![
                benchmark_result_id,
                link.session_id,
                to_sql_timestamp(link.start_ms)?,
                to_sql_timestamp(link.end_ms)?,
                link.warmup_end_ms.map(to_sql_timestamp).transpose()?
            ],
        )?;
        Ok(())
    }

    pub fn benchmark_telemetry(
        &self,
        benchmark_result_id: i64,
    ) -> Result<Option<BenchmarkTelemetryLink>, StorageError> {
        let row = self
            .connection
            .query_row(
                "SELECT session_id, start_ms, end_ms, warmup_end_ms
                 FROM benchmark_telemetry WHERE benchmark_result_id = ?1",
                [benchmark_result_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        row.map(
            |(session_id, start_ms, end_ms, warmup_end_ms)| -> Result<_, StorageError> {
                Ok(BenchmarkTelemetryLink {
                    session_id,
                    start_ms: from_sql_timestamp(start_ms)?,
                    end_ms: from_sql_timestamp(end_ms)?,
                    warmup_end_ms: from_sql_optional_timestamp(warmup_end_ms)?,
                })
            },
        )
        .transpose()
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

    fn edge_sample(
        &self,
        session_id: i64,
        metric: &str,
        start_sql: i64,
        end_sql: i64,
        from_end: bool,
    ) -> Result<Option<crate::history::SeriesPoint>, StorageError> {
        let order = if from_end { "DESC" } else { "ASC" };
        let mut statement = self.connection.prepare(&format!(
            "SELECT timestamp_ms, value FROM samples
             WHERE session_id = ?1 AND metric_id = ?2 AND timestamp_ms BETWEEN ?3 AND ?4
             ORDER BY timestamp_ms {order} LIMIT 1"
        ))?;
        let mut rows = statement.query(params![session_id, metric, start_sql, end_sql])?;
        match rows.next()? {
            Some(row) => Ok(Some(crate::history::SeriesPoint {
                at_ms: from_sql_timestamp(row.get::<_, i64>(0)?)?,
                value: row.get(1)?,
            })),
            None => Ok(None),
        }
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
        if start_ms > end_ms {
            return Err(StorageError::InvalidRange {
                start: start_ms,
                end: end_ms,
            });
        }
        let start_sql = to_sql_timestamp(start_ms)?;
        let end_sql = to_sql_timestamp(end_ms)?;
        if max_points == 0 {
            return Ok(Vec::new());
        }
        let span = end_ms.saturating_sub(start_ms).max(1);
        if max_points <= 2 {
            let last = self.edge_sample(session_id, metric, start_sql, end_sql, true)?;
            let mut points = Vec::new();
            if max_points == 2
                && let Some(first) =
                    self.edge_sample(session_id, metric, start_sql, end_sql, false)?
                && Some(first.at_ms) != last.map(|point| point.at_ms)
            {
                points.push(first);
            }
            if let Some(last) = last {
                points.push(last);
            }
            return Ok(points);
        }
        // At most three points per bucket (minimum, maximum, gap marker).
        let bucket_count = (max_points / 3).max(1) as u64;
        let bucket_ms = span.div_ceil(bucket_count).max(1);
        let mut aggregator = crate::history::BucketAggregator::new(bucket_ms);
        let mut statement = self.connection.prepare(
            "SELECT timestamp_ms, value FROM samples
             WHERE session_id = ?1 AND metric_id = ?2 AND timestamp_ms BETWEEN ?3 AND ?4
             ORDER BY timestamp_ms",
        )?;
        let mut rows = statement.query(params![session_id, metric, start_sql, end_sql])?;
        while let Some(row) = rows.next()? {
            aggregator.push(crate::history::SeriesPoint {
                at_ms: from_sql_timestamp(row.get::<_, i64>(0)?)?,
                value: row.get(1)?,
            });
        }
        let (first, last) = aggregator.bounds();
        let mut points = aggregator.finish();
        // Use remaining budget for exact endpoints.
        if points.len() < max_points
            && let Some(first) = first
            && !points.iter().any(|point| point.at_ms == first.at_ms)
        {
            points.insert(0, first);
        }
        if points.len() < max_points
            && let Some(last) = last
            && !points.iter().any(|point| point.at_ms == last.at_ms)
        {
            points.push(last);
        }
        points.truncate(max_points);
        Ok(points)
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
    /// Exact min/max/mean and counts for the complete recording.
    ///
    /// `average` is sample-weighted, not time-weighted.
    pub fn metric_summary(
        &self,
        session_id: i64,
        metric: &str,
    ) -> Result<MetricSummary, StorageError> {
        self.metric_summary_range(session_id, metric, 0, MAX_TIMESTAMP_MS)
    }

    /// Exact statistics for one metric inside an inclusive time range.
    ///
    /// Computed from stored observations, never from reduced chart points.
    pub fn metric_summary_range(
        &self,
        session_id: i64,
        metric: &str,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<MetricSummary, StorageError> {
        if start_ms > end_ms {
            return Err(StorageError::InvalidRange {
                start: start_ms,
                end: end_ms,
            });
        }
        let start_sql = to_sql_timestamp(start_ms)?;
        let end_sql = to_sql_timestamp(end_ms)?;
        Ok(self.connection.query_row(
            "SELECT COUNT(*), COUNT(value), MIN(value), MAX(value), AVG(value),
                    MIN(timestamp_ms), MAX(timestamp_ms)
             FROM samples WHERE session_id = ?1 AND metric_id = ?2
               AND timestamp_ms BETWEEN ?3 AND ?4",
            params![session_id, metric, start_sql, end_sql],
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
                    // Legacy negative timestamps are not wrapped into huge values.
                    first_ms: row
                        .get::<_, Option<i64>>(5)?
                        .filter(|value| *value >= 0)
                        .map(|value| value as u64),
                    last_ms: row
                        .get::<_, Option<i64>>(6)?
                        .filter(|value| *value >= 0)
                        .map(|value| value as u64),
                })
            },
        )?)
    }

    /// Total stored samples across all sessions.
    pub fn samples_all(&self) -> Result<u64, StorageError> {
        Ok(self
            .connection
            .query_row("SELECT COUNT(*) FROM samples", [], |row| {
                row.get::<_, i64>(0)
            })? as u64)
    }

    /// Start timestamp of one session, if it exists.
    pub fn session_started_at(&self, session_id: i64) -> Result<Option<u64>, StorageError> {
        let value: Option<i64> = self
            .connection
            .query_row(
                "SELECT started_at_ms FROM sessions WHERE id = ?1",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.and_then(|value| u64::try_from(value).ok()))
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

    /// Persist a validated hardware snapshot and return its id.
    pub fn save_snapshot(
        &mut self,
        snapshot: &crate::snapshot::HardwareSnapshot,
    ) -> Result<i64, StorageError> {
        let payload = snapshot
            .to_json()
            .map_err(|error| StorageError::InvalidSnapshot(error.to_string()))?;
        self.connection.execute(
            "INSERT INTO hardware_snapshots (name, description, created_at_ms, format_version, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                snapshot.name,
                snapshot.description,
                to_sql_timestamp(snapshot.created_at_ms)?,
                snapshot.version as i64,
                payload
            ],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    pub fn snapshots(&self) -> Result<Vec<SavedSnapshot>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, description, created_at_ms, format_version
             FROM hardware_snapshots ORDER BY created_at_ms DESC, id DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SavedSnapshot {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                created_at_ms: row.get::<_, i64>(3)? as u64,
                format_version: row.get::<_, i64>(4)? as u32,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Load and re-validate a stored snapshot; corrupt payloads are errors,
    /// never silently empty data.
    pub fn load_snapshot(
        &self,
        id: i64,
    ) -> Result<crate::snapshot::HardwareSnapshot, StorageError> {
        let (payload, name, description): (String, String, String) = self.connection.query_row(
            "SELECT payload, name, description FROM hardware_snapshots WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let mut snapshot = crate::snapshot::HardwareSnapshot::from_json(payload.as_bytes())
            .map_err(|error| StorageError::InvalidSnapshot(error.to_string()))?;
        // Metadata columns are authoritative after a rename.
        snapshot.name = name;
        snapshot.description = description;
        Ok(snapshot)
    }

    pub fn rename_snapshot(
        &mut self,
        id: i64,
        name: &str,
        description: &str,
    ) -> Result<usize, StorageError> {
        Ok(self.connection.execute(
            "UPDATE hardware_snapshots SET name = ?1, description = ?2 WHERE id = ?3",
            params![name, description, id],
        )?)
    }

    pub fn delete_snapshot(&mut self, id: i64) -> Result<usize, StorageError> {
        Ok(self
            .connection
            .execute("DELETE FROM hardware_snapshots WHERE id = ?1", [id])?)
    }

    /// Persist one incident and replace its child events/diagnoses atomically.
    pub fn save_incident(&self, incident: &Incident) -> Result<(), StorageError> {
        if incident.id.is_empty() || incident.id.chars().count() > 256 {
            return Err(StorageError::InvalidIncident(
                "incident id must be 1..=256 characters".to_string(),
            ));
        }
        if incident.events.len() > crate::incident::MAX_EVENTS_PER_INCIDENT {
            return Err(StorageError::InvalidIncident(format!(
                "incident has more than {} events",
                crate::incident::MAX_EVENTS_PER_INCIDENT
            )));
        }
        if incident.diagnoses.len() > crate::incident::MAX_DIAGNOSES_PER_INCIDENT {
            return Err(StorageError::InvalidIncident(format!(
                "incident has more than {} diagnoses",
                crate::incident::MAX_DIAGNOSES_PER_INCIDENT
            )));
        }
        let components_json = bounded_json(&incident.components)?;
        let started = to_sql_timestamp(incident.started_at_ms)?;
        let updated = to_sql_timestamp(incident.updated_at_ms)?;
        let ended = incident.ended_at_ms.map(to_sql_timestamp).transpose()?;
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO incidents (
                 external_id, started_at_ms, updated_at_ms, ended_at_ms, severity, status,
                 title_key, summary, components_json, session_id, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?2)
             ON CONFLICT(external_id) DO UPDATE SET
                 started_at_ms = excluded.started_at_ms,
                 updated_at_ms = excluded.updated_at_ms,
                 ended_at_ms = excluded.ended_at_ms,
                 severity = excluded.severity,
                 status = excluded.status,
                 title_key = excluded.title_key,
                 summary = excluded.summary,
                 components_json = excluded.components_json,
                 session_id = excluded.session_id",
            params![
                incident.id,
                started,
                updated,
                ended,
                incident.severity.as_str(),
                incident.status.as_str(),
                incident.title_key,
                incident.summary,
                components_json,
                incident.session_id,
            ],
        )?;
        let incident_id: i64 = transaction.query_row(
            "SELECT id FROM incidents WHERE external_id = ?1",
            [&incident.id],
            |row| row.get(0),
        )?;
        transaction.execute(
            "DELETE FROM incident_events WHERE incident_id = ?1",
            [incident_id],
        )?;
        transaction.execute(
            "DELETE FROM incident_diagnoses WHERE incident_id = ?1",
            [incident_id],
        )?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO incident_events (
                     event_id, incident_id, at_ms, monotonic_ms, last_seen_ms, category,
                     severity, component, sensor_id, title_key, summary, duration_ms,
                     resolution, provenance_source, replay, synthetic, occurrence_count,
                     evidence_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            )?;
            for event in &incident.events {
                if event.evidence.len() > crate::incident::MAX_EVIDENCE_PER_EVENT {
                    return Err(StorageError::InvalidIncident(format!(
                        "event {} has too much evidence",
                        event.id
                    )));
                }
                let evidence_json = bounded_json(&event.evidence)?;
                statement.execute(params![
                    event.id,
                    incident_id,
                    to_sql_timestamp(event.at_ms)?,
                    event.monotonic_ms.map(to_sql_timestamp).transpose()?,
                    to_sql_timestamp(event.last_seen_ms)?,
                    event.category.slug(),
                    event.severity.as_str(),
                    event.component,
                    event.sensor_id,
                    event.title_key,
                    event.summary,
                    event.duration_ms.map(to_sql_timestamp).transpose()?,
                    event.resolution.as_str(),
                    event.provenance.source,
                    i64::from(event.provenance.replay),
                    i64::from(event.provenance.synthetic),
                    i64::from(event.occurrence_count),
                    evidence_json,
                ])?;
            }
        }
        {
            let mut statement = transaction.prepare(
                "INSERT INTO incident_diagnoses (incident_id, diagnosis_id, payload_json)
                 VALUES (?1, ?2, ?3)",
            )?;
            for diagnosis in &incident.diagnoses {
                statement.execute(params![incident_id, diagnosis.id, bounded_json(diagnosis)?])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Bounded incident metadata page, newest first.
    pub fn incidents_page(
        &self,
        limit: u32,
        offset: u32,
        severity: Option<IncidentSeverity>,
        status: Option<ResolutionStatus>,
    ) -> Result<Vec<IncidentRow>, StorageError> {
        let mut sql = String::from(
            "SELECT i.id, i.external_id, i.started_at_ms, i.updated_at_ms, i.ended_at_ms,
                    i.severity, i.status, i.title_key, i.summary, i.components_json,
                    (SELECT COUNT(*) FROM incident_events e WHERE e.incident_id = i.id)
             FROM incidents i WHERE 1 = 1",
        );
        let mut values = Vec::new();
        if let Some(severity) = severity {
            sql.push_str(" AND i.severity = ?");
            values.push(SqlValue::Text(severity.as_str().to_string()));
        }
        if let Some(status) = status {
            sql.push_str(" AND i.status = ?");
            values.push(SqlValue::Text(status.as_str().to_string()));
        }
        sql.push_str(" ORDER BY i.started_at_ms DESC, i.id DESC LIMIT ? OFFSET ?");
        values.push(SqlValue::Integer(i64::from(limit.clamp(1, 100))));
        values.push(SqlValue::Integer(i64::from(offset)));

        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(values), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)?,
            ))
        })?;
        let mut incidents = Vec::new();
        for row in rows {
            let (
                id,
                external_id,
                started,
                updated,
                ended,
                severity,
                status,
                title_key,
                summary,
                components_json,
                event_count,
            ) = row?;
            incidents.push(IncidentRow {
                id,
                external_id,
                started_at_ms: from_sql_timestamp(started)?,
                updated_at_ms: from_sql_timestamp(updated)?,
                ended_at_ms: from_sql_optional_timestamp(ended)?,
                severity: IncidentSeverity::from_storage_str(&severity),
                status: ResolutionStatus::from_storage_str(&status),
                title_key,
                summary,
                components: parse_json_vec(&components_json, "incident components")?,
                event_count: event_count.max(0) as u64,
            });
        }
        Ok(incidents)
    }

    pub fn incident_count(&self) -> Result<u64, StorageError> {
        Ok(self
            .connection
            .query_row("SELECT COUNT(*) FROM incidents", [], |row| {
                row.get::<_, i64>(0)
            })? as u64)
    }

    /// Load one incident and all of its bounded children.
    pub fn load_incident(&self, external_id: &str) -> Result<Option<Incident>, StorageError> {
        let row = self
            .connection
            .query_row(
                "SELECT id, external_id, started_at_ms, updated_at_ms, ended_at_ms, severity,
                        status, title_key, summary, components_json, session_id
                 FROM incidents WHERE external_id = ?1",
                [external_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, Option<i64>>(10)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            external_id,
            started,
            updated,
            ended,
            severity,
            status,
            title_key,
            summary,
            components_json,
            session_id,
        )) = row
        else {
            return Ok(None);
        };

        let mut event_statement = self.connection.prepare(
            "SELECT event_id, at_ms, monotonic_ms, last_seen_ms, category, severity, component,
                    sensor_id, title_key, summary, duration_ms, resolution, provenance_source,
                    replay, synthetic, occurrence_count, evidence_json
             FROM incident_events WHERE incident_id = ?1
             ORDER BY at_ms, COALESCE(monotonic_ms, at_ms), event_id",
        )?;
        let event_rows = event_statement.query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, i64>(13)?,
                row.get::<_, i64>(14)?,
                row.get::<_, i64>(15)?,
                row.get::<_, String>(16)?,
            ))
        })?;
        let mut events = Vec::new();
        for row in event_rows {
            let (
                event_id,
                at_ms,
                monotonic_ms,
                last_seen_ms,
                category,
                event_severity,
                component,
                sensor_id,
                event_title,
                event_summary,
                duration_ms,
                resolution,
                provenance_source,
                replay,
                synthetic,
                occurrence_count,
                evidence_json,
            ) = row?;
            events.push(IncidentEvent {
                id: event_id,
                at_ms: from_sql_timestamp(at_ms)?,
                monotonic_ms: from_sql_optional_timestamp(monotonic_ms)?,
                last_seen_ms: from_sql_timestamp(last_seen_ms)?,
                category: EventCategory::from_slug(&category).ok_or_else(|| {
                    StorageError::InvalidIncident(format!("unknown event category {category}"))
                })?,
                severity: IncidentSeverity::from_storage_str(&event_severity),
                component,
                sensor_id,
                title_key: event_title,
                summary: event_summary,
                evidence: parse_json_vec(&evidence_json, "event evidence")?,
                duration_ms: from_sql_optional_timestamp(duration_ms)?,
                resolution: ResolutionStatus::from_storage_str(&resolution),
                provenance: Provenance {
                    source: provenance_source,
                    collector: None,
                    replay: replay != 0,
                    synthetic: synthetic != 0,
                },
                occurrence_count: occurrence_count.max(1) as u32,
            });
        }

        let mut diagnosis_statement = self.connection.prepare(
            "SELECT payload_json FROM incident_diagnoses WHERE incident_id = ?1 ORDER BY id",
        )?;
        let diagnosis_rows = diagnosis_statement.query_map([id], |row| row.get::<_, String>(0))?;
        let mut diagnoses = Vec::new();
        for row in diagnosis_rows {
            let payload = row?;
            diagnoses.push(
                serde_json::from_str::<Diagnosis>(&payload).map_err(|error| {
                    StorageError::InvalidIncident(format!("stored diagnosis: {error}"))
                })?,
            );
        }

        Ok(Some(Incident {
            id: external_id,
            started_at_ms: from_sql_timestamp(started)?,
            updated_at_ms: from_sql_timestamp(updated)?,
            ended_at_ms: from_sql_optional_timestamp(ended)?,
            severity: IncidentSeverity::from_storage_str(&severity),
            status: ResolutionStatus::from_storage_str(&status),
            title_key,
            summary,
            components: parse_json_vec(&components_json, "incident components")?,
            session_id,
            events,
            diagnoses,
        }))
    }

    /// Update the resolution state of one persisted incident and its events.
    pub fn update_incident_status(
        &self,
        external_id: &str,
        status: ResolutionStatus,
        at_ms: u64,
    ) -> Result<usize, StorageError> {
        let at = to_sql_timestamp(at_ms)?;
        let transaction = self.connection.unchecked_transaction()?;
        let updated = transaction.execute(
            "UPDATE incidents SET status = ?1, updated_at_ms = MAX(updated_at_ms, ?2),
                    ended_at_ms = CASE WHEN ?1 = 'resolved'
                                       THEN COALESCE(ended_at_ms, ?2)
                                       ELSE ended_at_ms END
             WHERE external_id = ?3",
            params![status.as_str(), at, external_id],
        )?;
        if updated > 0 {
            let incident_id: i64 = transaction.query_row(
                "SELECT id FROM incidents WHERE external_id = ?1",
                [external_id],
                |row| row.get(0),
            )?;
            match status {
                ResolutionStatus::Resolved => {
                    transaction.execute(
                        "UPDATE incident_events SET resolution = 'resolved',
                                last_seen_ms = MAX(last_seen_ms, ?1)
                         WHERE incident_id = ?2",
                        params![at, incident_id],
                    )?;
                }
                ResolutionStatus::Acknowledged => {
                    transaction.execute(
                        "UPDATE incident_events SET resolution = 'acknowledged'
                         WHERE incident_id = ?1 AND resolution = 'open'",
                        [incident_id],
                    )?;
                }
                ResolutionStatus::Open | ResolutionStatus::Unknown => {}
            }
        }
        transaction.commit()?;
        Ok(updated)
    }

    /// Query the persisted unified timeline with SQL-side filtering and a hard
    /// output bound.
    pub fn timeline_events(
        &self,
        filter: &TimelineFilter,
        limit: usize,
    ) -> Result<Vec<StoredTimelineEvent>, StorageError> {
        let mut sql = String::from(
            "SELECT i.external_id, e.event_id, e.at_ms, e.monotonic_ms, e.last_seen_ms,
                    e.category, e.severity, e.component, e.sensor_id, e.title_key, e.summary,
                    e.duration_ms, e.resolution, e.provenance_source, e.replay, e.synthetic,
                    e.occurrence_count, e.evidence_json
             FROM incident_events e JOIN incidents i ON i.id = e.incident_id
             WHERE 1 = 1",
        );
        let mut values = Vec::new();
        if let Some(start) = filter.start_ms {
            sql.push_str(" AND e.at_ms >= ?");
            values.push(SqlValue::Integer(to_sql_timestamp(start)?));
        }
        if let Some(end) = filter.end_ms {
            sql.push_str(" AND e.at_ms <= ?");
            values.push(SqlValue::Integer(to_sql_timestamp(end)?));
        }
        if let Some(component) = &filter.component {
            sql.push_str(" AND e.component LIKE ? ESCAPE '\\'");
            values.push(SqlValue::Text(format!("%{}%", escape_like(component))));
        }
        if let Some(sensor) = &filter.sensor_id {
            sql.push_str(" AND e.sensor_id LIKE ? ESCAPE '\\'");
            values.push(SqlValue::Text(format!("%{}%", escape_like(sensor))));
        }
        if let Some(severity) = filter.minimum_severity {
            match severity {
                IncidentSeverity::Info => {}
                IncidentSeverity::Warning => {
                    sql.push_str(" AND e.severity IN ('warning', 'critical')");
                }
                IncidentSeverity::Critical => sql.push_str(" AND e.severity = 'critical'"),
            }
        }
        if let Some(category) = filter.category {
            sql.push_str(" AND e.category = ?");
            values.push(SqlValue::Text(category.slug().to_string()));
        }
        if let Some(source) = &filter.source {
            sql.push_str(" AND e.provenance_source LIKE ? ESCAPE '\\'");
            values.push(SqlValue::Text(format!("%{}%", escape_like(source))));
        }
        if let Some(resolution) = filter.resolution {
            sql.push_str(" AND e.resolution = ?");
            values.push(SqlValue::Text(resolution.as_str().to_string()));
        }
        sql.push_str(" ORDER BY e.at_ms, COALESCE(e.monotonic_ms, e.at_ms), e.event_id LIMIT ?");
        values.push(SqlValue::Integer(limit.clamp(1, 1000) as i64));

        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(values), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, i64>(14)?,
                row.get::<_, i64>(15)?,
                row.get::<_, i64>(16)?,
                row.get::<_, String>(17)?,
            ))
        })?;
        let mut timeline = Vec::new();
        for row in rows {
            let (
                incident_external_id,
                event_id,
                at_ms,
                monotonic_ms,
                last_seen_ms,
                category,
                severity,
                component,
                sensor_id,
                title_key,
                summary,
                duration_ms,
                resolution,
                provenance_source,
                replay,
                synthetic,
                occurrence_count,
                evidence_json,
            ) = row?;
            timeline.push(StoredTimelineEvent {
                incident_external_id,
                event: IncidentEvent {
                    id: event_id,
                    at_ms: from_sql_timestamp(at_ms)?,
                    monotonic_ms: from_sql_optional_timestamp(monotonic_ms)?,
                    last_seen_ms: from_sql_timestamp(last_seen_ms)?,
                    category: EventCategory::from_slug(&category).ok_or_else(|| {
                        StorageError::InvalidIncident(format!("unknown event category {category}"))
                    })?,
                    severity: IncidentSeverity::from_storage_str(&severity),
                    component,
                    sensor_id,
                    title_key,
                    summary,
                    evidence: parse_json_vec(&evidence_json, "event evidence")?,
                    duration_ms: from_sql_optional_timestamp(duration_ms)?,
                    resolution: ResolutionStatus::from_storage_str(&resolution),
                    provenance: Provenance {
                        source: provenance_source,
                        collector: None,
                        replay: replay != 0,
                        synthetic: synthetic != 0,
                    },
                    occurrence_count: occurrence_count.max(1) as u32,
                },
            });
        }
        Ok(timeline)
    }

    /// Persist a validated health profile and return its numeric id.
    pub fn save_health_profile(&self, profile: &HealthProfile) -> Result<i64, StorageError> {
        profile.validate().map_err(StorageError::InvalidHealth)?;
        let payload = profile
            .to_json()
            .map_err(|error| StorageError::InvalidHealth(error.to_string()))?;
        if payload.len() > crate::health::MAX_HEALTH_PROFILE_BYTES {
            return Err(StorageError::InvalidHealth(
                "profile exceeds the payload limit".to_string(),
            ));
        }
        self.connection.execute(
            "INSERT INTO health_profiles (
                 external_id, created_at_ms, session_id, app_version, overall_state,
                 component_count, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(external_id) DO UPDATE SET
                 created_at_ms = excluded.created_at_ms,
                 session_id = excluded.session_id,
                 app_version = excluded.app_version,
                 overall_state = excluded.overall_state,
                 component_count = excluded.component_count,
                 payload_json = excluded.payload_json",
            params![
                profile.id,
                to_sql_timestamp(profile.created_at_ms)?,
                profile.session_id,
                profile.app_version,
                profile.overall_state().as_str(),
                profile.components.len() as i64,
                payload
            ],
        )?;
        Ok(self.connection.query_row(
            "SELECT id FROM health_profiles WHERE external_id = ?1",
            [&profile.id],
            |row| row.get(0),
        )?)
    }

    /// Bounded health-profile metadata list, newest first.
    pub fn health_profiles(&self, limit: u32) -> Result<Vec<SavedHealthProfile>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id, external_id, created_at_ms, session_id, app_version,
                    overall_state, component_count
             FROM health_profiles ORDER BY created_at_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([i64::from(limit.clamp(1, 100))], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?;
        let mut profiles = Vec::new();
        for row in rows {
            let (
                id,
                external_id,
                created_at_ms,
                session_id,
                app_version,
                overall_state,
                component_count,
            ) = row?;
            profiles.push(SavedHealthProfile {
                id,
                external_id,
                created_at_ms: from_sql_timestamp(created_at_ms)?,
                session_id,
                app_version,
                overall_state: crate::health::HealthState::from_storage_str(&overall_state),
                component_count: component_count.max(0) as u32,
            });
        }
        Ok(profiles)
    }

    /// Load and revalidate one health profile; corrupt payloads are errors.
    pub fn load_health_profile(&self, id: i64) -> Result<HealthProfile, StorageError> {
        let payload: String = self.connection.query_row(
            "SELECT payload_json FROM health_profiles WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        HealthProfile::from_json(&payload).map_err(StorageError::InvalidHealth)
    }

    pub fn delete_health_profile(&mut self, id: i64) -> Result<usize, StorageError> {
        Ok(self
            .connection
            .execute("DELETE FROM health_profiles WHERE id = ?1", [id])?)
    }

    /// Rebuild one resolution's aggregates for a recording. Raw samples are
    /// never changed, and an existing aggregate set is replaced only for the
    /// requested resolution inside one transaction.
    pub fn rebuild_aggregates(
        &self,
        session_id: i64,
        resolution_ms: u32,
    ) -> Result<u64, StorageError> {
        let resolution = i64::from(resolution_ms.clamp(1_000, 3_600_000));
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM metric_aggregates WHERE session_id = ?1 AND resolution_ms = ?2",
            params![session_id, resolution],
        )?;
        let mut buckets = 0_u64;
        {
            let mut source = transaction.prepare(
                "SELECT metric_id, timestamp_ms, value FROM samples
                 WHERE session_id = ?1 ORDER BY metric_id, timestamp_ms",
            )?;
            let mut insert = transaction.prepare(
                "INSERT OR REPLACE INTO metric_aggregates (
                     session_id, metric_id, resolution_ms, bucket_start_ms, bucket_end_ms,
                     min_value, max_value, mean_value, p95_value, sample_count, missing_count
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            let mut rows = source.query([session_id])?;
            let mut current_metric = String::new();
            let mut bucket_start = 0_i64;
            let mut have_bucket = false;
            let mut accumulator = AggregateAccumulator::default();
            while let Some(row) = rows.next()? {
                let metric: String = row.get(0)?;
                let timestamp: i64 = row.get(1)?;
                if timestamp < 0 {
                    continue;
                }
                let value: Option<f64> = row.get(2)?;
                let bucket = timestamp - timestamp.rem_euclid(resolution);
                if !have_bucket || metric != current_metric || bucket != bucket_start {
                    if have_bucket {
                        accumulator.flush(
                            &mut insert,
                            session_id,
                            &current_metric,
                            resolution,
                            bucket_start,
                        )?;
                        buckets = buckets.saturating_add(1);
                    }
                    current_metric = metric;
                    bucket_start = bucket;
                    have_bucket = true;
                    accumulator.reset();
                }
                accumulator.observe(value);
            }
            if have_bucket {
                accumulator.flush(
                    &mut insert,
                    session_id,
                    &current_metric,
                    resolution,
                    bucket_start,
                )?;
                buckets = buckets.saturating_add(1);
            }
        }
        transaction.commit()?;
        Ok(buckets)
    }

    /// Read aggregate buckets overlapping an inclusive range.
    pub fn query_aggregates(
        &self,
        session_id: i64,
        metric_id: &str,
        resolution_ms: u32,
        start_ms: u64,
        end_ms: u64,
        limit: usize,
    ) -> Result<Vec<AggregatePoint>, StorageError> {
        if start_ms > end_ms {
            return Err(StorageError::InvalidRange {
                start: start_ms,
                end: end_ms,
            });
        }
        let resolution = i64::from(resolution_ms.clamp(1_000, 3_600_000));
        let mut statement = self.connection.prepare(
            "SELECT resolution_ms, bucket_start_ms, bucket_end_ms, min_value, max_value,
                    mean_value, p95_value, sample_count, missing_count
             FROM metric_aggregates
             WHERE session_id = ?1 AND metric_id = ?2 AND resolution_ms = ?3
               AND bucket_end_ms >= ?4 AND bucket_start_ms <= ?5
             ORDER BY bucket_start_ms LIMIT ?6",
        )?;
        let rows = statement.query_map(
            params![
                session_id,
                metric_id,
                resolution,
                to_sql_timestamp(start_ms)?,
                to_sql_timestamp(end_ms)?,
                limit.clamp(1, 10_000) as i64
            ],
            |row| {
                Ok(AggregatePoint {
                    metric_id: metric_id.to_string(),
                    resolution_ms: row.get::<_, i64>(0)? as u32,
                    bucket_start_ms: row.get::<_, i64>(1)? as u64,
                    bucket_end_ms: row.get::<_, i64>(2)? as u64,
                    min: row.get(3)?,
                    max: row.get(4)?,
                    mean: row.get(5)?,
                    p95: row.get(6)?,
                    samples: row.get::<_, i64>(7)? as u64,
                    missing: row.get::<_, i64>(8)? as u64,
                })
            },
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Exact nearest-rank percentile for one aggregate bucket, computed from
    /// retained raw samples. This is separate from the bounded p95 stored by a
    /// rebuild and from the continuously maintained min/max/mean.
    pub fn bucket_percentile(
        &self,
        session_id: i64,
        metric_id: &str,
        bucket_start_ms: u64,
        resolution_ms: u32,
        fraction: f64,
    ) -> Result<Option<f64>, StorageError> {
        if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
            return Err(StorageError::InvalidFraction(fraction));
        }
        let resolution = i64::from(resolution_ms.clamp(1_000, 3_600_000));
        let start = to_sql_timestamp(bucket_start_ms)?;
        let end = start.saturating_add(resolution.saturating_sub(1));
        let count: i64 = self.connection.query_row(
            "SELECT COUNT(value) FROM samples
             WHERE session_id = ?1 AND metric_id = ?2
               AND timestamp_ms BETWEEN ?3 AND ?4 AND value IS NOT NULL",
            params![session_id, metric_id, start, end],
            |row| row.get(0),
        )?;
        if count <= 0 {
            return Ok(None);
        }
        let rank = ((count as f64 * fraction).ceil() as i64).clamp(1, count);
        let offset = rank - 1;
        Ok(Some(self.connection.query_row(
            "SELECT value FROM samples
             WHERE session_id = ?1 AND metric_id = ?2
               AND timestamp_ms BETWEEN ?3 AND ?4 AND value IS NOT NULL
             ORDER BY value LIMIT 1 OFFSET ?5",
            params![session_id, metric_id, start, end, offset],
            |row| row.get(0),
        )?))
    }

    /// Resolutions that currently have aggregates for a recording.
    pub fn aggregate_resolutions(&self, session_id: i64) -> Result<Vec<u32>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT DISTINCT resolution_ms FROM metric_aggregates
             WHERE session_id = ?1 ORDER BY resolution_ms",
        )?;
        let rows = statement.query_map([session_id], |row| row.get::<_, i64>(0))?;
        Ok(rows
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|value| value as u32)
            .collect())
    }

    /// Run SQLite's bounded quick integrity check.
    pub fn integrity_check(&self) -> Result<(), StorageError> {
        let result: String = self
            .connection
            .query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if result == "ok" {
            Ok(())
        } else {
            Err(StorageError::CorruptDatabase(result))
        }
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

    /// Store power/energy measurements and drop the oldest beyond the bound.
    fn insert_energy(
        &mut self,
        measurements: &[crate::energy::Measurement],
    ) -> Result<(), StorageError> {
        self.storage.save_energy_measurements(measurements)?;
        self.storage
            .prune_energy_observations(ENERGY_ROWS_PER_DOMAIN)?;
        Ok(())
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
/// Configuration snapshots kept; the oldest are removed first.
pub const MAX_CONFIGURATION_SNAPSHOTS: u32 = 1_000;
/// Revisions kept for each behavioral profile; the oldest are removed first.
pub const MAX_PROFILE_REVISIONS: u32 = 1_000;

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
    /// Distinct rows actually stored, known after the writer closes.
    pub stored_rows: Option<u64>,
    pub error: Option<String>,
}

enum RecordingMessage {
    Samples(Vec<SampleRow>),
    Energy(Vec<crate::energy::Measurement>),
    Stop,
}

/// How often a recording stores power/energy measurements. They feed
/// long-term views, so they are much sparser than ordinary samples.
const ENERGY_INTERVAL_MS: u64 = 60_000;
/// Power/energy measurements kept per domain, newest first.
const ENERGY_ROWS_PER_DOMAIN: u32 = 5_000;

fn lock_status(status: &Mutex<RecordingStatus>) -> std::sync::MutexGuard<'_, RecordingStatus> {
    status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Metric filter shared between the UI and the recording producer.
///
/// `all()` records everything; otherwise only the listed stable metric
/// identifiers are accepted. Filtering happens before the bounded queue.
#[derive(Clone, Debug, Default)]
pub struct MetricSelection {
    selected: Arc<Mutex<Option<std::collections::HashSet<String>>>>,
}

impl MetricSelection {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn from_metrics(metrics: impl IntoIterator<Item = String>) -> Self {
        Self {
            selected: Arc::new(Mutex::new(Some(metrics.into_iter().collect()))),
        }
    }

    pub fn allows(&self, metric: &str) -> bool {
        let guard = self
            .selected
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.as_ref().is_none_or(|set| set.contains(metric))
    }

    /// Sorted selection, or `None` when everything is recorded.
    pub fn selected(&self) -> Option<Vec<String>> {
        let guard = self
            .selected
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.as_ref().map(|set| {
            let mut values: Vec<String> = set.iter().cloned().collect();
            values.sort();
            values
        })
    }
}

/// Producer side of a recording, cloned into the sampling worker.
#[derive(Clone)]
pub struct RecordingFeed {
    sender: SyncSender<RecordingMessage>,
    status: Arc<Mutex<RecordingStatus>>,
    paused: Arc<AtomicBool>,
    selection: MetricSelection,
    /// Set when the owner deliberately stops; late submissions are ignored
    /// instead of being misreported as a worker failure.
    stopping: Arc<AtomicBool>,
    /// Snapshot time from which the next energy measurements are due.
    energy_due_ms: Arc<AtomicU64>,
}

impl RecordingFeed {
    /// Submit one batch without blocking. The queue is bounded; overflow is
    /// counted and reported rather than growing memory.
    fn enqueue(&self, message: RecordingMessage) {
        if self.paused.load(Ordering::Relaxed) || self.stopping.load(Ordering::Relaxed) {
            return;
        }
        match self.sender.try_send(message) {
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

    pub fn submit(&self, mut samples: Vec<SampleRow>) {
        samples.retain(|sample| self.selection.allows(&sample.metric_id));
        if !samples.is_empty() {
            self.enqueue(RecordingMessage::Samples(samples));
        }
    }

    /// Record a snapshot: every selected metric, and once per
    /// `ENERGY_INTERVAL_MS` the power/energy measurements behind them.
    pub fn submit_snapshot(&self, snapshot: &Snapshot) {
        self.submit(sample_rows_from_snapshot(snapshot));
        let now = snapshot.sampled_at_ms;
        let due = self.energy_due_ms.load(Ordering::Relaxed);
        // A due time further away than one interval means the clock went back.
        if now < due && due - now <= ENERGY_INTERVAL_MS {
            return;
        }
        let measurements = self.energy_measurements(snapshot);
        if !measurements.is_empty() {
            self.energy_due_ms
                .store(now.saturating_add(ENERGY_INTERVAL_MS), Ordering::Relaxed);
            self.enqueue(RecordingMessage::Energy(measurements));
        }
    }

    /// Measurements of the devices whose power metric is selected.
    fn energy_measurements(&self, snapshot: &Snapshot) -> Vec<crate::energy::Measurement> {
        fn selected<T: Clone>(
            items: &[T],
            selection: &MetricSelection,
            metric: impl Fn(&T) -> String,
        ) -> Vec<T> {
            items
                .iter()
                .filter(|item| selection.allows(&metric(item)))
                .cloned()
                .collect()
        }
        let at_ms = snapshot.sampled_at_ms;
        let domains = selected(&snapshot.power_domains, &self.selection, |domain| {
            format!("powercap.{}.power", domain.id)
        });
        let batteries = selected(&snapshot.batteries, &self.selection, |battery| {
            format!("battery.{}.power", battery.name)
        });
        let gpus = selected(&snapshot.gpus, &self.selection, |gpu| {
            format!("gpu.{}.power", gpu.id)
        });
        let mut measurements = crate::energy::cpu_power_measurements(&domains, at_ms);
        measurements.extend(crate::energy::battery_measurements(&batteries, at_ms));
        measurements.extend(crate::energy::gpu_power_measurements(
            &gpus,
            snapshot.gpu_nvml_status.as_deref(),
            at_ms,
        ));
        measurements
    }

    /// Benchmark lifecycle markers bypass the metric filter so a correlated
    /// recording always identifies warm-up, measurement and completion.
    pub fn submit_marker(&self, kind: &str, at_ms: u64) {
        self.enqueue(RecordingMessage::Samples(vec![SampleRow {
            metric_id: format!("marker.benchmark.{kind}"),
            timestamp_ms: at_ms,
            value: Some(at_ms as f64),
        }]));
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
        let mut status = lock_status(&self.status);
        // Terminal states are never overwritten by a stale pause command.
        if matches!(
            status.state,
            RecordingState::Failed | RecordingState::Completed
        ) {
            return;
        }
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
        Self::start_with_selection(
            path,
            label,
            interval_ms,
            busy_timeout,
            MetricSelection::all(),
        )
    }

    /// Start a recording that stores only the selected metrics.
    pub fn start_with_selection(
        path: &Path,
        label: &str,
        interval_ms: u64,
        busy_timeout: Duration,
        selection: MetricSelection,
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
                selection,
                stopping: Arc::new(AtomicBool::new(false)),
                energy_due_ms: Arc::new(AtomicU64::new(0)),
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
        let mut attempts = 0u32;
        loop {
            let written = match &message {
                RecordingMessage::Samples(batch) => writer.insert_batch(batch),
                RecordingMessage::Energy(measurements) => {
                    writer.insert_energy(measurements).map(|()| 0)
                }
                RecordingMessage::Stop => break 'outer,
            };
            match written {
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
    let stored_rows = writer.storage.sample_count(writer.session_id).ok();
    if failure.is_none() {
        let mut status = lock_status(&status);
        status.stored_rows = stored_rows;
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

impl Storage {
    // ------------------------------------------------------------- firmware

    /// Record a platform/firmware observation and update revision history.
    /// Duplicate observations are ignored. Returns true when a new row was
    /// stored.
    pub fn record_firmware_observation(
        &mut self,
        observation: &crate::firmware::FirmwareObservation,
    ) -> Result<bool, StorageError> {
        let transaction = self.connection.transaction()?;
        let changed = transaction.execute(
            "INSERT OR IGNORE INTO firmware_observations
                (platform_identity, source, source_id, collected_at_ms, firmware_vendor,
                 firmware_version, firmware_revision, firmware_date, system_manufacturer,
                 system_product, board_manufacturer, board_product, board_version,
                 architecture, document_sha256)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                observation.platform_identity,
                observation.source.as_str(),
                observation.source_id,
                observation.collected_at_ms as i64,
                observation.firmware_vendor,
                observation.firmware_version,
                observation.firmware_revision,
                observation.firmware_date,
                observation.system_manufacturer,
                observation.system_product,
                observation.board_manufacturer,
                observation.board_product,
                observation.board_version,
                observation.architecture,
                observation.document_sha256,
            ],
        )?;
        if changed > 0
            && let Some(label) = observation.revision_label()
        {
            let existing = transaction
                .query_row(
                    "SELECT id, platform_identity, revision_label, first_observed_ms,
                            last_observed_ms, observation_count, previous_revision,
                            transition_uncertain_start_ms, transition_uncertain_end_ms
                     FROM firmware_revisions WHERE platform_identity = ?1 AND revision_label = ?2",
                    params![observation.platform_identity, label],
                    read_firmware_revision,
                )
                .optional()?;
            let latest_other = transaction
                .query_row(
                    "SELECT id, platform_identity, revision_label, first_observed_ms,
                            last_observed_ms, observation_count, previous_revision,
                            transition_uncertain_start_ms, transition_uncertain_end_ms
                     FROM firmware_revisions
                     WHERE platform_identity = ?1 AND revision_label != ?2
                     ORDER BY last_observed_ms DESC LIMIT 1",
                    params![observation.platform_identity, label],
                    read_firmware_revision,
                )
                .optional()?;
            let merged = crate::firmware::merge_revision(
                existing.as_ref(),
                latest_other.as_ref(),
                &observation.platform_identity,
                label,
                observation.collected_at_ms,
            );
            transaction.execute(
                "INSERT INTO firmware_revisions
                    (platform_identity, revision_label, first_observed_ms, last_observed_ms,
                     observation_count, previous_revision, transition_uncertain_start_ms,
                     transition_uncertain_end_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(platform_identity, revision_label) DO UPDATE SET
                    first_observed_ms=excluded.first_observed_ms,
                    last_observed_ms=excluded.last_observed_ms,
                    observation_count=excluded.observation_count,
                    previous_revision=excluded.previous_revision,
                    transition_uncertain_start_ms=excluded.transition_uncertain_start_ms,
                    transition_uncertain_end_ms=excluded.transition_uncertain_end_ms",
                params![
                    merged.platform_identity,
                    merged.revision_label,
                    merged.first_observed_ms as i64,
                    merged.last_observed_ms as i64,
                    merged.observation_count as i64,
                    merged.previous_revision,
                    merged
                        .transition_uncertain_start_ms
                        .map(|value| value as i64),
                    merged.transition_uncertain_end_ms.map(|value| value as i64),
                ],
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// List firmware observations, newest first.
    pub fn firmware_observations(
        &self,
        platform: Option<&str>,
        limit: u32,
    ) -> Result<Vec<crate::firmware::FirmwareObservation>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id, platform_identity, source, source_id, collected_at_ms,
                    firmware_vendor, firmware_version, firmware_revision, firmware_date,
                    system_manufacturer, system_product, board_manufacturer, board_product,
                    board_version, architecture, document_sha256
             FROM firmware_observations
             WHERE (?1 IS NULL OR platform_identity = ?1)
             ORDER BY collected_at_ms DESC, id DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![platform, limit.clamp(1, 10_000)], |row| {
            let source: String = row.get(2)?;
            Ok(crate::firmware::FirmwareObservation {
                id: row.get(0)?,
                platform_identity: row.get(1)?,
                source: crate::firmware::ObservationSource::parse(&source)
                    .unwrap_or(crate::firmware::ObservationSource::UserMetadata),
                source_id: row.get(3)?,
                collected_at_ms: row.get::<_, i64>(4)? as u64,
                firmware_vendor: row.get(5)?,
                firmware_version: row.get(6)?,
                firmware_revision: row.get(7)?,
                firmware_date: row.get(8)?,
                system_manufacturer: row.get(9)?,
                system_product: row.get(10)?,
                board_manufacturer: row.get(11)?,
                board_product: row.get(12)?,
                board_version: row.get(13)?,
                architecture: row.get(14)?,
                document_sha256: row.get(15)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Latest observation for a platform, preferring direct physical sources.
    pub fn latest_firmware_observation(
        &self,
        platform: &str,
    ) -> Result<Option<crate::firmware::FirmwareObservation>, StorageError> {
        let observations = self.firmware_observations(Some(platform), 100)?;
        Ok(observations
            .iter()
            .find(|observation| observation.source.is_physical())
            .cloned()
            .or_else(|| observations.first().cloned()))
    }

    /// Longitudinal revision history, newest first.
    pub fn firmware_revisions(
        &self,
        platform: Option<&str>,
    ) -> Result<Vec<crate::firmware::FirmwareRevision>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id, platform_identity, revision_label, first_observed_ms,
                    last_observed_ms, observation_count, previous_revision,
                    transition_uncertain_start_ms, transition_uncertain_end_ms
             FROM firmware_revisions
             WHERE (?1 IS NULL OR platform_identity = ?1)
             ORDER BY last_observed_ms DESC, id DESC",
        )?;
        let rows = statement.query_map(params![platform], read_firmware_revision)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Import a validated exchange document, deduplicated by SHA-256.
    pub fn import_firmware_document(
        &mut self,
        document: &crate::exchange::ExchangeDocument,
        file_name: &str,
        imported_at_ms: u64,
    ) -> Result<crate::firmware::ImportOutcome, StorageError> {
        use crate::firmware::ImportOutcome;
        let digest = crate::exchange::document_digest(&document.raw);
        if let Some(existing) = self
            .connection
            .query_row(
                "SELECT id FROM firmware_imports WHERE document_sha256 = ?1",
                params![digest],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
        {
            return Ok(ImportOutcome::Duplicate(existing));
        }
        let platform = crate::firmware::platform_identity_from_exchange(document);
        let identity = document.payload.get("identity");
        let field = |name: &str| {
            identity
                .and_then(|value| value.get(name))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        let payload_json = serde_json::to_string(&document.payload)
            .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
        let raw_json = serde_json::to_string(&document.raw)
            .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
        self.connection.execute(
            "INSERT INTO firmware_imports
                (imported_at_ms, source_name, source_version, document_id, document_type,
                 observation_domain, contract_version, contract_minor, document_sha256,
                 file_name, platform_identity, firmware_vendor, firmware_version,
                 firmware_revision, payload_json, raw_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                imported_at_ms as i64,
                document.envelope.producer.name,
                document.envelope.producer.version,
                document.envelope.document_id,
                document.envelope.document_type.as_str(),
                document.envelope.observation_domain.as_str(),
                document.envelope.contract_version as i64,
                document.envelope.contract_minor as i64,
                digest,
                file_name,
                platform,
                field("firmwareVendor"),
                field("firmwareVersion"),
                field("firmwareRevision"),
                payload_json,
                raw_json,
            ],
        )?;
        Ok(ImportOutcome::Imported(self.connection.last_insert_rowid()))
    }

    /// Imported FirmwareScope metadata, newest first.
    pub fn firmware_imports(
        &self,
        limit: u32,
    ) -> Result<Vec<crate::firmware::ImportedFirmwareDocument>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id, imported_at_ms, source_name, source_version, document_id,
                    document_type, observation_domain, contract_version, contract_minor,
                    document_sha256, file_name, platform_identity, firmware_vendor,
                    firmware_version, firmware_revision
             FROM firmware_imports ORDER BY imported_at_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit.clamp(1, 10_000)], |row| {
            Ok(crate::firmware::ImportedFirmwareDocument {
                id: row.get(0)?,
                imported_at_ms: row.get::<_, i64>(1)? as u64,
                source_name: row.get(2)?,
                source_version: row.get(3)?,
                document_id: row.get(4)?,
                document_type: row.get(5)?,
                observation_domain: row.get(6)?,
                contract_version: row.get::<_, i64>(7)? as u32,
                contract_minor: row.get::<_, i64>(8)? as u32,
                document_sha256: row.get(9)?,
                file_name: row.get(10)?,
                platform_identity: row.get(11)?,
                firmware_vendor: row.get(12)?,
                firmware_version: row.get(13)?,
                firmware_revision: row.get(14)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Stored payload of one imported document (bounded by the exchange
    /// validator before insertion).
    pub fn firmware_import_payload(&self, id: i64) -> Result<Option<String>, StorageError> {
        Ok(self
            .connection
            .query_row(
                "SELECT payload_json FROM firmware_imports WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Latest import associated with a platform.
    pub fn latest_firmware_import(
        &self,
        platform: &str,
    ) -> Result<Option<crate::firmware::ImportedFirmwareDocument>, StorageError> {
        Ok(self
            .firmware_imports(10_000)?
            .into_iter()
            .find(|document| document.platform_identity == platform))
    }

    /// Distinct platform identities known from observations or imports.
    pub fn firmware_platforms(&self) -> Result<Vec<String>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT platform_identity FROM firmware_observations
             UNION SELECT platform_identity FROM firmware_imports
             ORDER BY 1",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Neutral local/imported discrepancy matrix for one platform.
    pub fn firmware_discrepancies(
        &self,
        platform: &str,
    ) -> Result<Vec<crate::firmware::DiscrepancyRow>, StorageError> {
        let local = self.latest_firmware_observation(platform)?;
        let imported = self.latest_firmware_import(platform)?;
        Ok(crate::firmware::discrepancy_matrix(
            local.as_ref(),
            imported.as_ref(),
        ))
    }
    /// Insert or update a validated campaign.
    pub fn save_campaign(
        &mut self,
        campaign: &crate::campaign::CampaignPlan,
    ) -> Result<(), StorageError> {
        campaign
            .validate()
            .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
        let payload = serde_json::to_string(campaign)
            .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
        self.connection.execute(
            "INSERT INTO campaigns
                (campaign_id, name, created_at_ms, updated_at_ms, step_count, payload_json)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(campaign_id) DO UPDATE SET
                name=excluded.name,
                updated_at_ms=excluded.updated_at_ms,
                step_count=excluded.step_count,
                payload_json=excluded.payload_json",
            params![
                campaign.campaign_id,
                campaign.name,
                campaign.created_at_ms as i64,
                campaign.updated_at_ms as i64,
                campaign.steps.len() as i64,
                payload,
            ],
        )?;
        Ok(())
    }

    /// List campaigns, newest first.
    pub fn campaigns(
        &self,
        limit: u32,
    ) -> Result<Vec<crate::campaign::CampaignPlan>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT payload_json FROM campaigns ORDER BY created_at_ms DESC, campaign_id LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit.clamp(1, 10_000)], |row| {
            row.get::<_, String>(0)
        })?;
        let mut campaigns = Vec::new();
        for payload in rows {
            let payload = payload?;
            let campaign: crate::campaign::CampaignPlan = serde_json::from_str(&payload)
                .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
            campaign
                .validate()
                .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
            campaigns.push(campaign);
        }
        Ok(campaigns)
    }

    /// Load one campaign by id.
    pub fn load_campaign(
        &self,
        campaign_id: &str,
    ) -> Result<Option<crate::campaign::CampaignPlan>, StorageError> {
        let payload: Option<String> = self
            .connection
            .query_row(
                "SELECT payload_json FROM campaigns WHERE campaign_id = ?1",
                params![campaign_id],
                |row| row.get(0),
            )
            .optional()?;
        match payload {
            None => Ok(None),
            Some(payload) => {
                let campaign: crate::campaign::CampaignPlan = serde_json::from_str(&payload)
                    .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
                campaign
                    .validate()
                    .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
                Ok(Some(campaign))
            }
        }
    }

    /// Delete a campaign.
    pub fn delete_campaign(&mut self, campaign_id: &str) -> Result<bool, StorageError> {
        Ok(self.connection.execute(
            "DELETE FROM campaigns WHERE campaign_id = ?1",
            params![campaign_id],
        )? > 0)
    }
    /// Insert or update a validated hypothesis.
    pub fn save_hypothesis(
        &mut self,
        hypothesis: &crate::hypothesis::Hypothesis,
    ) -> Result<(), StorageError> {
        hypothesis
            .validate()
            .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
        let payload = serde_json::to_string(hypothesis)
            .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
        let others: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM hypotheses WHERE incident_id = ?1 AND id != ?2",
            params![hypothesis.incident_id, hypothesis.id],
            |row| row.get(0),
        )?;
        let limit = crate::hypothesis::MAX_HYPOTHESES_PER_INCIDENT;
        if others >= limit as i64 {
            return Err(StorageError::InvalidMetadata(format!(
                "incident {} already has {limit} hypotheses",
                hypothesis.incident_id
            )));
        }
        self.connection.execute(
            "INSERT INTO hypotheses
                (id, incident_id, title, status, created_at_ms, updated_at_ms, link_count, payload_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(id) DO UPDATE SET
                incident_id=excluded.incident_id,
                title=excluded.title,
                status=excluded.status,
                updated_at_ms=excluded.updated_at_ms,
                link_count=excluded.link_count,
                payload_json=excluded.payload_json",
            params![
                hypothesis.id,
                hypothesis.incident_id,
                hypothesis.title,
                hypothesis.status.as_str(),
                hypothesis.created_at_ms as i64,
                hypothesis.updated_at_ms as i64,
                hypothesis.links.len() as i64,
                payload,
            ],
        )?;
        Ok(())
    }

    /// List hypotheses for an incident (or all) newest first.
    pub fn hypotheses(
        &self,
        incident_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<crate::hypothesis::Hypothesis>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT payload_json FROM hypotheses
             WHERE (?1 IS NULL OR incident_id = ?1)
             ORDER BY updated_at_ms DESC, id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![incident_id, limit.clamp(1, 10_000)], |row| {
            row.get::<_, String>(0)
        })?;
        let mut hypotheses = Vec::new();
        for payload in rows {
            let payload = payload?;
            let hypothesis: crate::hypothesis::Hypothesis = serde_json::from_str(&payload)
                .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
            hypothesis
                .validate()
                .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
            hypotheses.push(hypothesis);
        }
        Ok(hypotheses)
    }

    /// Load one hypothesis.
    pub fn load_hypothesis(
        &self,
        id: &str,
    ) -> Result<Option<crate::hypothesis::Hypothesis>, StorageError> {
        let payload: Option<String> = self
            .connection
            .query_row(
                "SELECT payload_json FROM hypotheses WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        match payload {
            None => Ok(None),
            Some(payload) => {
                let hypothesis: crate::hypothesis::Hypothesis = serde_json::from_str(&payload)
                    .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
                hypothesis
                    .validate()
                    .map_err(|error| StorageError::InvalidMetadata(error.to_string()))?;
                Ok(Some(hypothesis))
            }
        }
    }

    /// Delete a hypothesis.
    pub fn delete_hypothesis(&mut self, id: &str) -> Result<bool, StorageError> {
        Ok(self
            .connection
            .execute("DELETE FROM hypotheses WHERE id = ?1", params![id])?
            > 0)
    }

    /// Persist one configuration snapshot, deduplicated by canonical digest.
    ///
    /// Returns the existing row id when the identical document was stored
    /// before. The payload is validated by serializing the typed model.
    pub fn save_configuration_snapshot(
        &self,
        snapshot: &crate::configuration::ConfigurationSnapshot,
    ) -> Result<i64, StorageError> {
        let payload = snapshot
            .canonical_json()
            .map_err(|error| StorageError::InvalidSnapshot(error.to_string()))?;
        let digest = snapshot
            .digest()
            .map_err(|error| StorageError::InvalidSnapshot(error.to_string()))?;
        self.connection.execute(
            "INSERT INTO configuration_snapshots (
                 observed_at_ms, app_version, format_version, digest,
                 component_count, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(digest) DO NOTHING",
            params![
                to_sql_timestamp(snapshot.observed_at_ms)?,
                snapshot.app_version,
                snapshot.format_version,
                digest,
                snapshot.components.len() as u32,
                payload
            ],
        )?;
        self.prune_configuration_snapshots(MAX_CONFIGURATION_SNAPSHOTS)?;
        Ok(self.connection.query_row(
            "SELECT id FROM configuration_snapshots WHERE digest = ?1",
            [digest],
            |row| row.get(0),
        )?)
    }

    /// Bounded listing of stored snapshots, newest first.
    pub fn configuration_snapshots(
        &self,
        limit: u32,
    ) -> Result<Vec<ConfigurationSnapshotRow>, StorageError> {
        let limit = limit.clamp(1, 100);
        let mut statement = self.connection.prepare(
            "SELECT id, observed_at_ms, app_version, format_version, digest, component_count
             FROM configuration_snapshots
             ORDER BY observed_at_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            Ok(ConfigurationSnapshotRow {
                id: row.get(0)?,
                observed_at_ms: row.get::<_, i64>(1)? as u64,
                app_version: row.get(2)?,
                format_version: row.get::<_, i64>(3)? as u32,
                digest: row.get(4)?,
                component_count: row.get::<_, i64>(5)? as u32,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Latest stored snapshot metadata, if any.
    pub fn latest_configuration_snapshot(
        &self,
    ) -> Result<Option<ConfigurationSnapshotRow>, StorageError> {
        Ok(self.configuration_snapshots(1)?.into_iter().next())
    }

    /// Load and re-validate one stored snapshot.
    pub fn load_configuration_snapshot(
        &self,
        id: i64,
    ) -> Result<Option<crate::configuration::ConfigurationSnapshot>, StorageError> {
        let payload: Option<String> = self
            .connection
            .query_row(
                "SELECT payload_json FROM configuration_snapshots WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        match payload {
            Some(json) => crate::configuration::ConfigurationSnapshot::from_json(&json)
                .map(Some)
                .map_err(|error| StorageError::InvalidSnapshot(error.to_string())),
            None => Ok(None),
        }
    }

    /// Deterministic diff between two stored snapshots.
    pub fn configuration_diff(
        &self,
        from_id: i64,
        to_id: i64,
    ) -> Result<Option<crate::configuration::ConfigurationDiff>, StorageError> {
        let (Some(previous), Some(current)) = (
            self.load_configuration_snapshot(from_id)?,
            self.load_configuration_snapshot(to_id)?,
        ) else {
            return Ok(None);
        };
        Ok(Some(crate::configuration::diff(&previous, &current)))
    }

    /// Keep only the newest `keep` configuration snapshots. Returns how many
    /// were removed. This bounds derived history independently of recordings.
    pub fn prune_configuration_snapshots(&self, keep: u32) -> Result<usize, StorageError> {
        let keep = keep.clamp(1, 1_000);
        Ok(self.connection.execute(
            "DELETE FROM configuration_snapshots
             WHERE id NOT IN (
                 SELECT id FROM configuration_snapshots
                 ORDER BY observed_at_ms DESC, id DESC LIMIT ?1
             )",
            [keep],
        )?)
    }

    /// Persist one behavioral profile revision.
    ///
    /// An identical document is deduplicated by digest. A *different* document
    /// claiming an already stored key+revision is rejected by the unique
    /// constraint instead of silently redefining a baseline.
    pub fn save_behavioral_profile(
        &self,
        profile: &crate::profile::BehavioralProfile,
    ) -> Result<i64, StorageError> {
        let payload = profile
            .canonical_json()
            .map_err(|error| StorageError::InvalidProfile(error.to_string()))?;
        let digest = profile
            .digest()
            .map_err(|error| StorageError::InvalidProfile(error.to_string()))?;
        self.connection.execute(
            "INSERT INTO behavioral_profiles (
                 component_id, metric_id, unit, workload, power, revision,
                 created_at_ms, lifecycle, confidence, valid_samples, median,
                 mad, digest, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(digest) DO NOTHING",
            params![
                profile.key.component_id,
                profile.key.metric_id,
                profile.key.unit,
                profile.key.workload.slug(),
                profile.key.power.slug(),
                profile.revision,
                to_sql_timestamp(profile.created_at_ms)?,
                profile.lifecycle.slug(),
                profile.confidence.level.slug(),
                profile.summary.valid as i64,
                profile.summary.median,
                profile.summary.mad,
                digest,
                payload
            ],
        )?;
        self.prune_behavioral_profile_revisions(MAX_PROFILE_REVISIONS)?;
        Ok(self.connection.query_row(
            "SELECT id FROM behavioral_profiles WHERE digest = ?1",
            [digest],
            |row| row.get(0),
        )?)
    }

    fn behavioral_profile_rows(
        &self,
        filter: Option<&crate::profile::ProfileKey>,
        limit: u32,
    ) -> Result<Vec<BehavioralProfileRow>, StorageError> {
        let limit = limit.clamp(1, 1_000);
        let mut statement = self.connection.prepare(
            "SELECT id, component_id, metric_id, unit, workload, power, revision,
                    created_at_ms, lifecycle, confidence, valid_samples, median,
                    mad, digest
             FROM behavioral_profiles
             WHERE (?1 IS NULL OR component_id = ?1)
               AND (?2 IS NULL OR metric_id = ?2)
               AND (?3 IS NULL OR unit = ?3)
               AND (?4 IS NULL OR workload = ?4)
               AND (?5 IS NULL OR power = ?5)
             ORDER BY created_at_ms DESC, id DESC LIMIT ?6",
        )?;
        let (component, metric, unit, workload, power) = match filter {
            Some(key) => (
                Some(key.component_id.as_str()),
                Some(key.metric_id.as_str()),
                Some(key.unit.as_str()),
                Some(key.workload.slug()),
                Some(key.power.slug()),
            ),
            None => (None, None, None, None, None),
        };
        let rows = statement.query_map(
            params![component, metric, unit, workload, power, limit],
            |row| {
                Ok(BehavioralProfileRow {
                    id: row.get(0)?,
                    key: crate::profile::ProfileKey {
                        component_id: row.get(1)?,
                        metric_id: row.get(2)?,
                        unit: row.get(3)?,
                        workload: crate::profile::WorkloadContext::from_slug(
                            &row.get::<_, String>(4)?,
                        ),
                        power: crate::profile::PowerContext::from_slug(&row.get::<_, String>(5)?),
                    },
                    revision: row.get::<_, i64>(6)? as u32,
                    created_at_ms: row.get::<_, i64>(7)? as u64,
                    lifecycle: row.get(8)?,
                    confidence: row.get(9)?,
                    valid_samples: row.get::<_, i64>(10)? as u64,
                    median: row.get(11)?,
                    mad: row.get(12)?,
                    digest: row.get(13)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Bounded listing of behavioral profile revisions, newest first.
    pub fn behavioral_profiles(
        &self,
        limit: u32,
    ) -> Result<Vec<BehavioralProfileRow>, StorageError> {
        self.behavioral_profile_rows(None, limit)
    }

    /// Bounded revisions for one context-aware key, newest revision first.
    pub fn behavioral_profile_revisions(
        &self,
        key: &crate::profile::ProfileKey,
        limit: u32,
    ) -> Result<Vec<BehavioralProfileRow>, StorageError> {
        self.behavioral_profile_rows(Some(key), limit)
    }

    /// Most recent revision for one key.
    pub fn latest_behavioral_profile(
        &self,
        key: &crate::profile::ProfileKey,
    ) -> Result<Option<BehavioralProfileRow>, StorageError> {
        Ok(self
            .behavioral_profile_revisions(key, 1)?
            .into_iter()
            .next())
    }

    /// Load and revalidate one stored profile revision.
    pub fn load_behavioral_profile(
        &self,
        id: i64,
    ) -> Result<Option<crate::profile::BehavioralProfile>, StorageError> {
        let payload: Option<String> = self
            .connection
            .query_row(
                "SELECT payload_json FROM behavioral_profiles WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        match payload {
            Some(json) => crate::profile::BehavioralProfile::from_json(&json)
                .map(Some)
                .map_err(|error| StorageError::InvalidProfile(error.to_string())),
            None => Ok(None),
        }
    }

    /// Compare two stored revisions without claiming more than the
    /// compatibility rules allow.
    pub fn compare_behavioral_profiles(
        &self,
        from_id: i64,
        to_id: i64,
    ) -> Result<Option<crate::profile::ProfileComparison>, StorageError> {
        let (Some(from), Some(to)) = (
            self.load_behavioral_profile(from_id)?,
            self.load_behavioral_profile(to_id)?,
        ) else {
            return Ok(None);
        };
        Ok(Some(from.compare(&to)))
    }

    /// Distinct context-aware profile keys, most recently updated first.
    /// Bounded so a large database cannot load an unbounded key list.
    pub fn behavioral_profile_keys(
        &self,
        limit: u32,
    ) -> Result<Vec<crate::profile::ProfileKey>, StorageError> {
        let limit = limit.clamp(1, 1_000);
        let mut statement = self.connection.prepare(
            "SELECT component_id, metric_id, unit, workload, power,
                    MAX(created_at_ms) AS latest
             FROM behavioral_profiles
             GROUP BY component_id, metric_id, unit, workload, power
             ORDER BY latest DESC, component_id, metric_id
             LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            Ok(crate::profile::ProfileKey {
                component_id: row.get(0)?,
                metric_id: row.get(1)?,
                unit: row.get(2)?,
                workload: crate::profile::WorkloadContext::from_slug(&row.get::<_, String>(3)?),
                power: crate::profile::PowerContext::from_slug(&row.get::<_, String>(4)?),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Persist energy measurements, deduplicated by canonical digest.
    /// Returns how many new rows were inserted.
    pub fn save_energy_measurements(
        &self,
        measurements: &[crate::energy::Measurement],
    ) -> Result<usize, StorageError> {
        let mut inserted = 0;
        let transaction = self.connection.unchecked_transaction()?;
        for measurement in measurements.iter().take(10_000) {
            let payload = measurement
                .canonical_json()
                .map_err(|error| StorageError::InvalidEnergy(error.to_string()))?;
            let digest = measurement
                .digest()
                .map_err(|error| StorageError::InvalidEnergy(error.to_string()))?;
            inserted += transaction.execute(
                "INSERT INTO energy_observations (
                     at_ms, domain_kind, domain_identity, measurement_kind, quality,
                     power_watts, energy_joules, interval_ms, source, interface,
                     hardware_identity, counter_max_joules, note, digest, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(digest) DO NOTHING",
                params![
                    to_sql_timestamp(measurement.at_ms)?,
                    measurement.domain.kind.slug(),
                    measurement.domain.identity,
                    format!("{:?}", measurement.kind).to_ascii_lowercase(),
                    measurement.quality.slug(),
                    measurement.power_watts,
                    measurement.energy_joules,
                    measurement.interval_ms.map(|value| value as i64),
                    measurement.provenance.source,
                    measurement.provenance.interface,
                    measurement.provenance.hardware_identity,
                    measurement.counter_max_joules,
                    measurement.note,
                    digest,
                    payload
                ],
            )?;
        }
        transaction.commit()?;
        Ok(inserted)
    }

    /// Bounded listing, newest first, optionally of one domain kind.
    pub fn energy_observations(
        &self,
        kind: Option<crate::energy::DomainKind>,
        limit: u32,
    ) -> Result<Vec<EnergyObservationRow>, StorageError> {
        let limit = limit.clamp(1, 1_000);
        let mut statement = self.connection.prepare(
            "SELECT id, at_ms, domain_kind, domain_identity, measurement_kind,
                    quality, power_watts, energy_joules, source, digest
             FROM energy_observations WHERE ?2 IS NULL OR domain_kind = ?2
             ORDER BY at_ms DESC, id DESC LIMIT ?1",
        )?;
        let kind = kind.map(|kind| kind.slug());
        let rows = statement.query_map(params![limit, kind], |row| {
            let kind: String = row.get(2)?;
            let identity: Option<String> = row.get(3)?;
            Ok(EnergyObservationRow {
                id: row.get(0)?,
                at_ms: row.get::<_, i64>(1)? as u64,
                domain: identity
                    .map(|identity| format!("{kind}:{identity}"))
                    .unwrap_or(kind),
                kind: row.get(4)?,
                quality: row.get(5)?,
                power_watts: row.get(6)?,
                energy_joules: row.get(7)?,
                source: row.get(8)?,
                digest: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Measurements in an inclusive time range, oldest first. When there are
    /// more than `limit`, the newest are returned.
    pub fn energy_measurements_between(
        &self,
        start_ms: u64,
        end_ms: u64,
        limit: u32,
    ) -> Result<Vec<crate::energy::Measurement>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT payload_json FROM energy_observations
             WHERE at_ms BETWEEN ?1 AND ?2 ORDER BY at_ms DESC, id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(
            params![
                to_sql_timestamp(start_ms)?,
                to_sql_timestamp(end_ms)?,
                limit
            ],
            |row| row.get::<_, String>(0),
        )?;
        let mut measurements = Vec::new();
        for row in rows {
            measurements.push(
                crate::energy::Measurement::from_json(&row?)
                    .map_err(|error| StorageError::InvalidEnergy(error.to_string()))?,
            );
        }
        measurements.reverse();
        Ok(measurements)
    }

    /// Recordings that overlap an inclusive time range, oldest first. One that
    /// was interrupted has no end time and may still have samples in it.
    pub fn sessions_between(&self, start_ms: u64, end_ms: u64) -> Result<Vec<i64>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT id FROM sessions
             WHERE started_at_ms <= ?2 AND COALESCE(ended_at_ms, ?2) >= ?1
             ORDER BY started_at_ms, id",
        )?;
        let rows = statement.query_map(
            params![to_sql_timestamp(start_ms)?, to_sql_timestamp(end_ms)?],
            |row| row.get(0),
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Statistics of the recorded power and temperature metrics on both sides
    /// of an incident. The flag tells whether a row is from its start on.
    pub fn window_stats(
        &self,
        window: crate::incident_context::ContextWindow,
    ) -> Result<Vec<(String, bool, crate::incident_context::WindowStats)>, StorageError> {
        // CROSS JOIN fixes the order: first the few matching recordings, then
        // their samples through the time index instead of the whole table.
        let mut statement = self.connection.prepare(
            "SELECT samples.metric_id, samples.timestamp_ms >= ?2 AS after,
                    COUNT(value), AVG(value), MAX(value)
             FROM sessions CROSS JOIN samples ON samples.session_id = sessions.id
             WHERE sessions.started_at_ms <= ?3 AND COALESCE(sessions.ended_at_ms, ?3) >= ?1
               AND samples.timestamp_ms BETWEEN ?1 AND ?3 AND value IS NOT NULL
               AND (metric_id LIKE '%.temperature' OR metric_id LIKE '%.power'
                    OR metric_id LIKE '%:sensor.category.temperature:%'
                    OR metric_id LIKE '%:sensor.category.power:%')
             GROUP BY samples.metric_id, after",
        )?;
        let rows = statement.query_map(
            params![
                to_sql_timestamp(window.start_ms)?,
                to_sql_timestamp(window.incident_ms)?,
                to_sql_timestamp(window.end_ms)?
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    crate::incident_context::WindowStats {
                        samples: row.get::<_, i64>(2)? as u64,
                        mean: row.get(3)?,
                        peak: row.get(4)?,
                    },
                ))
            },
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Load and revalidate one stored measurement.
    pub fn load_energy_measurement(
        &self,
        id: i64,
    ) -> Result<Option<crate::energy::Measurement>, StorageError> {
        let payload: Option<String> = self
            .connection
            .query_row(
                "SELECT payload_json FROM energy_observations WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        match payload {
            Some(json) => crate::energy::Measurement::from_json(&json)
                .map(Some)
                .map_err(|error| StorageError::InvalidEnergy(error.to_string())),
            None => Ok(None),
        }
    }

    /// Keep the newest `keep_per_domain` observations of every measurement
    /// domain, so a busy domain cannot push out the history of a quiet one.
    pub fn prune_energy_observations(&self, keep_per_domain: u32) -> Result<usize, StorageError> {
        Ok(self.connection.execute(
            "DELETE FROM energy_observations WHERE id IN (
                 SELECT id FROM (
                     SELECT id, ROW_NUMBER() OVER (
                         PARTITION BY domain_kind, domain_identity
                         ORDER BY at_ms DESC, id DESC
                     ) AS position FROM energy_observations
                 ) WHERE position > ?1
             )",
            [keep_per_domain.max(1)],
        )?)
    }

    /// Keep at most `keep_per_key` revisions of every profile key. Returns the
    /// number of removed rows.
    pub fn prune_behavioral_profile_revisions(
        &self,
        keep_per_key: u32,
    ) -> Result<usize, StorageError> {
        let keep = keep_per_key.clamp(1, 1_000);
        Ok(self.connection.execute(
            "DELETE FROM behavioral_profiles WHERE id IN (
                 SELECT id FROM (
                     SELECT id, ROW_NUMBER() OVER (
                         PARTITION BY component_id, metric_id, unit, workload, power
                         ORDER BY revision DESC, id DESC
                     ) AS position FROM behavioral_profiles
                 ) WHERE position > ?1
             )",
            [keep],
        )?)
    }
}

fn read_firmware_revision(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<crate::firmware::FirmwareRevision> {
    Ok(crate::firmware::FirmwareRevision {
        id: row.get(0)?,
        platform_identity: row.get(1)?,
        revision_label: row.get(2)?,
        first_observed_ms: row.get::<_, i64>(3)? as u64,
        last_observed_ms: row.get::<_, i64>(4)? as u64,
        observation_count: row.get::<_, i64>(5)? as u64,
        previous_revision: row.get(6)?,
        transition_uncertain_start_ms: row.get::<_, Option<i64>>(7)?.map(|value| value as u64),
        transition_uncertain_end_ms: row.get::<_, Option<i64>>(8)?.map(|value| value as u64),
    })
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
    fn continuous_aggregates_follow_recording_writes() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("continuous", 0, 1_000).unwrap();
        storage
            .insert_samples(
                id,
                &[
                    sample("m", 0, Some(1.0)),
                    sample("m", 1_000, Some(2.0)),
                    sample("m", 2_000, None),
                ],
            )
            .unwrap();
        let buckets = storage
            .query_aggregates(id, "m", CONTINUOUS_AGGREGATE_RESOLUTION_MS, 0, 59_999, 10)
            .unwrap();
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].samples, 2);
        assert_eq!(buckets[0].missing, 1);
        assert_eq!(buckets[0].min, Some(1.0));
        assert_eq!(buckets[0].max, Some(2.0));
        assert_eq!(buckets[0].mean, Some(1.5));
        assert_eq!(buckets[0].p95, None, "p95 requires an explicit rebuild");

        // A retry updates the raw value; the update trigger recomputes the
        // bucket instead of double-counting the observation.
        storage
            .insert_samples(id, &[sample("m", 1_000, Some(5.0))])
            .unwrap();
        let buckets = storage
            .query_aggregates(id, "m", CONTINUOUS_AGGREGATE_RESOLUTION_MS, 0, 59_999, 10)
            .unwrap();
        assert_eq!(buckets[0].samples, 2);
        assert_eq!(buckets[0].missing, 1);
        assert_eq!(buckets[0].min, Some(1.0));
        assert_eq!(buckets[0].max, Some(5.0));
        assert_eq!(buckets[0].mean, Some(3.0));

        storage
            .insert_samples(id, &[sample("m", 60_000, Some(7.0))])
            .unwrap();
        assert_eq!(
            storage
                .query_aggregates(id, "m", CONTINUOUS_AGGREGATE_RESOLUTION_MS, 0, 120_000, 10)
                .unwrap()
                .len(),
            2
        );

        storage
            .rebuild_aggregates(id, CONTINUOUS_AGGREGATE_RESOLUTION_MS)
            .unwrap();
        let rebuilt = storage
            .query_aggregates(id, "m", CONTINUOUS_AGGREGATE_RESOLUTION_MS, 0, 59_999, 10)
            .unwrap();
        assert_eq!(rebuilt[0].p95, Some(5.0));
        assert_eq!(
            storage.bucket_percentile(id, "m", 0, 60_000, 0.95).unwrap(),
            Some(5.0)
        );
        assert!(
            storage
                .bucket_percentile(id, "m", 180_000, 60_000, 0.95)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            storage.bucket_percentile(id, "m", 0, 60_000, 1.5),
            Err(StorageError::InvalidFraction(_))
        ));

        storage
            .finish_session(id, SessionStatus::Completed, 120_000)
            .unwrap();
        assert_eq!(storage.delete_session(id).unwrap(), DeleteOutcome::Deleted);
        assert!(
            storage
                .query_aggregates(id, "m", CONTINUOUS_AGGREGATE_RESOLUTION_MS, 0, 120_000, 10)
                .unwrap()
                .is_empty(),
            "aggregates cascade with their session"
        );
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
        let sessions = owner.sessions().unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Interrupted);
        // The true end time is unknown after a crash; it must not be invented.
        assert_eq!(sessions[0].ended_at_ms, None);
        // Recovery is idempotent.
        assert_eq!(owner.recover_interrupted_sessions().unwrap(), 0);
    }

    #[test]
    fn failed_migration_does_not_advance_the_schema_version_and_can_resume() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial.sqlite3");
        {
            let connection = Connection::open(&path).unwrap();
            // A plausible legacy file whose `samples` table is missing.
            connection
                .execute_batch(
                    "PRAGMA user_version = 1;
                     CREATE TABLE sessions (id INTEGER PRIMARY KEY);",
                )
                .unwrap();
        }
        let error = Storage::open(&path).err().expect("migration must fail");
        assert!(!error.to_string().is_empty());
        {
            let connection = Connection::open(&path).unwrap();
            let version: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, 1, "a failed step must not advance the version");
        }
        // Repair the missing table and reopen: migrations resume from v1.
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE samples (
                         session_id INTEGER NOT NULL,
                         metric_id TEXT NOT NULL,
                         timestamp_ms INTEGER NOT NULL,
                         value REAL,
                         PRIMARY KEY (session_id, metric_id, timestamp_ms)
                     );",
                )
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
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
    fn terminal_recording_states_are_protected_from_pause_commands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal.sqlite3");
        let session =
            RecordingSession::start(&path, "terminal", 1000, Duration::from_millis(500)).unwrap();
        let feed = session.feed();
        let status = session.stop();
        assert_eq!(status.state, RecordingState::Completed);
        feed.set_paused(true);
        assert_eq!(feed.status().state, RecordingState::Completed);
        feed.set_paused(false);
        assert_eq!(feed.status().state, RecordingState::Completed);
    }

    #[test]
    fn an_empty_recording_completes_without_observations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.sqlite3");
        let session =
            RecordingSession::start(&path, "empty", 1000, Duration::from_millis(500)).unwrap();
        let status = session.stop();
        assert_eq!(status.state, RecordingState::Completed);
        assert_eq!(status.samples_written, 0);
        assert!(status.error.is_none());
        let storage = Storage::open_read_only(&path).unwrap();
        assert_eq!(storage.samples_all().unwrap(), 0);
    }

    #[test]
    fn continuous_aggregates_match_an_independent_computation() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("cross-check", 0, 1_000).unwrap();
        let resolution = CONTINUOUS_AGGREGATE_RESOLUTION_MS as u64;

        // Five buckets, 20 observations each, deterministic values and gaps.
        let mut rows = Vec::new();
        let mut expected: Vec<Vec<Option<f64>>> = vec![Vec::new(); 5];
        for bucket in 0..5u64 {
            for index in 0..20u64 {
                let at = bucket * resolution + index * 1_000;
                let value = if index % 7 == 3 {
                    None
                } else {
                    Some(((bucket * 37 + index * 13) % 101) as f64 / 3.0)
                };
                expected[bucket as usize].push(value);
                rows.push(sample("m", at, value));
            }
        }
        storage.insert_samples(id, &rows).unwrap();

        let check = |storage: &Storage, with_p95: bool| {
            let points = storage
                .query_aggregates(
                    id,
                    "m",
                    CONTINUOUS_AGGREGATE_RESOLUTION_MS,
                    0,
                    5 * resolution,
                    10,
                )
                .unwrap();
            assert_eq!(points.len(), 5);
            for (bucket, point) in points.iter().enumerate() {
                let values: Vec<f64> = expected[bucket].iter().flatten().copied().collect();
                let missing = expected[bucket]
                    .iter()
                    .filter(|value| value.is_none())
                    .count() as u64;
                assert_eq!(point.samples, values.len() as u64, "bucket {bucket} count");
                assert_eq!(point.missing, missing, "bucket {bucket} missing");
                assert_eq!(
                    point.min,
                    values.iter().copied().reduce(f64::min),
                    "bucket {bucket} min"
                );
                assert_eq!(
                    point.max,
                    values.iter().copied().reduce(f64::max),
                    "bucket {bucket} max"
                );
                let mean = values.iter().sum::<f64>() / values.len() as f64;
                let stored = point.mean.unwrap();
                assert!(
                    (stored - mean).abs() < 1e-9,
                    "bucket {bucket} mean {stored} != {mean}"
                );
                if with_p95 {
                    let mut sorted = values.clone();
                    sorted.sort_by(f64::total_cmp);
                    let rank =
                        ((sorted.len() as f64 * 0.95).ceil() as usize).clamp(1, sorted.len());
                    assert_eq!(point.p95, Some(sorted[rank - 1]), "bucket {bucket} p95");
                } else {
                    assert_eq!(point.p95, None, "continuous p95 is explicitly unavailable");
                }
            }
        };

        // Trigger-maintained aggregates.
        check(&storage, false);
        // Explicit rebuild must agree with the same independent computation.
        storage
            .rebuild_aggregates(id, CONTINUOUS_AGGREGATE_RESOLUTION_MS)
            .unwrap();
        check(&storage, true);
    }

    #[test]
    fn metric_selection_is_applied_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selected.sqlite3");
        let selection = MetricSelection::from_metrics(["cpu.usage".to_string()]);
        let session = RecordingSession::start_with_selection(
            &path,
            "selected",
            1000,
            Duration::from_millis(500),
            selection.clone(),
        )
        .unwrap();
        let feed = session.feed();
        feed.submit(vec![sample("cpu.usage", 1, Some(1.0))]);
        feed.submit(vec![sample("gpu.usage", 1, Some(2.0))]);
        feed.submit(vec![
            sample("cpu.usage", 2, Some(3.0)),
            sample("memory.used", 2, Some(4.0)),
        ]);
        let status = session.stop();
        assert_eq!(status.state, RecordingState::Completed, "{status:?}");
        assert_eq!(status.samples_written, 2);
        assert_eq!(status.stored_rows, Some(2));
        let storage = Storage::open_read_only(&path).unwrap();
        let rows = storage.session_samples(status.session_id).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.metric_id == "cpu.usage"));
        assert_eq!(selection.selected(), Some(vec!["cpu.usage".to_string()]));
    }

    #[test]
    fn benchmark_markers_bypass_the_metric_filter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("markers.sqlite3");
        let selection = MetricSelection::from_metrics(["cpu.usage".to_string()]);
        let session = RecordingSession::start_with_selection(
            &path,
            "markers",
            1000,
            Duration::from_millis(500),
            selection,
        )
        .unwrap();
        let feed = session.feed();
        feed.submit(vec![sample("gpu.usage", 1, Some(1.0))]);
        feed.submit_marker("start", 10);
        feed.submit_marker("measurement_end", 20);
        let status = session.stop();
        assert_eq!(status.state, RecordingState::Completed);
        let storage = Storage::open_read_only(&path).unwrap();
        let rows = storage.session_samples(status.session_id).unwrap();
        assert_eq!(rows.len(), 2, "only markers, no filtered metric: {rows:?}");
        assert!(
            rows.iter()
                .all(|row| row.metric_id.starts_with("marker.benchmark."))
        );
        assert!(
            rows.iter()
                .any(|row| row.metric_id == "marker.benchmark.start")
        );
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
    fn zero_day_retention_is_clamped_and_matches_the_preview() {
        let mut storage = Storage::in_memory().unwrap();
        let now = 10_000_000_000u64;
        let recent = storage
            .start_session("recent", now - 3_600_000, 1000)
            .unwrap();
        storage
            .finish_session(recent, SessionStatus::Completed, now - 3_500_000)
            .unwrap();
        let old = storage.start_session("old", 1_000, 1000).unwrap();
        storage
            .finish_session(old, SessionStatus::Completed, 2_000)
            .unwrap();

        // A zero/bogus window behaves like one day everywhere: the one-hour-old
        // session is not eligible, so preview and deletion agree.
        let preview = storage.retention_preview(0, now).unwrap();
        assert_eq!(preview.sessions.len(), 1);
        assert_eq!(preview.sessions[0].label, "old");
        let deleted = storage.apply_retention(0, now).unwrap();
        assert_eq!(deleted, 1);
        let remaining = storage.sessions().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].label, "recent");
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
        storage
            .finish_session(id, SessionStatus::Completed, 2)
            .unwrap();
        assert_eq!(storage.delete_session(id).unwrap(), DeleteOutcome::Deleted);
        assert!(storage.session_samples(id).unwrap().is_empty());
        assert_eq!(storage.delete_session(id).unwrap(), DeleteOutcome::NotFound);
    }

    #[test]
    fn active_sessions_cannot_be_deleted() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("live", 1, 1000).unwrap();
        storage
            .insert_samples(id, &[sample("a", 1, Some(1.0))])
            .unwrap();
        assert_eq!(
            storage.delete_session(id).unwrap(),
            DeleteOutcome::ProtectedActive
        );
        assert_eq!(storage.sessions().unwrap()[0].status, SessionStatus::Active);
        assert_eq!(storage.session_samples(id).unwrap().len(), 1);
        storage
            .finish_session(id, SessionStatus::Completed, 2)
            .unwrap();
        assert_eq!(storage.delete_session(id).unwrap(), DeleteOutcome::Deleted);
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
        assert!(series.len() <= 100, "strict budget, got {}", series.len());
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
                .query_series(id, "missing.metric", 0, MAX_TIMESTAMP_MS, 100)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn timestamps_are_checked_before_reaching_sqlite() {
        assert_eq!(to_sql_timestamp(0).unwrap(), 0);
        assert_eq!(to_sql_timestamp(MAX_TIMESTAMP_MS).unwrap(), i64::MAX);
        assert!(matches!(
            to_sql_timestamp(u64::MAX),
            Err(StorageError::InvalidTimestamp(u64::MAX))
        ));
        assert!(matches!(
            from_sql_timestamp(-1),
            Err(StorageError::CorruptTimestamp(-1))
        ));
        assert_eq!(from_sql_timestamp(42).unwrap(), 42);

        let mut storage = Storage::in_memory().unwrap();
        assert!(storage.start_session("bad", u64::MAX, 1000).is_err());
        let id = storage.start_session("ok", 0, 1000).unwrap();
        storage
            .insert_samples(
                id,
                &[sample("m", 0, Some(1.0)), sample("m", 1000, Some(2.0))],
            )
            .unwrap();
        // Out-of-range upper bound is rejected instead of wrapping to -1.
        assert!(storage.query_series(id, "m", 0, u64::MAX, 100).is_err());
        // Inverted range is rejected.
        assert!(storage.query_series(id, "m", 1000, 500, 100).is_err());
        // Single-timestamp range and zero timestamp are valid.
        let single = storage.query_series(id, "m", 0, 0, 100).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].value, Some(1.0));
        let ordinary = storage
            .query_series(id, "m", 0, MAX_TIMESTAMP_MS, 100)
            .unwrap();
        assert_eq!(ordinary.len(), 2);
    }

    #[test]
    fn range_statistics_are_exact_and_bounded() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("stats", 0, 1000).unwrap();
        let rows: Vec<SampleRow> = (0..=100u64)
            .map(|index| {
                let value = if index == 50 {
                    None
                } else {
                    Some(index as f64)
                };
                sample("m", index * 100, value)
            })
            .collect();
        storage.insert_samples(id, &rows).unwrap();

        let range = storage.metric_summary_range(id, "m", 1_000, 2_000).unwrap();
        assert_eq!(range.samples, 11);
        assert_eq!(range.valid, 11);
        assert_eq!(range.min, Some(10.0));
        assert_eq!(range.max, Some(20.0));
        assert_eq!(range.average, Some(15.0));
        assert_eq!(range.first_ms, Some(1_000));
        assert_eq!(range.last_ms, Some(2_000));

        let with_missing = storage.metric_summary_range(id, "m", 4_900, 5_100).unwrap();
        assert_eq!(with_missing.samples, 3);
        assert_eq!(with_missing.valid, 2);
        assert_eq!(with_missing.missing, 1);

        let empty = storage
            .metric_summary_range(id, "m", 100_000, 200_000)
            .unwrap();
        assert_eq!(empty.samples, 0);
        assert_eq!(empty.min, None);
        assert_eq!(empty.average, None);
        assert!(storage.metric_summary_range(id, "m", 2_000, 1_000).is_err());
        assert!(storage.metric_summary_range(id, "m", 0, u64::MAX).is_err());
    }

    #[test]
    fn session_listing_is_bounded_searchable_and_stable() {
        let mut storage = Storage::in_memory().unwrap();
        for index in 0..25u64 {
            let label = if index % 5 == 0 {
                format!("special 100% {index}")
            } else {
                format!("session {index}")
            };
            let id = storage.start_session(&label, index * 1000, 1000).unwrap();
            storage
                .insert_samples(id, &[sample("m", index, Some(index as f64))])
                .unwrap();
            if index % 2 == 0 {
                storage
                    .finish_session(id, SessionStatus::Completed, index * 1000 + 1)
                    .unwrap();
            }
        }
        let first = storage
            .sessions_page(10, 0, &SessionFilter::default())
            .unwrap();
        assert_eq!(first.total, 25);
        assert_eq!(first.sessions.len(), 10);
        assert!(first.sessions[0].id > first.sessions[9].id, "newest first");
        let second = storage
            .sessions_page(10, 10, &SessionFilter::default())
            .unwrap();
        assert_eq!(second.sessions.len(), 10);
        assert!(
            first
                .sessions
                .iter()
                .all(|row| !second.sessions.iter().any(|other| other.id == row.id))
        );
        let last = storage
            .sessions_page(10, 20, &SessionFilter::default())
            .unwrap();
        assert_eq!(last.sessions.len(), 5);

        let search = storage
            .sessions_page(
                100,
                0,
                &SessionFilter {
                    search: Some("session 1".to_string()),
                    status: None,
                },
            )
            .unwrap();
        assert!(
            search.total > 0
                && search
                    .sessions
                    .iter()
                    .all(|row| row.label.contains("session 1"))
        );
        // A literal % is escaped rather than acting as a wildcard.
        let percent = storage
            .sessions_page(
                100,
                0,
                &SessionFilter {
                    search: Some("100%".to_string()),
                    status: None,
                },
            )
            .unwrap();
        assert_eq!(percent.total, 5);

        let completed = storage
            .sessions_page(
                100,
                0,
                &SessionFilter {
                    search: None,
                    status: Some(SessionStatus::Completed),
                },
            )
            .unwrap();
        assert_eq!(completed.total, 13);
        // Limits are clamped.
        assert_eq!(
            storage
                .sessions_page(0, 0, &SessionFilter::default())
                .unwrap()
                .sessions
                .len(),
            1
        );
        assert!(
            storage
                .sessions_page(10_000, 0, &SessionFilter::default())
                .unwrap()
                .sessions
                .len()
                <= 100
        );
    }

    #[test]
    fn retention_preview_excludes_active_and_recent_sessions() {
        let mut storage = Storage::in_memory().unwrap();
        let now = 1_000 * 86_400_000u64;
        let old = storage.start_session("old", 0, 1000).unwrap();
        storage
            .insert_samples(old, &[sample("m", 1, Some(1.0))])
            .unwrap();
        storage
            .finish_session(old, SessionStatus::Completed, 2)
            .unwrap();
        let active = storage.start_session("active", 0, 1000).unwrap();
        let recent = storage
            .start_session("recent", now - 86_400_000, 1000)
            .unwrap();
        storage
            .finish_session(recent, SessionStatus::Completed, now)
            .unwrap();

        let preview = storage.retention_preview(30, now).unwrap();
        assert_eq!(preview.sessions.len(), 1);
        assert_eq!(preview.sessions[0].id, old);
        assert_eq!(preview.total_samples, 1);

        let deleted = storage.delete_sessions(&[old, active, recent]).unwrap();
        assert_eq!(deleted, 2, "the active session is protected");
        assert_eq!(storage.sessions().unwrap().len(), 1);
        assert_eq!(storage.sessions().unwrap()[0].id, active);
    }

    #[test]
    fn duplicate_observations_are_idempotent_but_counted_separately() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("dup", 1, 1000).unwrap();
        let accepted = storage
            .insert_samples(
                id,
                &[
                    sample("m", 1, Some(1.0)),
                    sample("m", 1, Some(2.0)),
                    sample("m", 2, Some(3.0)),
                ],
            )
            .unwrap();
        assert_eq!(accepted, 3, "submitted observations");
        assert_eq!(storage.sample_count(id).unwrap(), 2, "distinct stored rows");
        let rows = storage.session_samples(id).unwrap();
        assert_eq!(rows[0].value, Some(2.0), "retry keeps the latest value");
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
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(storage.sessions().unwrap()[0].label, "old");
        assert_eq!(storage.session_samples(1).unwrap()[0].value, Some(2.5));
        // The redundant named index is gone; the primary-key index remains.
        let index: i64 = storage
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'samples_session_metric_time'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index, 0);
        let plan: Vec<String> = storage
            .connection
            .prepare(
                "EXPLAIN QUERY PLAN SELECT timestamp_ms, value FROM samples
                 WHERE session_id = 1 AND metric_id = 'm' AND timestamp_ms BETWEEN 0 AND 100
                 ORDER BY timestamp_ms",
            )
            .unwrap()
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|line| line.contains("sqlite_autoindex_samples_1")),
            "primary-key index should serve the query: {plan:?}"
        );
        assert!(
            !plan.iter().any(|line| line.contains("TEMP B-TREE")),
            "no temporary sort expected: {plan:?}"
        );
    }

    #[test]
    fn version_5_database_migrates_to_current_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v5.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            let session = storage.start_session("v5", 1_000, 1_000).unwrap();
            storage
                .insert_samples(session, &[sample("m", 1_000, Some(2.5))])
                .unwrap();
            // Simulate a 0.6.0 database: v5 schema and no investigation tables.
            storage
                .connection
                .execute_batch(
                    "DROP TRIGGER IF EXISTS samples_aggregate_insert;
                     DROP TRIGGER IF EXISTS samples_aggregate_update;
                     DROP TABLE incident_events;
                     DROP TABLE incident_diagnoses;
                     DROP TABLE incidents;
                     DROP TABLE metric_aggregates;
                     PRAGMA user_version = 5;",
                )
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(storage.sessions().unwrap()[0].label, "v5");
        assert_eq!(storage.session_samples(1).unwrap()[0].value, Some(2.5));
        assert!(storage.integrity_check().is_ok());
        for table in [
            "incidents",
            "incident_events",
            "incident_diagnoses",
            "metric_aggregates",
        ] {
            let count: i64 = storage
                .connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing migrated table {table}");
        }
    }

    #[test]
    fn hardware_snapshots_persist_validate_and_delete() {
        use crate::snapshot::HardwareSnapshot;

        let mut storage = Storage::in_memory().unwrap();
        let first = HardwareSnapshot {
            name: "first".to_string(),
            kernel: Some("7.0.0".to_string()),
            created_at_ms: 100,
            ..HardwareSnapshot::default()
        };
        let second = HardwareSnapshot {
            name: "second".to_string(),
            created_at_ms: 200,
            ..HardwareSnapshot::default()
        };
        let first_id = storage.save_snapshot(&first).unwrap();
        let second_id = storage.save_snapshot(&second).unwrap();
        let list = storage.snapshots().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, second_id, "newest first");
        assert_eq!(storage.load_snapshot(first_id).unwrap(), first);

        assert_eq!(
            storage
                .rename_snapshot(first_id, "renamed", "note")
                .unwrap(),
            1
        );
        let renamed = storage.load_snapshot(first_id).unwrap();
        assert_eq!(renamed.name, "renamed");
        assert_eq!(renamed.description, "note");

        assert_eq!(storage.delete_snapshot(second_id).unwrap(), 1);
        assert_eq!(storage.delete_snapshot(second_id).unwrap(), 0);
        assert_eq!(storage.snapshots().unwrap().len(), 1);

        // Corrupt stored payloads are reported, not returned as empty data.
        storage
            .connection
            .execute(
                "UPDATE hardware_snapshots SET payload = 'not json' WHERE id = ?1",
                [first_id],
            )
            .unwrap();
        assert!(matches!(
            storage.load_snapshot(first_id),
            Err(StorageError::InvalidSnapshot(_))
        ));

        // Invalid snapshots are rejected before storage.
        let invalid = HardwareSnapshot {
            format: "wrong".to_string(),
            ..HardwareSnapshot::default()
        };
        assert!(matches!(
            storage.save_snapshot(&invalid),
            Err(StorageError::InvalidSnapshot(_))
        ));
    }

    #[test]
    fn recording_metadata_is_stored_renamed_and_validated() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage
            .start_session_with_metadata("Named recording", "first description", 1, 1000)
            .unwrap();
        let row = &storage.sessions().unwrap()[0];
        assert_eq!(row.label, "Named recording");
        assert_eq!(row.description, "first description");
        assert_eq!(storage.rename_session(id, "Renamed", "updated").unwrap(), 1);
        let page = storage
            .sessions_page(10, 0, &SessionFilter::default())
            .unwrap();
        assert_eq!(page.sessions[0].label, "Renamed");
        assert_eq!(page.sessions[0].description, "updated");
        assert!(matches!(
            storage.rename_session(id, "  ", ""),
            Err(StorageError::InvalidMetadata(_))
        ));
        assert!(matches!(
            storage.start_session_with_metadata("", "", 1, 1000),
            Err(StorageError::InvalidMetadata(_))
        ));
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
    fn benchmark_telemetry_link_round_trips() {
        let mut storage = Storage::in_memory().unwrap();
        let session = storage.start_session("bench", 1_000, 1_000).unwrap();
        let benchmark = storage
            .save_benchmark(1_500, "cpu_integer", "{}", "{}")
            .unwrap();
        let link = BenchmarkTelemetryLink {
            session_id: session,
            start_ms: 1_000,
            end_ms: 2_000,
            warmup_end_ms: Some(1_200),
        };
        storage.save_benchmark_telemetry(benchmark, &link).unwrap();
        assert_eq!(storage.benchmark_telemetry(benchmark).unwrap(), Some(link));
        let invalid = BenchmarkTelemetryLink {
            session_id: session,
            start_ms: 2_000,
            end_ms: 1_000,
            warmup_end_ms: None,
        };
        assert!(matches!(
            storage.save_benchmark_telemetry(benchmark, &invalid),
            Err(StorageError::InvalidRange { .. })
        ));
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
    fn incident_and_timeline_round_trip() {
        let storage = Storage::in_memory().unwrap();
        let event = IncidentEvent::new(
            1_000,
            EventCategory::Thermal,
            IncidentSeverity::Warning,
            "investigation.event.thermal",
            Provenance::live("test"),
        )
        .with_component("cpu0")
        .with_sensor("coretemp:Package")
        .with_duration(500)
        .with_evidence(crate::incident::Evidence::new(
            crate::incident::EvidenceClass::MeasuredObservation,
            1_000,
            "test",
            "package temperature 82 C",
        ));
        let diagnosis = Diagnosis::new(
            "investigation.diagnosis.thermal",
            crate::incident::EvidenceClass::PlausibleHypothesis,
            IncidentSeverity::Warning,
        );
        let incident = Incident {
            id: "incident:test".to_string(),
            started_at_ms: 1_000,
            updated_at_ms: 2_000,
            ended_at_ms: None,
            severity: IncidentSeverity::Warning,
            status: ResolutionStatus::Open,
            title_key: "investigation.event.thermal".to_string(),
            summary: "thermal event".to_string(),
            components: vec!["cpu0".to_string()],
            session_id: None,
            events: vec![event],
            diagnoses: vec![diagnosis],
        };
        storage.save_incident(&incident).unwrap();
        assert_eq!(storage.incident_count().unwrap(), 1);
        assert_eq!(
            storage.load_incident("incident:test").unwrap(),
            Some(incident)
        );
        let page = storage.incidents_page(10, 0, None, None).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].event_count, 1);
        assert_eq!(page[0].components, vec!["cpu0".to_string()]);

        let timeline = storage
            .timeline_events(
                &TimelineFilter {
                    component: Some("CPU".to_string()),
                    source: Some("test".to_string()),
                    ..TimelineFilter::default()
                },
                10,
            )
            .unwrap();
        assert_eq!(timeline.len(), 1);
        assert_eq!(timeline[0].incident_external_id, "incident:test");
        assert_eq!(timeline[0].event.component.as_deref(), Some("cpu0"));
        assert_eq!(timeline[0].event.evidence.len(), 1);

        assert_eq!(
            storage
                .update_incident_status("incident:test", ResolutionStatus::Resolved, 3_000)
                .unwrap(),
            1
        );
        assert_eq!(
            storage
                .update_incident_status("missing", ResolutionStatus::Resolved, 3_000)
                .unwrap(),
            0
        );
        let loaded = storage
            .load_incident("incident:test")
            .unwrap()
            .expect("incident");
        assert_eq!(loaded.status, ResolutionStatus::Resolved);
    }

    #[test]
    fn health_profiles_persist_validate_and_delete() {
        let mut storage = Storage::in_memory().unwrap();
        let profile = HealthProfile::new(
            1_000,
            None,
            "0.8.0",
            vec![
                crate::health::ComponentHealth::new(
                    "cpu",
                    crate::health::ComponentKind::Cpu,
                    "CPU",
                )
                .with_state(crate::health::HealthState::Attention),
            ],
        );
        let id = storage.save_health_profile(&profile).unwrap();
        let list = storage.health_profiles(10).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].external_id, profile.id);
        assert_eq!(list[0].overall_state, crate::health::HealthState::Attention);
        assert_eq!(storage.load_health_profile(id).unwrap(), profile);
        assert_eq!(storage.delete_health_profile(id).unwrap(), 1);
        assert!(storage.health_profiles(10).unwrap().is_empty());
    }

    #[test]
    fn aggregates_preserve_peaks_gaps_and_resolution() {
        let mut storage = Storage::in_memory().unwrap();
        let id = storage.start_session("aggregate", 0, 1_000).unwrap();
        storage
            .insert_samples(
                id,
                &[
                    sample("m", 0, Some(1.0)),
                    sample("m", 1_000, Some(2.0)),
                    sample("m", 2_000, None),
                    sample("m", 59_000, Some(4.0)),
                    sample("m", 60_000, Some(10.0)),
                    sample("m", 61_000, None),
                    sample("m", 120_000, Some(5.0)),
                ],
            )
            .unwrap();
        assert_eq!(storage.rebuild_aggregates(id, 60_000).unwrap(), 3);
        assert_eq!(storage.aggregate_resolutions(id).unwrap(), vec![60_000]);
        // Rebuilding is idempotent and never changes the raw samples.
        assert_eq!(storage.rebuild_aggregates(id, 60_000).unwrap(), 3);
        assert_eq!(storage.session_samples(id).unwrap().len(), 7);

        let buckets = storage
            .query_aggregates(id, "m", 60_000, 0, 120_000, 10)
            .unwrap();
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0].bucket_start_ms, 0);
        assert_eq!(buckets[0].samples, 3);
        assert_eq!(buckets[0].missing, 1);
        assert_eq!(buckets[0].min, Some(1.0));
        assert_eq!(buckets[0].max, Some(4.0));
        assert!((buckets[0].mean.unwrap() - 7.0 / 3.0).abs() < 1e-9);
        assert_eq!(buckets[0].p95, Some(4.0));
        assert_eq!(buckets[1].samples, 1);
        assert_eq!(buckets[1].missing, 1);
        assert_eq!(buckets[1].mean, Some(10.0));
        assert_eq!(buckets[2].mean, Some(5.0));
        assert!(storage.integrity_check().is_ok());
    }

    #[test]
    fn corrupt_database_is_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.sqlite3");
        std::fs::write(&path, b"this is definitely not a sqlite database").unwrap();
        assert!(Storage::open(&path).is_err());
    }

    #[test]
    fn disk_full_is_reported_and_the_batch_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("full.sqlite3");
        let mut storage = Storage::open(&path).unwrap();
        let id = storage.start_session("full", 0, 1_000).unwrap();
        // Cap the database at its current size so growth fails exactly like a
        // full filesystem, without touching the host's storage.
        let pages: i64 = storage
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap();
        storage
            .connection
            .pragma_update(None, "max_page_count", pages)
            .unwrap();
        let rows: Vec<SampleRow> = (0..50_000u64)
            .map(|index| sample("m", index, Some(index as f64)))
            .collect();
        let error = storage.insert_samples(id, &rows).unwrap_err();
        assert!(
            matches!(error, StorageError::Sqlite(_)),
            "disk-full must surface as a database error: {error}"
        );
        // The whole batch is rolled back: no partial telemetry is kept.
        assert_eq!(storage.sample_count(id).unwrap(), 0);
        // The connection remains usable after the failed write.
        storage
            .connection
            .pragma_update(None, "max_page_count", 1_073_741_823)
            .unwrap();
        storage
            .insert_samples(id, &[sample("m", 1, Some(1.0))])
            .unwrap();
        assert_eq!(storage.sample_count(id).unwrap(), 1);
    }

    #[test]
    fn configuration_snapshots_persist_deduplicate_and_diff() {
        use crate::configuration::{ChangeCategory, ConfigurationSnapshot};
        use crate::model::snapshot::{Inventory, Snapshot};

        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("config.sqlite3")).unwrap();
        let first =
            ConfigurationSnapshot::from_inventory(&Inventory::default(), &Snapshot::default());
        let first_id = storage.save_configuration_snapshot(&first).unwrap();
        // The identical document is deduplicated by its canonical digest.
        assert_eq!(
            storage.save_configuration_snapshot(&first).unwrap(),
            first_id
        );

        let mut inventory = Inventory::default();
        inventory.os.name = Some("OtherOS".into());
        let changed = Snapshot {
            sampled_at_ms: 2_000,
            ..Default::default()
        };
        let second = ConfigurationSnapshot::from_inventory(&inventory, &changed);
        let second_id = storage.save_configuration_snapshot(&second).unwrap();
        assert_ne!(first_id, second_id);
        assert_eq!(storage.configuration_snapshots(10).unwrap().len(), 2);
        assert_eq!(
            storage.latest_configuration_snapshot().unwrap().unwrap().id,
            second_id
        );

        let diff = storage
            .configuration_diff(first_id, second_id)
            .unwrap()
            .unwrap();
        assert!(
            diff.changes
                .iter()
                .any(|change| change.category == ChangeCategory::OperatingSystemEnvironment)
        );
        assert_eq!(
            storage.load_configuration_snapshot(first_id).unwrap(),
            Some(first)
        );
        assert!(
            storage
                .configuration_diff(first_id, 9_999)
                .unwrap()
                .is_none()
        );

        assert_eq!(storage.prune_configuration_snapshots(1).unwrap(), 1);
        let remaining = storage.configuration_snapshots(10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second_id);
    }

    #[test]
    fn version_11_database_migrates_configuration_schema_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v11.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            let id = storage.start_session("kept", 1_000, 1_000).unwrap();
            storage
                .insert_samples(id, &[sample("m", 1, Some(1.0))])
                .unwrap();
            storage
                .finish_session(id, SessionStatus::Completed, 2_000)
                .unwrap();
            // Represent the previous released schema exactly.
            storage
                .connection
                .execute_batch("DROP TABLE configuration_snapshots; PRAGMA user_version = 11;")
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].sample_count, 1);
        assert!(storage.configuration_snapshots(10).unwrap().is_empty());
    }

    #[test]
    fn corrupt_configuration_payload_is_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("corrupt.sqlite3")).unwrap();
        storage
            .connection
            .execute(
                "INSERT INTO configuration_snapshots (
                     observed_at_ms, app_version, format_version, digest,
                     component_count, payload_json
                 ) VALUES (1, 'test', 1, 'digest', 1, '{not json')",
                [],
            )
            .unwrap();
        let id = storage.configuration_snapshots(1).unwrap()[0].id;
        assert!(matches!(
            storage.load_configuration_snapshot(id),
            Err(StorageError::InvalidSnapshot(_))
        ));
    }

    #[test]
    fn behavioral_profiles_persist_by_revision_and_prune() {
        use crate::profile::{
            BehavioralProfile, PowerContext, ProfileKey, ProfileLifecycle, ProfileObservation,
            WorkloadContext,
        };

        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("profiles.sqlite3")).unwrap();
        let key = ProfileKey::new(
            "cpu:package:0",
            "cpu.usage.total",
            "percent",
            WorkloadContext::CpuHeavy,
            PowerContext::Ac,
        );
        let values = |offset: f64| -> Vec<ProfileObservation> {
            (0..40)
                .map(|index| {
                    ProfileObservation::new(index * 1_000, Some(10.0 + offset + (index % 5) as f64))
                })
                .collect()
        };
        let first = BehavioralProfile::build(key.clone(), &values(0.0), None);
        assert_eq!(first.lifecycle, ProfileLifecycle::Established);
        let first_id = storage.save_behavioral_profile(&first).unwrap();
        // Identical documents are deduplicated.
        assert_eq!(storage.save_behavioral_profile(&first).unwrap(), first_id);

        let second = BehavioralProfile::build(key.clone(), &values(60.0), Some(&first));
        assert_eq!(second.revision, 2);
        let second_id = storage.save_behavioral_profile(&second).unwrap();
        assert_ne!(first_id, second_id);
        // A different document cannot claim the same key+revision.
        let conflicting = BehavioralProfile::build(key.clone(), &values(70.0), Some(&first));
        assert_eq!(conflicting.revision, second.revision);
        assert!(storage.save_behavioral_profile(&conflicting).is_err());

        let revisions = storage.behavioral_profile_revisions(&key, 10).unwrap();
        assert_eq!(revisions.len(), 2);
        assert_eq!(revisions[0].id, second_id);
        assert_eq!(revisions[0].revision, 2);
        assert_eq!(
            storage.latest_behavioral_profile(&key).unwrap().unwrap().id,
            second_id
        );
        assert_eq!(storage.behavioral_profiles(10).unwrap().len(), 2);
        assert_eq!(
            storage.behavioral_profile_keys(10).unwrap(),
            vec![key.clone()]
        );
        assert_eq!(
            storage.load_behavioral_profile(first_id).unwrap(),
            Some(first.clone())
        );
        let comparison = storage
            .compare_behavioral_profiles(first_id, second_id)
            .unwrap()
            .unwrap();
        assert!(comparison.compatible);
        assert!(comparison.median_delta.unwrap() > 0.0);

        assert_eq!(storage.prune_behavioral_profile_revisions(1).unwrap(), 1);
        let remaining = storage.behavioral_profile_revisions(&key, 10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second_id);
        assert!(storage.load_behavioral_profile(first_id).unwrap().is_none());
    }

    #[test]
    fn version_12_database_migrates_profile_schema_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v12.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            let id = storage.start_session("kept", 1_000, 1_000).unwrap();
            storage
                .insert_samples(id, &[sample("m", 1, Some(1.0))])
                .unwrap();
            storage
                .finish_session(id, SessionStatus::Completed, 2_000)
                .unwrap();
            storage
                .connection
                .execute_batch("DROP TABLE behavioral_profiles; PRAGMA user_version = 12;")
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].sample_count, 1);
        assert!(storage.behavioral_profiles(10).unwrap().is_empty());
    }

    #[test]
    fn corrupt_behavioral_profile_payload_is_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("corrupt-profile.sqlite3")).unwrap();
        storage
            .connection
            .execute(
                "INSERT INTO behavioral_profiles (
                     component_id, metric_id, unit, workload, power, revision,
                     created_at_ms, lifecycle, confidence, valid_samples, median,
                     mad, digest, payload_json
                 ) VALUES ('c', 'm', 'u', 'idle', 'ac', 1, 1, 'initial', 'low', 1,
                           1.0, 0.0, 'digest', '{not json')",
                [],
            )
            .unwrap();
        let id = storage.behavioral_profiles(1).unwrap()[0].id;
        assert!(matches!(
            storage.load_behavioral_profile(id),
            Err(StorageError::InvalidProfile(_))
        ));
    }

    #[test]
    fn energy_observations_persist_deduplicate_and_prune() {
        use crate::model::snapshot::PowerDomainSample;

        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("energy.sqlite3")).unwrap();
        let domains = [PowerDomainSample {
            id: "intel-rapl:0".into(),
            name: "package-0".into(),
            availability: crate::model::availability::Availability::Available,
            energy_joules_total: Some(100.0),
            average_power_w: Some(10.0),
            max_energy_range_j: Some(1_000.0),
        }];
        let measurements = crate::energy::cpu_power_measurements(&domains, 5_000);
        assert_eq!(measurements.len(), 2);
        assert_eq!(storage.save_energy_measurements(&measurements).unwrap(), 2);
        // Identical documents are deduplicated.
        assert_eq!(storage.save_energy_measurements(&measurements).unwrap(), 0);
        let rows = storage.energy_observations(None, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.at_ms == 5_000));
        let loaded = storage
            .load_energy_measurement(rows[0].id)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.at_ms, 5_000);
        assert!(loaded.has_value());
        assert_eq!(storage.prune_energy_observations(1).unwrap(), 1);
        assert_eq!(storage.energy_observations(None, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_recording_stores_selected_energy_measurements_sparsely() {
        use crate::energy::DomainKind;
        use crate::model::snapshot::{BatterySample, PowerDomainSample};

        let dir = tempfile::tempdir().unwrap();
        let snapshot = |at_ms: u64| Snapshot {
            sampled_at_ms: at_ms,
            power_domains: vec![PowerDomainSample {
                id: "intel-rapl:0".into(),
                name: "package-0".into(),
                availability: crate::model::availability::Availability::Available,
                average_power_w: Some(10.0),
                ..Default::default()
            }],
            batteries: vec![BatterySample {
                name: "BAT0".into(),
                status: "Discharging".into(),
                power_w: Some(8.0),
                energy_now_wh: Some(30.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        let record = |name: &str, selection: MetricSelection| {
            let path = dir.path().join(name);
            let session = RecordingSession::start_with_selection(
                &path,
                "energy",
                1_000,
                Duration::from_millis(500),
                selection,
            )
            .unwrap();
            let feed = session.feed();
            for second in [0, 1, 59, 60] {
                feed.submit_snapshot(&snapshot(1_000_000 + second * 1_000));
            }
            // A clock set back must not stop the measurements.
            feed.submit_snapshot(&snapshot(1_000));
            let status = session.stop();
            assert_eq!(status.state, RecordingState::Completed, "{status:?}");
            assert_eq!(status.batches_dropped, 0);
            Storage::open_read_only(&path).unwrap()
        };

        let storage = record("all.sqlite3", MetricSelection::all());
        let batteries = storage
            .energy_observations(Some(DomainKind::Battery), 100)
            .unwrap();
        // Power and remaining energy at 0 s, 60 s and after the clock change.
        assert_eq!(batteries.len(), 6);
        assert!(batteries.iter().all(|row| row.domain == "battery:BAT0"));
        assert_eq!(storage.energy_observations(None, 100).unwrap().len(), 9);

        let storage = record(
            "selected.sqlite3",
            MetricSelection::from_metrics(["powercap.intel-rapl:0.power".to_string()]),
        );
        let rows = storage.energy_observations(None, 100).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row.domain == "cpu_package"));
    }

    #[test]
    fn energy_history_is_bounded_per_domain_and_follows_retention() {
        use crate::energy::{Measurement, MeasurementDomain, MeasurementProvenance};

        let mut storage = Storage::in_memory().unwrap();
        let day = 86_400_000u64;
        let at = |domain: MeasurementDomain, at_ms: u64| {
            let provenance = MeasurementProvenance::new("test", "test", None);
            Measurement::power(domain, Some(1.0), at_ms, provenance)
        };
        let mut measurements = vec![at(MeasurementDomain::battery("BAT0"), day)];
        for index in 0..10 {
            measurements.push(at(MeasurementDomain::cpu_package(), 5 * day + index));
        }
        storage.save_energy_measurements(&measurements).unwrap();
        assert_eq!(storage.prune_energy_observations(4).unwrap(), 6);
        let rows = storage.energy_observations(None, 100).unwrap();
        assert_eq!(rows.len(), 5, "the quiet battery domain is kept");
        assert_eq!(rows[0].at_ms, 5 * day + 9);

        storage.apply_retention(2, 6 * day).unwrap();
        assert_eq!(storage.energy_observations(None, 100).unwrap().len(), 4);
    }

    #[test]
    fn version_13_database_migrates_energy_schema_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v13.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            let id = storage.start_session("kept", 1_000, 1_000).unwrap();
            storage
                .insert_samples(id, &[sample("m", 1, Some(1.0))])
                .unwrap();
            storage
                .finish_session(id, SessionStatus::Completed, 2_000)
                .unwrap();
            storage
                .connection
                .execute_batch("DROP TABLE energy_observations; PRAGMA user_version = 13;")
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].sample_count, 1);
        assert!(storage.energy_observations(None, 10).unwrap().is_empty());
    }

    #[test]
    fn corrupt_energy_payload_is_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("corrupt-energy.sqlite3")).unwrap();
        storage
            .connection
            .execute(
                "INSERT INTO energy_observations (
                     at_ms, domain_kind, measurement_kind, quality, source,
                     interface, digest, payload_json
                 ) VALUES (1, 'cpu_package', 'instantaneous_power', 'invalid',
                           'test', 'test', 'digest', '{not json')",
                [],
            )
            .unwrap();
        let id = storage.energy_observations(None, 1).unwrap()[0].id;
        assert!(matches!(
            storage.load_energy_measurement(id),
            Err(StorageError::InvalidEnergy(_))
        ));
    }

    #[test]
    fn campaigns_persist_and_invalid_payloads_are_rejected() {
        use crate::campaign::{
            ActualConfiguration, CampaignPlan, CampaignStep, CampaignStepStatus, Conditions,
            FORMAT_VERSION, IntendedConfiguration, StepSource,
        };
        let mut storage = Storage::in_memory().unwrap();
        let plan = CampaignPlan {
            format_version: FORMAT_VERSION,
            campaign_id: "cmp_test".into(),
            name: "campaign".into(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            description: String::new(),
            steps: vec![CampaignStep {
                step_id: "step-1".into(),
                source: StepSource::Local,
                host_id: None,
                request_id: None,
                status: CampaignStepStatus::Completed,
                intended: IntendedConfiguration {
                    workload: "cpu_integer".into(),
                    workload_version: 1,
                    duration_ms: 1_000,
                    threads: 1,
                    warm_up: false,
                    repeats: 1,
                },
                actual: ActualConfiguration::default(),
                conditions: Conditions::default(),
                provenance: "test".into(),
                status_history: Vec::new(),
            }],
        };
        storage.save_campaign(&plan).unwrap();
        assert_eq!(storage.load_campaign("cmp_test").unwrap(), Some(plan));
        assert_eq!(storage.campaigns(10).unwrap().len(), 1);
        assert!(storage.delete_campaign("cmp_test").unwrap());
        assert_eq!(storage.load_campaign("cmp_test").unwrap(), None);

        // A corrupted payload is reported, never silently accepted.
        storage
            .connection
            .execute(
                "INSERT INTO campaigns (campaign_id, name, created_at_ms, updated_at_ms, step_count, payload_json)
                 VALUES ('bad', 'bad', 1, 1, 0, '{not json')",
                [],
            )
            .unwrap();
        assert!(storage.campaigns(10).is_err());
    }

    #[test]
    fn saving_a_configuration_snapshot_removes_the_oldest_over_the_limit() {
        let storage = Storage::in_memory().unwrap();
        storage
            .connection
            .execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
                 INSERT INTO configuration_snapshots (
                     observed_at_ms, app_version, format_version, digest,
                     component_count, payload_json)
                 SELECT i, 'test', 1, printf('%064d', i), 0, '{}' FROM n",
                [MAX_CONFIGURATION_SNAPSHOTS],
            )
            .unwrap();
        let mut snapshot = crate::configuration::ConfigurationSnapshot::from_inventory(
            &crate::model::snapshot::Inventory::default(),
            &crate::model::snapshot::Snapshot::default(),
        );
        snapshot.observed_at_ms = 1_000_000;
        let id = storage.save_configuration_snapshot(&snapshot).unwrap();
        assert!(storage.load_configuration_snapshot(id).unwrap().is_some());
        let (count, oldest): (u32, u64) = storage
            .connection
            .query_row(
                "SELECT COUNT(*), MIN(observed_at_ms) FROM configuration_snapshots",
                [],
                |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)),
            )
            .unwrap();
        assert_eq!((count, oldest), (MAX_CONFIGURATION_SNAPSHOTS, 2));
    }

    #[test]
    fn hypotheses_are_limited_per_incident() {
        use crate::hypothesis::{FORMAT_VERSION, Hypothesis, HypothesisStatus};
        let mut storage = Storage::in_memory().unwrap();
        let mut hypothesis = Hypothesis {
            format_version: FORMAT_VERSION,
            id: String::new(),
            incident_id: "inc_1".into(),
            title: "title".into(),
            statement: "statement".into(),
            status: HypothesisStatus::Open,
            author: "analyst".into(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            links: Vec::new(),
            notes: String::new(),
        };
        for index in 0..crate::hypothesis::MAX_HYPOTHESES_PER_INCIDENT {
            hypothesis.id = format!("hyp_{index}");
            storage.save_hypothesis(&hypothesis).unwrap();
        }
        // An existing hypothesis can still be updated, a new one is refused.
        storage.save_hypothesis(&hypothesis).unwrap();
        hypothesis.id = "hyp_extra".into();
        assert!(storage.save_hypothesis(&hypothesis).is_err());
        hypothesis.incident_id = "inc_2".into();
        storage.save_hypothesis(&hypothesis).unwrap();
    }

    #[test]
    fn hypotheses_persist_and_corrupt_payloads_are_rejected() {
        use crate::hypothesis::{
            EvidenceKind, EvidenceLink, FORMAT_VERSION, Hypothesis, HypothesisStatus, Relationship,
        };
        let mut storage = Storage::in_memory().unwrap();
        let hypothesis = Hypothesis {
            format_version: FORMAT_VERSION,
            id: "hyp_1".into(),
            incident_id: "inc_1".into(),
            title: "Firmware context".into(),
            statement: "Temporal proximity does not establish causation.".into(),
            status: HypothesisStatus::Open,
            author: "analyst".into(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            links: vec![EvidenceLink {
                kind: EvidenceKind::FirmwareObservation,
                reference: "1".into(),
                relationship: Relationship::Contextual,
                at_ms: Some(1_000),
                label: "platform".into(),
                note: "context".into(),
            }],
            notes: String::new(),
        };
        storage.save_hypothesis(&hypothesis).unwrap();
        assert_eq!(
            storage.load_hypothesis("hyp_1").unwrap(),
            Some(hypothesis.clone())
        );
        assert_eq!(
            storage.hypotheses(Some("inc_1"), 10).unwrap(),
            vec![hypothesis]
        );
        storage
            .connection
            .execute(
                "INSERT INTO hypotheses (id, incident_id, title, status, created_at_ms, updated_at_ms, link_count, payload_json)
                 VALUES ('bad', 'inc', 'bad', 'open', 1, 1, 0, '{not json')",
                [],
            )
            .unwrap();
        assert!(storage.hypotheses(None, 10).is_err());
        assert!(storage.delete_hypothesis("hyp_1").unwrap());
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

    #[test]
    fn version_eight_database_migrates_to_firmware_schema_without_data_loss() {
        use crate::firmware::FirmwareObservation;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v8.sqlite3");
        {
            let mut storage = Storage::open(&path).unwrap();
            storage.start_session("kept", 1_000, 1_000).unwrap();
            storage
                .connection
                .execute_batch(
                    "DROP TABLE firmware_observations;
                     DROP TABLE firmware_revisions;
                     DROP TABLE firmware_imports;
                     PRAGMA user_version = 8;",
                )
                .unwrap();
        }
        let mut storage = Storage::open(&path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(storage.sessions().unwrap().len(), 1);
        let observation = FirmwareObservation {
            id: 0,
            platform_identity: "acme|board".into(),
            source: crate::firmware::ObservationSource::LocalPhysical,
            source_id: "test".into(),
            collected_at_ms: 2_000,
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
        };
        assert!(storage.record_firmware_observation(&observation).unwrap());
    }

    #[test]
    fn firmware_observations_revisions_imports_and_discrepancies_persist() {
        use crate::exchange::observe::{PlatformExportOptions, platform_observation};
        use crate::exchange::validate_bytes;
        use crate::firmware::{FirmwareObservation, ImportOutcome, ObservationSource};
        use crate::model::snapshot::Inventory;

        let mut storage = Storage::in_memory().unwrap();
        let mut observation = FirmwareObservation {
            id: 0,
            platform_identity: "acme|board".into(),
            source: ObservationSource::LocalPhysical,
            source_id: "local".into(),
            collected_at_ms: 1_000,
            firmware_vendor: Some("Acme".into()),
            firmware_version: Some("1.0".into()),
            firmware_revision: Some("R1".into()),
            firmware_date: Some("2026-01-01".into()),
            system_manufacturer: Some("Acme".into()),
            system_product: Some("Board".into()),
            board_manufacturer: Some("Acme".into()),
            board_product: Some("B1".into()),
            board_version: Some("1".into()),
            architecture: Some("x86_64".into()),
            document_sha256: None,
        };
        assert!(storage.record_firmware_observation(&observation).unwrap());
        // Exact duplicate is ignored.
        assert!(!storage.record_firmware_observation(&observation).unwrap());
        observation.collected_at_ms = 5_000;
        observation.firmware_version = Some("2.0".into());
        assert!(storage.record_firmware_observation(&observation).unwrap());
        let revisions = storage.firmware_revisions(Some("acme|board")).unwrap();
        assert_eq!(revisions.len(), 2);
        let newest = &revisions[0];
        assert_eq!(newest.revision_label, "2.0");
        assert_eq!(newest.previous_revision.as_deref(), Some("1.0"));
        assert_eq!(newest.transition_uncertain_start_ms, Some(1_000));
        assert_eq!(newest.transition_uncertain_end_ms, Some(5_000));

        let mut inventory = Inventory::default();
        inventory.dmi.system_vendor = Some("Acme".into());
        inventory.dmi.system_model = Some("Board".into());
        inventory.dmi.board_vendor = Some("Acme".into());
        inventory.dmi.board_name = Some("B1".into());
        inventory.dmi.bios_vendor = Some("Acme".into());
        inventory.dmi.bios_version = Some("3.0".into());
        inventory.dmi.bios_date = Some("2026-02-02".into());
        inventory.collected_at_ms = 9_000;
        let document =
            platform_observation(&inventory, None, &PlatformExportOptions::default()).unwrap();
        let outcome = validate_bytes(&serde_json::to_vec(&document).unwrap());
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let document = outcome.document.unwrap();
        let first = storage
            .import_firmware_document(&document, "observation.json", 10_000)
            .unwrap();
        assert!(matches!(first, ImportOutcome::Imported(_)));
        let second = storage
            .import_firmware_document(&document, "observation.json", 11_000)
            .unwrap();
        assert!(matches!(second, ImportOutcome::Duplicate(_)));
        assert_eq!(storage.firmware_imports(10).unwrap().len(), 1);
        let platforms = storage.firmware_platforms().unwrap();
        assert!(
            platforms
                .iter()
                .any(|platform| platform == "acme|board|acme|b1")
        );

        let matrix = storage
            .firmware_discrepancies("acme|board|acme|b1")
            .unwrap();
        let version = matrix
            .iter()
            .find(|row| row.field == "firmware.version")
            .unwrap();
        assert_eq!(
            version.class,
            crate::firmware::DiscrepancyClass::MissingLocal
        );
        assert!(
            storage
                .firmware_import_payload(1)
                .unwrap()
                .unwrap()
                .contains("identity")
        );
    }
}
