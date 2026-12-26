//! Multi-host telemetry storage for the collector.
//!
//! This is a separate SQLite database from the desktop application's local
//! history. Standalone monitoring keeps writing to its own database; the
//! collector owns `fleet.db` and never deletes desktop recordings. Every query
//! is scoped by host so one host's data cannot leak into another's view.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use super::protocol::{
    AgentStatus, ContainerObservation, HostInventory, HostRegistration, ServiceCheckObservation,
    ServiceObservation, TelemetryBatch, now_ms,
};

/// Schema version for `fleet.db`.
pub const SCHEMA_VERSION: u32 = 4;
/// Maximum hosts in a single listing page.
pub const MAX_HOSTS: u32 = 10_000;
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// Maximum samples returned by one query.
pub const MAX_QUERY_SAMPLES: u32 = 100_000;

#[derive(Debug, thiserror::Error)]
pub enum FleetStorageError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("unsupported database schema version {found} (this build supports {supported})")]
    SchemaVersion { found: u32, supported: u32 },
    #[error("database schema is from a newer HardwareScope release ({0})")]
    NewerSchema(u32),
    #[error("invalid stored data: {0}")]
    InvalidData(String),
    #[error("host {0} was not found")]
    HostNotFound(String),
}

impl FleetStorageError {
    /// True when the data itself was refused, so a retry cannot succeed.
    pub fn is_constraint_violation(&self) -> bool {
        matches!(
            self,
            Self::Database(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
        )
    }
}

/// Lifecycle state of a monitored host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostStatus {
    Registered,
    Active,
    Disabled,
    Revoked,
}

impl HostStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Active => "active",
            Self::Disabled => "disabled",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "registered" => Some(Self::Registered),
            "active" => Some(Self::Active),
            "disabled" => Some(Self::Disabled),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// Computed availability of an agent as seen by the collector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAvailability {
    Online,
    Delayed,
    TemporarilyDisconnected,
    Unreachable,
    Unknown,
    Disabled,
    Revoked,
}

impl AgentAvailability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Delayed => "delayed",
            Self::TemporarilyDisconnected => "temporarily_disconnected",
            Self::Unreachable => "unreachable",
            Self::Unknown => "unknown",
            Self::Disabled => "disabled",
            Self::Revoked => "revoked",
        }
    }
}

/// One registered host with liveness metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct HostRow {
    pub host_id: String,
    pub display_name: String,
    pub description: String,
    pub group: String,
    pub environment: String,
    pub role: String,
    pub tags: Vec<String>,
    pub os: String,
    pub kernel: String,
    pub architecture: String,
    pub agent_version: String,
    pub capabilities: Vec<String>,
    pub key_generation: u32,
    pub status: HostStatus,
    pub enrolled_at_ms: u64,
    pub last_seen_ms: Option<u64>,
    pub last_telemetry_ms: Option<u64>,
    pub last_boot_id: Option<String>,
    pub last_instance_id: Option<String>,
    pub expected_interval_ms: u64,
    pub identity_conflict: bool,
}

/// One host summary for the fleet dashboard.
#[derive(Debug, Clone, PartialEq)]
pub struct HostSummary {
    pub host: HostRow,
    pub availability: AgentAvailability,
    pub samples: u64,
    pub events: u64,
    pub open_alerts: u64,
    pub containers: u64,
    pub failed_services: u64,
}

/// Availability of an already-loaded host row.
///
/// "Unreachable" means no recent authenticated contact, never a power state.
fn availability_from(
    host: &HostRow,
    now: u64,
    delayed_ms: u64,
    offline_ms: u64,
) -> AgentAvailability {
    match host.status {
        HostStatus::Revoked => AgentAvailability::Revoked,
        HostStatus::Disabled => AgentAvailability::Disabled,
        _ => match host.last_seen_ms {
            None => AgentAvailability::Unknown,
            Some(last) => {
                let age = now.saturating_sub(last);
                if age <= delayed_ms {
                    AgentAvailability::Online
                } else if age <= offline_ms {
                    AgentAvailability::Delayed
                } else if age <= offline_ms.saturating_mul(2) {
                    AgentAvailability::TemporarilyDisconnected
                } else {
                    AgentAvailability::Unreachable
                }
            }
        },
    }
}

/// Run a `SELECT host_id, COUNT(*) ... GROUP BY host_id` query into a map.
fn count_by_host(
    connection: &Connection,
    sql: &str,
) -> Result<HashMap<String, u64>, FleetStorageError> {
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
    })?;
    let mut counts = HashMap::new();
    for row in rows {
        let (host, count) = row?;
        counts.insert(host, count);
    }
    Ok(counts)
}

/// Result of ingesting one batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    Accepted { samples: u64 },
    Duplicate,
}

/// Query filter for historical samples.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SampleQuery {
    pub host_id: String,
    pub metric: Option<String>,
    pub from_ms: Option<u64>,
    pub to_ms: Option<u64>,
    pub limit: u32,
}

/// One stored sample.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSample {
    pub metric: String,
    pub device: Option<String>,
    pub unit: String,
    pub value: Option<f64>,
    pub availability: String,
    pub source: String,
    pub timestamp_ms: u64,
}

/// One stored timeline event.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub host_id: String,
    pub kind: String,
    pub severity: String,
    pub timestamp_ms: u64,
    pub message: String,
}

/// Collector database handle.
pub struct FleetStorage {
    connection: Mutex<Connection>,
    path: String,
}

impl FleetStorage {
    /// Open (and migrate) a collector database.
    pub fn open(path: &Path) -> Result<Self, FleetStorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| FleetStorageError::InvalidData(error.to_string()))?;
        }
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;",
        )?;
        let storage = Self {
            connection: Mutex::new(connection),
            path: path.display().to_string(),
        };
        storage.migrate()?;
        Ok(storage)
    }

    /// Open an existing collector database for read-only desktop access.
    ///
    /// The desktop never migrates or writes the collector's database.
    pub fn open_read_only(path: &Path) -> Result<Self, FleetStorageError> {
        use rusqlite::OpenFlags;
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        Ok(Self {
            connection: Mutex::new(connection),
            path: path.display().to_string(),
        })
    }

    /// In-memory database for tests.
    pub fn in_memory() -> Result<Self, FleetStorageError> {
        let connection = Connection::open_in_memory()?;
        connection.execute_batch("PRAGMA foreign_keys=ON;")?;
        let storage = Self {
            connection: Mutex::new(connection),
            path: ":memory:".into(),
        };
        storage.migrate()?;
        Ok(storage)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Apply schema migrations transactionally.
    pub fn migrate(&self) -> Result<(), FleetStorageError> {
        let mut connection = self.connection();
        let version: u32 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map(|value: u32| value)
            .unwrap_or(0);
        if version > SCHEMA_VERSION {
            return Err(FleetStorageError::NewerSchema(version));
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        let transaction = connection.transaction()?;
        if version < 1 {
            transaction.execute_batch(SCHEMA_V1)?;
        }
        if version < 2 {
            transaction.execute_batch(SCHEMA_V2)?;
        }
        if version < 3 {
            transaction.execute_batch(SCHEMA_V3)?;
        }
        if version < 4 {
            transaction.execute_batch(SCHEMA_V4)?;
        }
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn schema_version(&self) -> u32 {
        self.connection()
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap_or(0)
    }

    // ----------------------------------------------------------------- hosts

    /// Create or update a host registration. Revoked hosts are never silently
    /// revived by a new registration.
    pub fn upsert_host(
        &self,
        host: &HostRegistration,
        host_id: &str,
        key_generation: u32,
        now: u64,
    ) -> Result<HostRow, FleetStorageError> {
        let connection = self.connection();
        let status: Option<String> = connection
            .query_row(
                "SELECT status FROM hosts WHERE host_id = ?1",
                params![host_id],
                |row| row.get(0),
            )
            .optional()?;
        if status.as_deref() == Some("revoked") {
            return Err(FleetStorageError::HostNotFound(host_id.to_string()));
        }
        connection.execute(
            "INSERT INTO hosts (host_id, display_name, description, group_name, environment,
                role, tags_json, os, kernel, architecture, agent_version, capabilities_json,
                key_generation, status, enrolled_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'registered', ?14)
             ON CONFLICT(host_id) DO UPDATE SET
                display_name = excluded.display_name,
                description = excluded.description,
                group_name = excluded.group_name,
                environment = excluded.environment,
                role = excluded.role,
                tags_json = excluded.tags_json,
                os = excluded.os,
                kernel = excluded.kernel,
                architecture = excluded.architecture,
                agent_version = excluded.agent_version,
                capabilities_json = excluded.capabilities_json,
                key_generation = excluded.key_generation,
                -- The new key locks out any clone of this host.
                identity_conflict = 0, last_instance_id = NULL",
            params![
                host_id,
                host.display_name,
                host.description,
                host.group,
                host.environment,
                host.role,
                serde_json::to_string(&host.tags).unwrap_or_else(|_| "[]".into()),
                host.os,
                host.kernel,
                host.architecture,
                host.agent_version,
                serde_json::to_string(&host.capabilities).unwrap_or_else(|_| "[]".into()),
                key_generation,
                now as i64,
            ],
        )?;
        drop(connection);
        self.host(host_id)?
            .ok_or_else(|| FleetStorageError::HostNotFound(host_id.to_string()))
    }

    /// Load one host.
    pub fn host(&self, host_id: &str) -> Result<Option<HostRow>, FleetStorageError> {
        let connection = self.connection();
        connection
            .query_row(HOST_SELECT_WITH_WHERE, params![host_id], read_host)
            .optional()
            .map_err(FleetStorageError::from)
    }

    /// List hosts, optionally filtered by group or a search term.
    pub fn hosts(
        &self,
        limit: u32,
        search: Option<&str>,
    ) -> Result<Vec<HostRow>, FleetStorageError> {
        let limit = limit.clamp(1, MAX_HOSTS);
        let connection = self.connection();
        let pattern = search.map(|term| format!("%{}%", escape_like(term)));
        let mut statement = connection.prepare(
            "SELECT host_id, display_name, description, group_name, environment, role,
                    tags_json, os, kernel, architecture, agent_version, capabilities_json,
                    key_generation, status, enrolled_at_ms, last_seen_ms, last_telemetry_ms,
                    last_boot_id, last_instance_id, expected_interval_ms, identity_conflict
             FROM hosts
             WHERE (?2 IS NULL OR display_name LIKE ?2 ESCAPE '\\'
                    OR group_name LIKE ?2 ESCAPE '\\'
                    OR environment LIKE ?2 ESCAPE '\\'
                    OR tags_json LIKE ?2 ESCAPE '\\')
             ORDER BY display_name COLLATE NOCASE, host_id
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit, pattern], read_host)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Record an authenticated connection.
    pub fn mark_seen(&self, host_id: &str, at: u64) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        connection.execute(
            "UPDATE hosts SET last_seen_ms = ?2,
                status = CASE WHEN status = 'registered' THEN 'active' ELSE status END
             WHERE host_id = ?1",
            params![host_id, at as i64],
        )?;
        Ok(())
    }

    /// Track which agent instance reports for a host, before its heartbeat is
    /// recorded.
    ///
    /// A restarted agent gets a new instance id and the old one never comes
    /// back. An instance that returns after another one took over is still
    /// running, so two agents share one identity.
    pub fn note_agent_instance(
        &self,
        host_id: &str,
        instance_id: &str,
        boot_id: &str,
    ) -> Result<(), FleetStorageError> {
        self.connection().execute(
            "UPDATE hosts SET last_instance_id = ?2, last_boot_id = ?3,
                identity_conflict = identity_conflict OR (
                    last_instance_id IS NOT NULL AND last_instance_id != ?2
                    AND EXISTS (SELECT 1 FROM heartbeats
                                WHERE host_id = ?1 AND instance_id = ?2))
             WHERE host_id = ?1",
            params![host_id, instance_id, boot_id],
        )?;
        Ok(())
    }

    /// Disable a host without deleting history.
    pub fn disable_host(&self, host_id: &str, disabled: bool) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        let changed = connection.execute(
            "UPDATE hosts SET status = ?2 WHERE host_id = ?1 AND status IN ('registered','active','disabled')",
            params![host_id, if disabled { "disabled" } else { "active" }],
        )?;
        Ok(changed > 0)
    }

    /// Revoke a host. Its telemetry is retained until an explicit removal.
    pub fn revoke_host(&self, host_id: &str, at: u64) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        let changed = connection.execute(
            "UPDATE hosts SET status = 'revoked', key_generation = key_generation + 1
             WHERE host_id = ?1 AND status != 'revoked'",
            params![host_id],
        )?;
        if changed > 0 {
            connection.execute(
                "INSERT INTO infrastructure_events (host_id, kind, severity, timestamp_ms, message, details_json)
                 VALUES (?1, 'host_revoked', 'warning', ?2, 'Host credential revoked', '{}')",
                params![host_id, at as i64],
            )?;
        }
        Ok(changed > 0)
    }

    /// Remove a host and all of its telemetry in one transaction.
    pub fn remove_host(&self, host_id: &str) -> Result<bool, FleetStorageError> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let exists: bool = transaction
            .query_row(
                "SELECT 1 FROM hosts WHERE host_id = ?1",
                params![host_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            return Ok(false);
        }
        // Outbox payloads name the host but only reference it through the alert.
        transaction.execute(
            "DELETE FROM notification_outbox
             WHERE alert_event_id IN (SELECT id FROM alert_events WHERE host_id = ?1)",
            params![host_id],
        )?;
        for table in [
            "samples",
            "events",
            "anomalies",
            "collector_health",
            "telemetry_batches",
            "heartbeats",
            "agent_status",
            "containers",
            "services",
            "service_checks",
            "alert_state",
            "alert_events",
            "infrastructure_events",
            "benchmark_requests",
        ] {
            transaction.execute(
                &format!("DELETE FROM {table} WHERE host_id = ?1"),
                params![host_id],
            )?;
        }
        transaction.execute("DELETE FROM hosts WHERE host_id = ?1", params![host_id])?;
        transaction.commit()?;
        Ok(true)
    }

    // ---------------------------------------------------------- enrollment

    /// Store a hashed single-use enrollment token.
    pub fn create_enrollment_token(
        &self,
        token_hash: &str,
        label: &str,
        created_at: u64,
        expires_at: u64,
    ) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        connection.execute(
            "INSERT INTO enrollment_tokens (token_hash, label, created_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![token_hash, label, created_at as i64, expires_at as i64],
        )?;
        Ok(())
    }

    /// Consume a token exactly once. Returns false for unknown, expired or
    /// already used tokens.
    pub fn consume_enrollment_token(
        &self,
        token_hash: &str,
        host_id: &str,
        now: u64,
    ) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        let changed = connection.execute(
            "UPDATE enrollment_tokens SET used_at_ms = ?3, used_by_host = ?2
             WHERE token_hash = ?1 AND used_at_ms IS NULL AND expires_at_ms > ?3",
            params![token_hash, host_id, now as i64],
        )?;
        Ok(changed == 1)
    }

    /// Remove expired or used tokens.
    pub fn prune_enrollment_tokens(&self, now: u64) -> Result<usize, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "DELETE FROM enrollment_tokens WHERE expires_at_ms <= ?1 OR used_at_ms IS NOT NULL",
            params![now as i64],
        )?)
    }

    // ------------------------------------------------------------ ingestion

    /// Store one telemetry batch transactionally. A repeated `batch_id` is a
    /// duplicate and is not stored twice.
    pub fn ingest_batch(
        &self,
        batch: &TelemetryBatch,
        payload_sha256: &str,
        ingested_at: u64,
    ) -> Result<IngestOutcome, FleetStorageError> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let exists: bool = transaction
            .query_row(
                "SELECT 1 FROM telemetry_batches WHERE batch_id = ?1",
                params![batch.batch_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if exists {
            return Ok(IngestOutcome::Duplicate);
        }
        let host_exists: bool = transaction
            .query_row(
                "SELECT 1 FROM hosts WHERE host_id = ?1 AND status != 'revoked'",
                params![batch.host_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !host_exists {
            return Err(FleetStorageError::HostNotFound(batch.host_id.clone()));
        }
        transaction.execute(
            "INSERT INTO telemetry_batches
                (batch_id, host_id, session_id, sequence, collected_at_ms, ingested_at_ms, samples, payload_sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                batch.batch_id,
                batch.host_id,
                batch.session_id,
                batch.sequence as i64,
                batch.collected_at_ms as i64,
                ingested_at as i64,
                batch.samples.len() as i64,
                payload_sha256,
            ],
        )?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO samples (host_id, metric, device, labels_json, unit, value,
                    availability, source, timestamp_ms, ingested_at_ms, batch_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for sample in &batch.samples {
                statement.execute(params![
                    batch.host_id,
                    sample.metric,
                    sample.device,
                    serde_json::to_string(&sample.labels).unwrap_or_else(|_| "{}".into()),
                    sample.unit,
                    sample.value,
                    sample.availability.as_str(),
                    sample.source,
                    sample.timestamp_ms as i64,
                    ingested_at as i64,
                    batch.batch_id,
                ])?;
            }
        }
        {
            let mut statement = transaction.prepare(
                "INSERT INTO events (host_id, kind, severity, timestamp_ms, ingested_at_ms,
                    device, message, details_json, batch_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for event in &batch.events {
                statement.execute(params![
                    batch.host_id,
                    event.kind,
                    severity_str(event.severity),
                    event.timestamp_ms as i64,
                    ingested_at as i64,
                    event.device,
                    event.message,
                    serde_json::to_string(&event.details).unwrap_or_else(|_| "{}".into()),
                    batch.batch_id,
                ])?;
            }
        }
        {
            let mut statement = transaction.prepare(
                "INSERT INTO anomalies (host_id, metric, timestamp_ms, value, expected, deviation, method, batch_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for anomaly in &batch.anomalies {
                statement.execute(params![
                    batch.host_id,
                    anomaly.metric,
                    anomaly.timestamp_ms as i64,
                    anomaly.value,
                    anomaly.expected,
                    anomaly.deviation,
                    anomaly.method,
                    batch.batch_id,
                ])?;
            }
        }
        {
            let mut statement = transaction.prepare(
                "INSERT INTO collector_health (host_id, collector, availability, detail, errors, timestamp_ms, batch_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for health in &batch.collector_health {
                statement.execute(params![
                    batch.host_id,
                    health.collector,
                    health.availability.as_str(),
                    health.detail,
                    health.errors as i64,
                    batch.collected_at_ms as i64,
                    batch.batch_id,
                ])?;
            }
        }
        self.upsert_containers(&transaction, &batch.host_id, &batch.containers, ingested_at)?;
        self.upsert_services(&transaction, &batch.host_id, &batch.services, ingested_at)?;
        self.insert_service_checks(&transaction, &batch.host_id, &batch.service_checks)?;
        transaction.execute(
            "UPDATE hosts SET last_telemetry_ms = MAX(COALESCE(last_telemetry_ms, 0), ?2),
                last_seen_ms = MAX(COALESCE(last_seen_ms, 0), ?3),
                status = CASE WHEN status = 'registered' THEN 'active' ELSE status END
             WHERE host_id = ?1",
            params![
                batch.host_id,
                batch.collected_at_ms as i64,
                ingested_at as i64
            ],
        )?;
        transaction.commit()?;
        Ok(IngestOutcome::Accepted {
            samples: batch.samples.len() as u64,
        })
    }

    fn upsert_containers(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        host_id: &str,
        containers: &[ContainerObservation],
        now: u64,
    ) -> Result<(), FleetStorageError> {
        let mut statement = transaction.prepare(
            "INSERT INTO containers (host_id, container_id, name, image, state, health,
                restart_count, started_at_ms, cpu_percent, memory_bytes, memory_limit_bytes,
                network_rx_bytes, network_tx_bytes, block_read_bytes, block_write_bytes, updated_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
             ON CONFLICT(host_id, container_id) DO UPDATE SET
                name=excluded.name, image=excluded.image, state=excluded.state, health=excluded.health,
                restart_count=excluded.restart_count, started_at_ms=excluded.started_at_ms,
                cpu_percent=excluded.cpu_percent, memory_bytes=excluded.memory_bytes,
                memory_limit_bytes=excluded.memory_limit_bytes, network_rx_bytes=excluded.network_rx_bytes,
                network_tx_bytes=excluded.network_tx_bytes, block_read_bytes=excluded.block_read_bytes,
                block_write_bytes=excluded.block_write_bytes, updated_at_ms=excluded.updated_at_ms",
        )?;
        for container in containers {
            statement.execute(params![
                host_id,
                container.container_id,
                container.name,
                container.image,
                container.state,
                container.health,
                container.restart_count.map(|value| value as i64),
                container.started_at_ms.map(|value| value as i64),
                container.cpu_percent,
                container.memory_bytes.map(|value| value as i64),
                container.memory_limit_bytes.map(|value| value as i64),
                container.network_rx_bytes.map(|value| value as i64),
                container.network_tx_bytes.map(|value| value as i64),
                container.block_read_bytes.map(|value| value as i64),
                container.block_write_bytes.map(|value| value as i64),
                now as i64,
            ])?;
        }
        if !containers.is_empty() {
            // The report lists every running container, so anything it leaves
            // out has stopped or was removed.
            transaction.execute(
                "DELETE FROM containers WHERE host_id = ?1 AND updated_at_ms < ?2",
                params![host_id, now as i64],
            )?;
        }
        Ok(())
    }

    fn upsert_services(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        host_id: &str,
        services: &[ServiceObservation],
        now: u64,
    ) -> Result<(), FleetStorageError> {
        let mut statement = transaction.prepare(
            "INSERT INTO services (host_id, unit, load_state, active_state, sub_state,
                active_enter_ms, inactive_enter_ms, main_pid, memory_bytes, cpu_nanoseconds,
                n_restarts, failed, updated_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(host_id, unit) DO UPDATE SET
                load_state=excluded.load_state, active_state=excluded.active_state,
                sub_state=excluded.sub_state, active_enter_ms=excluded.active_enter_ms,
                inactive_enter_ms=excluded.inactive_enter_ms, main_pid=excluded.main_pid,
                memory_bytes=excluded.memory_bytes, cpu_nanoseconds=excluded.cpu_nanoseconds,
                n_restarts=excluded.n_restarts, failed=excluded.failed, updated_at_ms=excluded.updated_at_ms",
        )?;
        for service in services {
            statement.execute(params![
                host_id,
                service.unit,
                service.load_state,
                service.active_state,
                service.sub_state,
                service.active_enter_ms.map(|value| value as i64),
                service.inactive_enter_ms.map(|value| value as i64),
                service.main_pid,
                service.memory_bytes.map(|value| value as i64),
                service.cpu_nanoseconds.map(|value| value as i64),
                service.n_restarts.map(|value| value as i64),
                service.failed as i64,
                now as i64,
            ])?;
        }
        if !services.is_empty() {
            // Units dropped from the agent configuration are no longer known.
            transaction.execute(
                "DELETE FROM services WHERE host_id = ?1 AND updated_at_ms < ?2",
                params![host_id, now as i64],
            )?;
        }
        Ok(())
    }

    fn insert_service_checks(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        host_id: &str,
        checks: &[ServiceCheckObservation],
    ) -> Result<(), FleetStorageError> {
        // Agents repeat the latest result in every batch until the next check
        // runs; only a new check is a new row.
        let mut statement = transaction.prepare(
            "INSERT INTO service_checks (host_id, name, target, ok, latency_ms, status_code, detail, checked_at_ms)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8
             WHERE ?8 IS NOT (SELECT checked_at_ms FROM service_checks
                              WHERE host_id = ?1 AND name = ?2 ORDER BY id DESC LIMIT 1)",
        )?;
        for check in checks {
            statement.execute(params![
                host_id,
                check.name,
                check.target,
                check.ok as i64,
                check.latency_ms.map(|value| value as i64),
                check.status_code,
                check.detail,
                check.checked_at_ms as i64,
            ])?;
        }
        Ok(())
    }

    /// Store an inventory report as host metadata plus an event.
    pub fn record_inventory(
        &self,
        inventory: &HostInventory,
        now: u64,
    ) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        let details = serde_json::json!({
            "cpu_model": inventory.cpu_model,
            "cpu_cores": inventory.cpu_cores,
            "cpu_threads": inventory.cpu_threads,
            "memory_total_bytes": inventory.memory_total_bytes,
            "os": inventory.os,
            "kernel": inventory.kernel,
            "architecture": inventory.architecture,
            "virtualization": inventory.virtualization,
            "gpu_names": inventory.gpu_names,
            "disk_names": inventory.disk_names,
            "network_interfaces": inventory.network_interfaces,
            "capabilities": inventory.capabilities,
        });
        connection.execute(
            "INSERT INTO infrastructure_events (host_id, kind, severity, timestamp_ms, message, details_json)
             SELECT ?1, 'inventory_report', 'info', ?2, 'Hardware inventory reported', ?3
             WHERE ?3 IS NOT (SELECT details_json FROM infrastructure_events
                              WHERE host_id = ?1 AND kind = 'inventory_report'
                              ORDER BY id DESC LIMIT 1)",
            params![inventory.host_id, now as i64, details.to_string()],
        )?;
        Ok(())
    }

    /// Record a heartbeat row.
    #[allow(clippy::too_many_arguments)] // One argument per stored SQL column.
    pub fn record_heartbeat(
        &self,
        host_id: &str,
        instance_id: &str,
        session_id: &str,
        sent_at: u64,
        received_at: u64,
        spool_batches: u64,
        spool_bytes: u64,
        dropped_batches: u64,
    ) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        connection.execute(
            "INSERT INTO heartbeats (host_id, instance_id, session_id, sent_at_ms, received_at_ms,
                spool_batches, spool_bytes, dropped_batches)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                host_id,
                instance_id,
                session_id,
                sent_at as i64,
                received_at as i64,
                spool_batches as i64,
                spool_bytes as i64,
                dropped_batches as i64
            ],
        )?;
        connection.execute(
            "UPDATE hosts SET last_seen_ms = MAX(COALESCE(last_seen_ms, 0), ?2) WHERE host_id = ?1",
            params![host_id, received_at as i64],
        )?;
        // Bound the heartbeat history per host.
        connection.execute(
            "DELETE FROM heartbeats WHERE host_id = ?1 AND id NOT IN
                (SELECT id FROM heartbeats WHERE host_id = ?1 ORDER BY id DESC LIMIT 1000)",
            params![host_id],
        )?;
        Ok(())
    }

    /// Store the agent's self-observability report.
    pub fn record_agent_status(
        &self,
        status: &AgentStatus,
        now: u64,
    ) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        connection.execute(
            "INSERT INTO agent_status (host_id, instance_id, session_id, agent_version, uptime_s,
                cpu_percent, rss_bytes, spool_batches, spool_bytes, sent_batches, retried_batches,
                dropped_batches, last_error, updated_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(host_id) DO UPDATE SET
                instance_id=excluded.instance_id, session_id=excluded.session_id,
                agent_version=excluded.agent_version, uptime_s=excluded.uptime_s,
                cpu_percent=excluded.cpu_percent, rss_bytes=excluded.rss_bytes,
                spool_batches=excluded.spool_batches, spool_bytes=excluded.spool_bytes,
                sent_batches=excluded.sent_batches, retried_batches=excluded.retried_batches,
                dropped_batches=excluded.dropped_batches, last_error=excluded.last_error,
                updated_at_ms=excluded.updated_at_ms",
            params![
                status.host_id,
                status.agent_instance_id,
                status.session_id,
                status.agent_version,
                status.uptime_s as i64,
                status.cpu_percent,
                status.rss_bytes.map(|value| value as i64),
                status.spool_batches as i64,
                status.spool_bytes as i64,
                status.sent_batches as i64,
                status.retried_batches as i64,
                status.dropped_batches as i64,
                status.last_error,
                now as i64,
            ],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- reads

    /// Query stored samples for exactly one host.
    pub fn query_samples(
        &self,
        query: &SampleQuery,
    ) -> Result<Vec<StoredSample>, FleetStorageError> {
        let limit = query.limit.clamp(1, MAX_QUERY_SAMPLES);
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT metric, device, unit, value, availability, source, timestamp_ms
             FROM samples
             WHERE host_id = ?1
               AND (?2 IS NULL OR metric = ?2)
               AND (?3 IS NULL OR timestamp_ms >= ?3)
               AND (?4 IS NULL OR timestamp_ms <= ?4)
             ORDER BY timestamp_ms, id
             LIMIT ?5",
        )?;
        let rows = statement.query_map(
            params![
                query.host_id,
                query.metric,
                query.from_ms.map(|value| value as i64),
                query.to_ms.map(|value| value as i64),
                limit
            ],
            |row| {
                Ok(StoredSample {
                    metric: row.get(0)?,
                    device: row.get(1)?,
                    unit: row.get(2)?,
                    value: row.get(3)?,
                    availability: row.get(4)?,
                    source: row.get(5)?,
                    timestamp_ms: row.get::<_, i64>(6)? as u64,
                })
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Newest power reading of every device that reported one since `since_ms`.
    /// A device that could not be read keeps its state and has no value.
    pub fn latest_power(
        &self,
        host_id: &str,
        since_ms: u64,
    ) -> Result<Vec<PowerReading>, FleetStorageError> {
        let connection = self.connection();
        // With MAX(), SQLite takes the other columns from the newest row.
        let mut statement = connection.prepare(
            "SELECT metric, device, value, availability, MAX(timestamp_ms)
             FROM samples
             WHERE host_id = ?1 AND timestamp_ms >= ?2
               AND metric IN ('power.average_watts', 'gpu.power_watts', 'battery.power_watts')
             GROUP BY metric, device
             ORDER BY metric, device LIMIT 64",
        )?;
        let rows = statement.query_map(params![host_id, since_ms as i64], |row| {
            let availability: String = row.get(3)?;
            Ok(PowerReading {
                metric: row.get(0)?,
                device: row.get(1)?,
                watts: row
                    .get::<_, Option<f64>>(2)?
                    .filter(|_| availability == "available"),
                availability,
                timestamp_ms: row.get::<_, i64>(4)? as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Exact aggregate for one host/metric/range.
    pub fn metric_summary(
        &self,
        host_id: &str,
        metric: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<MetricSummaryRow, FleetStorageError> {
        let connection = self.connection();
        connection
            .query_row(
                "SELECT COUNT(*), AVG(value), MIN(value), MAX(value)
                 FROM samples
                 WHERE host_id = ?1 AND metric = ?2 AND timestamp_ms BETWEEN ?3 AND ?4
                   AND availability = 'available' AND value IS NOT NULL",
                params![host_id, metric, from_ms as i64, to_ms as i64],
                |row| {
                    Ok(MetricSummaryRow {
                        count: row.get::<_, i64>(0)? as u64,
                        mean: row.get(1)?,
                        min: row.get(2)?,
                        max: row.get(3)?,
                    })
                },
            )
            .map_err(FleetStorageError::from)
    }

    /// Distinct metric names stored for one host.
    pub fn metric_names(&self, host_id: &str) -> Result<Vec<String>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT DISTINCT metric FROM samples WHERE host_id = ?1 ORDER BY metric LIMIT 4096",
        )?;
        let rows = statement.query_map(params![host_id], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Stored anomaly observations for one host in a range.
    pub fn anomalies(
        &self,
        host_id: &str,
        from_ms: u64,
        to_ms: u64,
        limit: u32,
    ) -> Result<Vec<AnomalyRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT metric, timestamp_ms, value, expected, deviation, method
             FROM anomalies WHERE host_id = ?1 AND timestamp_ms BETWEEN ?2 AND ?3
             ORDER BY timestamp_ms DESC LIMIT ?4",
        )?;
        let rows = statement.query_map(
            params![
                host_id,
                from_ms as i64,
                to_ms as i64,
                limit.clamp(1, 10_000)
            ],
            |row| {
                Ok(AnomalyRow {
                    metric: row.get(0)?,
                    timestamp_ms: row.get::<_, i64>(1)? as u64,
                    value: row.get(2)?,
                    expected: row.get(3)?,
                    deviation: row.get(4)?,
                    method: row.get(5)?,
                })
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Recent events for one host.
    pub fn events(
        &self,
        host_id: &str,
        since_ms: Option<u64>,
        limit: u32,
    ) -> Result<Vec<StoredEvent>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT host_id, kind, severity, timestamp_ms, message
             FROM events
             WHERE host_id = ?1 AND (?2 IS NULL OR timestamp_ms >= ?2)
             ORDER BY timestamp_ms DESC, id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(
            params![
                host_id,
                since_ms.map(|value| value as i64),
                limit.clamp(1, 10_000)
            ],
            |row| {
                Ok(StoredEvent {
                    host_id: row.get(0)?,
                    kind: row.get(1)?,
                    severity: row.get(2)?,
                    timestamp_ms: row.get::<_, i64>(3)? as u64,
                    message: row.get(4)?,
                })
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Containers for one host.
    pub fn containers(&self, host_id: &str) -> Result<Vec<ContainerRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT container_id, name, image, state, health, restart_count, cpu_percent,
                    memory_bytes, memory_limit_bytes, updated_at_ms
             FROM containers WHERE host_id = ?1 ORDER BY name",
        )?;
        let rows = statement.query_map(params![host_id], |row| {
            Ok(ContainerRow {
                container_id: row.get(0)?,
                name: row.get(1)?,
                image: row.get(2)?,
                state: row.get(3)?,
                health: row.get(4)?,
                restart_count: row.get::<_, Option<i64>>(5)?.map(|value| value as u64),
                cpu_percent: row.get(6)?,
                memory_bytes: row.get(7)?,
                memory_limit_bytes: row.get(8)?,
                updated_at_ms: row.get::<_, i64>(9)? as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Services for one host.
    pub fn services(&self, host_id: &str) -> Result<Vec<ServiceRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT unit, load_state, active_state, sub_state, main_pid, memory_bytes, failed, updated_at_ms
             FROM services WHERE host_id = ?1 ORDER BY unit",
        )?;
        let rows = statement.query_map(params![host_id], |row| {
            Ok(ServiceRow {
                unit: row.get(0)?,
                load_state: row.get(1)?,
                active_state: row.get(2)?,
                sub_state: row.get(3)?,
                main_pid: row.get(4)?,
                memory_bytes: row.get(5)?,
                failed: row.get::<_, i64>(6)? != 0,
                updated_at_ms: row.get::<_, i64>(7)? as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Latest service health check per check name.
    pub fn service_checks(&self, host_id: &str) -> Result<Vec<ServiceCheckRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT name, target, ok, latency_ms, status_code, detail, checked_at_ms
             FROM service_checks WHERE host_id = ?1
               AND id IN (SELECT MAX(id) FROM service_checks WHERE host_id = ?1 GROUP BY name)
             ORDER BY name",
        )?;
        let rows = statement.query_map(params![host_id], |row| {
            Ok(ServiceCheckRow {
                name: row.get(0)?,
                target: row.get(1)?,
                ok: row.get::<_, i64>(2)? != 0,
                latency_ms: row.get(3)?,
                status_code: row.get(4)?,
                detail: row.get(5)?,
                checked_at_ms: row.get::<_, i64>(6)? as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Availability derived from the last authenticated contact.
    pub fn availability(
        &self,
        host_id: &str,
        now: u64,
        delayed_ms: u64,
        offline_ms: u64,
    ) -> Result<AgentAvailability, FleetStorageError> {
        let Some(host) = self.host(host_id)? else {
            return Ok(AgentAvailability::Unknown);
        };
        Ok(availability_from(&host, now, delayed_ms, offline_ms))
    }

    /// Dashboard summaries for every host.
    ///
    /// Counts are fetched with grouped queries instead of four queries per
    /// host, so the cost is bounded by the number of hosts, not by
    /// hosts × tables.
    pub fn host_summaries(
        &self,
        now: u64,
        delayed_ms: u64,
        offline_ms: u64,
    ) -> Result<Vec<HostSummary>, FleetStorageError> {
        let hosts = self.hosts(MAX_HOSTS, None)?;
        let (samples, events, open_alerts, containers, failed_services) = {
            let connection = self.connection();
            (
                count_by_host(
                    &connection,
                    "SELECT host_id, COUNT(*) FROM samples GROUP BY host_id",
                )?,
                count_by_host(
                    &connection,
                    "SELECT host_id, COUNT(*) FROM events GROUP BY host_id",
                )?,
                count_by_host(
                    &connection,
                    "SELECT host_id, COUNT(*) FROM alert_events
                     WHERE ended_at_ms IS NULL GROUP BY host_id",
                )?,
                count_by_host(
                    &connection,
                    "SELECT host_id, COUNT(*) FROM containers GROUP BY host_id",
                )?,
                count_by_host(
                    &connection,
                    "SELECT host_id, COUNT(*) FROM services WHERE failed != 0 GROUP BY host_id",
                )?,
            )
        };
        let mut summaries = Vec::with_capacity(hosts.len());
        for host in hosts {
            let availability = availability_from(&host, now, delayed_ms, offline_ms);
            let total = |counts: &HashMap<String, u64>| {
                counts.get(host.host_id.as_str()).copied().unwrap_or(0)
            };
            summaries.push(HostSummary {
                samples: total(&samples),
                events: total(&events),
                open_alerts: total(&open_alerts),
                containers: total(&containers),
                failed_services: total(&failed_services),
                availability,
                host,
            });
        }
        Ok(summaries)
    }

    /// Delete telemetry older than the retention window (at least one day).
    ///
    /// Alert history, benchmark requests and host registrations are kept: they
    /// are low-volume records of operator decisions, not telemetry.
    pub fn apply_retention(&self, days: u32, now: u64) -> Result<usize, FleetStorageError> {
        self.delete_telemetry_before(now.saturating_sub(days.max(1) as u64 * DAY_MS))
    }

    /// Shorten the retained history until the stored data fits `max_bytes`,
    /// always keeping the most recent hour. Freed pages are reused by SQLite,
    /// so the file stops growing instead of shrinking.
    pub fn enforce_storage_limit(
        &self,
        max_bytes: u64,
        days: u32,
        now: u64,
    ) -> Result<usize, FleetStorageError> {
        let mut window = days.max(1) as u64 * DAY_MS;
        let mut removed = 0;
        while window > HOUR_MS && self.live_bytes()? > max_bytes {
            window = (window / 4 * 3).max(HOUR_MS);
            removed += self.delete_telemetry_before(now.saturating_sub(window))?;
        }
        Ok(removed)
    }

    fn delete_telemetry_before(&self, cutoff_ms: u64) -> Result<usize, FleetStorageError> {
        let cutoff = cutoff_ms as i64;
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let mut removed = 0;
        // Naming the hosts lets SQLite use the (host_id, timestamp) indexes
        // instead of scanning every table.
        for (table, column) in [
            ("samples", "timestamp_ms"),
            ("events", "timestamp_ms"),
            ("anomalies", "timestamp_ms"),
            ("collector_health", "timestamp_ms"),
            ("service_checks", "checked_at_ms"),
            ("heartbeats", "received_at_ms"),
            ("telemetry_batches", "collected_at_ms"),
            ("containers", "updated_at_ms"),
            ("services", "updated_at_ms"),
        ] {
            removed += transaction.execute(
                &format!(
                    "DELETE FROM {table}
                     WHERE host_id IN (SELECT host_id FROM hosts) AND {column} < ?1"
                ),
                params![cutoff],
            )?;
        }
        removed += transaction.execute(
            "DELETE FROM infrastructure_events
             WHERE kind = 'inventory_report' AND timestamp_ms < ?1
               AND id NOT IN (SELECT MAX(id) FROM infrastructure_events
                              WHERE kind = 'inventory_report' GROUP BY host_id)",
            params![cutoff],
        )?;
        removed += transaction.execute(
            "DELETE FROM notification_outbox WHERE created_at_ms < ?1",
            params![cutoff],
        )?;
        transaction.commit()?;
        Ok(removed)
    }

    /// Bytes occupied by stored rows and indexes, excluding reusable pages.
    fn live_bytes(&self) -> Result<u64, FleetStorageError> {
        let connection = self.connection();
        let pragma = |name: &str| -> rusqlite::Result<i64> {
            connection.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
        };
        let pages = pragma("page_count")? - pragma("freelist_count")?;
        Ok((pages.max(0) as u64).saturating_mul(pragma("page_size")?.max(0) as u64))
    }

    /// Approximate on-disk usage of the database and its WAL.
    pub fn usage_bytes(&self) -> u64 {
        if self.path == ":memory:" {
            return 0;
        }
        let mut total = std::fs::metadata(&self.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        for suffix in ["-wal", "-shm"] {
            total += std::fs::metadata(format!("{}{suffix}", self.path))
                .map(|meta| meta.len())
                .unwrap_or(0);
        }
        total
    }

    /// SQLite integrity check.
    pub fn integrity_check(&self) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        let result: String =
            connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if result != "ok" {
            return Err(FleetStorageError::InvalidData(result));
        }
        Ok(())
    }
}

impl FleetStorage {
    // ---------------------------------------------------------------- alerts

    /// Insert or update an alert rule.
    pub fn save_alert_rule(
        &self,
        rule: &super::alerts::AlertRule,
    ) -> Result<(), FleetStorageError> {
        rule.validate().map_err(FleetStorageError::InvalidData)?;
        let connection = self.connection();
        connection.execute(
            "INSERT INTO alert_rules (rule_id, name, enabled, scope_kind, scope_value, metric,
                comparison, threshold, min_duration_ms, hysteresis, cooldown_ms, severity,
                description, created_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(rule_id) DO UPDATE SET
                name=excluded.name, enabled=excluded.enabled, scope_kind=excluded.scope_kind,
                scope_value=excluded.scope_value, metric=excluded.metric,
                comparison=excluded.comparison, threshold=excluded.threshold,
                min_duration_ms=excluded.min_duration_ms, hysteresis=excluded.hysteresis,
                cooldown_ms=excluded.cooldown_ms, severity=excluded.severity,
                description=excluded.description",
            params![
                rule.rule_id,
                rule.name,
                rule.enabled as i64,
                rule.scope.kind(),
                rule.scope.value(),
                rule.metric,
                rule.comparison.as_str(),
                rule.threshold,
                rule.min_duration_ms as i64,
                rule.hysteresis,
                rule.cooldown_ms as i64,
                severity_name(rule.severity),
                rule.description,
                now_ms() as i64,
            ],
        )?;
        Ok(())
    }

    /// List alert rules, optionally only enabled ones.
    pub fn alert_rules(
        &self,
        enabled_only: bool,
    ) -> Result<Vec<super::alerts::AlertRule>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT rule_id, name, enabled, scope_kind, scope_value, metric, comparison,
                    threshold, min_duration_ms, hysteresis, cooldown_ms, severity, description
             FROM alert_rules WHERE (?1 = 0 OR enabled = 1) ORDER BY name, rule_id",
        )?;
        let rows = statement.query_map(params![enabled_only as i64], |row| {
            let scope_kind: String = row.get(3)?;
            let scope_value: String = row.get(4)?;
            let comparison: String = row.get(6)?;
            let severity: String = row.get(11)?;
            Ok(super::alerts::AlertRule {
                rule_id: row.get(0)?,
                name: row.get(1)?,
                enabled: row.get::<_, i64>(2)? != 0,
                scope: super::alerts::AlertScope::parse(&scope_kind, &scope_value)
                    .unwrap_or(super::alerts::AlertScope::All),
                metric: row.get(5)?,
                comparison: super::alerts::Comparison::parse(&comparison)
                    .unwrap_or(super::alerts::Comparison::Above),
                threshold: row.get(7)?,
                min_duration_ms: row.get::<_, i64>(8)? as u64,
                hysteresis: row.get(9)?,
                cooldown_ms: row.get::<_, i64>(10)? as u64,
                severity: parse_severity(&severity),
                description: row.get(12)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Enable or disable a rule.
    pub fn set_alert_rule_enabled(
        &self,
        rule_id: &str,
        enabled: bool,
    ) -> Result<bool, FleetStorageError> {
        let changed = self.connection().execute(
            "UPDATE alert_rules SET enabled = ?2 WHERE rule_id = ?1",
            params![rule_id, enabled as i64],
        )? > 0;
        self.close_orphaned_alerts(now_ms())?;
        Ok(changed)
    }

    /// Delete a rule and its state. Its alert history is retained.
    pub fn delete_alert_rule(&self, rule_id: &str) -> Result<bool, FleetStorageError> {
        let changed = self.connection().execute(
            "DELETE FROM alert_rules WHERE rule_id = ?1",
            params![rule_id],
        )? > 0;
        self.close_orphaned_alerts(now_ms())?;
        Ok(changed)
    }

    /// Close open alerts whose rule was disabled or deleted: nothing evaluates
    /// them any more, so they could never recover. The distinct `closed` state
    /// keeps this apart from an observed recovery.
    pub fn close_orphaned_alerts(&self, now: u64) -> Result<usize, FleetStorageError> {
        Ok(self.connection().execute(
            "UPDATE alert_events SET ended_at_ms = ?1, state = 'closed'
             WHERE ended_at_ms IS NULL
               AND rule_id NOT IN (SELECT rule_id FROM alert_rules WHERE enabled = 1)",
            params![now as i64],
        )?)
    }

    /// True when a maintenance window covers the scope at `now`.
    pub fn in_maintenance(
        &self,
        scope_kind: &str,
        scope_value: &str,
        now: u64,
    ) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM maintenance_windows
             WHERE starts_at_ms <= ?1 AND ends_at_ms >= ?1
               AND (scope_kind = 'all' OR (scope_kind = ?2 AND scope_value = ?3))",
            params![now as i64, scope_kind, scope_value],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Add a maintenance window.
    pub fn add_maintenance_window(
        &self,
        scope_kind: &str,
        scope_value: &str,
        starts_at: u64,
        ends_at: u64,
        reason: &str,
    ) -> Result<i64, FleetStorageError> {
        if ends_at <= starts_at {
            return Err(FleetStorageError::InvalidData(
                "maintenance window must end after it starts".into(),
            ));
        }
        if !matches!(scope_kind, "host" | "group" | "all") {
            return Err(FleetStorageError::InvalidData(
                "maintenance scope must be host, group or all".into(),
            ));
        }
        let connection = self.connection();
        connection.execute(
            "INSERT INTO maintenance_windows (scope_kind, scope_value, starts_at_ms, ends_at_ms, reason)
             VALUES (?1,?2,?3,?4,?5)",
            params![scope_kind, scope_value, starts_at as i64, ends_at as i64, reason],
        )?;
        Ok(connection.last_insert_rowid())
    }

    /// Open an alert event unless an identical one is already open.
    pub fn open_alert_event(
        &self,
        rule: &super::alerts::AlertRule,
        host_id: &str,
        evidence: &super::alerts::Evidence,
        now: u64,
    ) -> Result<i64, FleetStorageError> {
        let connection = self.connection();
        let existing: Option<i64> = connection
            .query_row(
                "SELECT id FROM alert_events WHERE rule_id = ?1 AND host_id = ?2 AND ended_at_ms IS NULL",
                params![rule.rule_id, host_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            return Ok(existing);
        }
        let message = format!(
            "{}: {} is {:.3} ({} threshold {})",
            rule.name,
            rule.metric,
            evidence.value,
            rule.comparison.as_str(),
            rule.threshold
        );
        connection.execute(
            "INSERT INTO alert_events (rule_id, host_id, state, severity, started_at_ms,
                value, threshold, message, evidence_json)
             VALUES (?1,?2,'firing',?3,?4,?5,?6,?7,?8)",
            params![
                rule.rule_id,
                host_id,
                severity_name(rule.severity),
                now as i64,
                evidence.value,
                rule.threshold,
                message,
                serde_json::to_string(evidence).unwrap_or_else(|_| "{}".into()),
            ],
        )?;
        let id = connection.last_insert_rowid();
        connection.execute(
            "INSERT INTO alert_state (rule_id, host_id, state, since_ms, last_value, last_fired_ms)
             VALUES (?1,?2,'firing',?3,?4,?3)
             ON CONFLICT(rule_id, host_id) DO UPDATE SET
                state='firing', since_ms=excluded.since_ms,
                last_value=excluded.last_value, last_fired_ms=excluded.last_fired_ms",
            params![rule.rule_id, host_id, now as i64, evidence.value],
        )?;
        Ok(id)
    }

    /// Close an alert event on recovery.
    pub fn close_alert_event(
        &self,
        event_id: i64,
        value: f64,
        now: u64,
    ) -> Result<(), FleetStorageError> {
        let connection = self.connection();
        connection.execute(
            "UPDATE alert_events SET ended_at_ms = ?2, state = 'recovered'
             WHERE id = ?1 AND ended_at_ms IS NULL",
            params![event_id, now as i64],
        )?;
        connection.execute(
            "UPDATE alert_state SET state='recovered', since_ms = ?2, last_value = ?3
             WHERE rule_id = (SELECT rule_id FROM alert_events WHERE id = ?1)
               AND host_id = (SELECT host_id FROM alert_events WHERE id = ?1)",
            params![event_id, now as i64, value],
        )?;
        Ok(())
    }

    /// Currently firing alerts, optionally for one host.
    pub fn open_alerts(
        &self,
        host_id: Option<&str>,
    ) -> Result<Vec<super::alerts::AlertEventRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, rule_id, host_id, severity, started_at_ms, ended_at_ms, value,
                    threshold, message, acknowledged_at_ms, silenced_until_ms
             FROM alert_events
             WHERE ended_at_ms IS NULL AND (?1 IS NULL OR host_id = ?1)
             ORDER BY started_at_ms DESC LIMIT 1000",
        )?;
        let rows = statement.query_map(params![host_id], read_alert_event)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Alert history for one host.
    pub fn alert_history(
        &self,
        host_id: &str,
        limit: u32,
    ) -> Result<Vec<super::alerts::AlertEventRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, rule_id, host_id, severity, started_at_ms, ended_at_ms, value,
                    threshold, message, acknowledged_at_ms, silenced_until_ms
             FROM alert_events WHERE host_id = ?1
             ORDER BY started_at_ms DESC LIMIT ?2",
        )?;
        let rows =
            statement.query_map(params![host_id, limit.clamp(1, 10_000)], read_alert_event)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Persist the negotiated clock quality as ordinary metric samples so
    /// correlation and reports can use it without a schema change.
    pub fn record_clock_quality(
        &self,
        host_id: &str,
        quality: super::protocol::AgentClockQuality,
        offset_ms: Option<i64>,
        now: u64,
    ) -> Result<(), FleetStorageError> {
        let (value, availability) = match quality {
            super::protocol::AgentClockQuality::Synchronized => (Some(1.0), "available"),
            super::protocol::AgentClockQuality::Unsynchronized => (Some(0.0), "available"),
            super::protocol::AgentClockQuality::Unknown => (None, "not_sampled"),
        };
        let connection = self.connection();
        let batch_id = format!("clock-{now}");
        connection.execute(
            "INSERT INTO samples (host_id, metric, device, labels_json, unit, value,
                availability, source, timestamp_ms, ingested_at_ms, batch_id)
             VALUES (?1, 'agent.clock.synchronized', NULL, '{}', 'boolean', ?2, ?3,
                'clock.negotiation', ?4, ?4, ?5)",
            params![host_id, value, availability, now as i64, batch_id],
        )?;
        if let Some(offset) = offset_ms {
            connection.execute(
                "INSERT INTO samples (host_id, metric, device, labels_json, unit, value,
                    availability, source, timestamp_ms, ingested_at_ms, batch_id)
                 VALUES (?1, 'agent.clock.offset_ms', NULL, '{}', 'milliseconds', ?2,
                    'available', 'clock.negotiation', ?3, ?3, ?4)",
                params![host_id, offset as f64, now as i64, batch_id],
            )?;
        }
        Ok(())
    }

    /// Clock quality from the latest negotiated samples.
    pub fn host_clock_quality(
        &self,
        host_id: &str,
    ) -> Result<super::correlate::ClockQuality, FleetStorageError> {
        let connection = self.connection();
        let synchronized: Option<f64> = connection
            .query_row(
                "SELECT value FROM samples WHERE host_id = ?1
                   AND metric = 'agent.clock.synchronized' AND value IS NOT NULL
                 ORDER BY timestamp_ms DESC, id DESC LIMIT 1",
                params![host_id],
                |row| row.get(0),
            )
            .optional()?;
        let offset: Option<f64> = connection
            .query_row(
                "SELECT value FROM samples WHERE host_id = ?1
                   AND metric = 'agent.clock.offset_ms' AND value IS NOT NULL
                 ORDER BY timestamp_ms DESC, id DESC LIMIT 1",
                params![host_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(match synchronized {
            Some(value) if value >= 0.5 => match offset.map(f64::abs) {
                Some(distance) if distance <= 5_000.0 => {
                    super::correlate::ClockQuality::Synchronized
                }
                Some(distance) if distance > 60_000.0 => {
                    super::correlate::ClockQuality::Unsynchronized
                }
                _ => super::correlate::ClockQuality::Unknown,
            },
            Some(_) => super::correlate::ClockQuality::Unsynchronized,
            None => super::correlate::ClockQuality::Unknown,
        })
    }

    /// Recent alert events across all hosts (for notification delivery).
    pub fn recent_alert_events(
        &self,
        since_ms: u64,
        limit: u32,
    ) -> Result<Vec<super::alerts::AlertEventRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, rule_id, host_id, severity, started_at_ms, ended_at_ms, value,
                    threshold, message, acknowledged_at_ms, silenced_until_ms
             FROM alert_events
             WHERE (started_at_ms >= ?1 OR ended_at_ms >= ?1) AND state != 'closed'
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(
            params![since_ms as i64, limit.clamp(1, 10_000)],
            read_alert_event,
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Record one notification delivery attempt.
    #[allow(clippy::too_many_arguments)]
    pub fn record_notification(
        &self,
        alert_event_id: i64,
        channel: &str,
        destination: &str,
        payload: &str,
        status: &str,
        attempts: u32,
        error: Option<&str>,
        now: u64,
    ) -> Result<i64, FleetStorageError> {
        let connection = self.connection();
        connection.execute(
            "INSERT INTO notification_outbox
                (alert_event_id, channel, destination, payload, status, attempts,
                 created_at_ms, last_attempt_ms, error)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?7,?8)",
            params![
                alert_event_id,
                channel,
                destination,
                payload,
                status,
                attempts as i64,
                now as i64,
                error
            ],
        )?;
        Ok(connection.last_insert_rowid())
    }

    /// Alert events whose last notification was not delivered yet.
    pub fn undelivered_alert_events(
        &self,
        since_ms: u64,
    ) -> Result<std::collections::HashSet<i64>, FleetStorageError> {
        let connection = self.connection();
        // With MAX(), SQLite takes `status` from the row that has the maximum.
        let mut statement = connection.prepare(
            "SELECT alert_event_id FROM (
                 SELECT alert_event_id, status, MAX(id) FROM notification_outbox
                 WHERE created_at_ms >= ?1 GROUP BY alert_event_id
             ) WHERE status IN ('failed', 'rate_limited', 'postponed')",
        )?;
        let rows = statement.query_map(params![since_ms as i64], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Bounded notification history.
    pub fn notification_history(
        &self,
        limit: u32,
    ) -> Result<Vec<NotificationRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, alert_event_id, channel, destination, status, attempts,
                    created_at_ms, last_attempt_ms, error
             FROM notification_outbox ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit.clamp(1, 10_000)], |row| {
            Ok(NotificationRow {
                id: row.get(0)?,
                alert_event_id: row.get(1)?,
                channel: row.get(2)?,
                destination: row.get(3)?,
                status: row.get(4)?,
                attempts: row.get::<_, i64>(5)? as u32,
                created_at_ms: row.get::<_, i64>(6)? as u64,
                last_attempt_ms: row.get::<_, Option<i64>>(7)?.map(|value| value as u64),
                error: row.get(8)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Count alert events for one host inside a time range.
    pub fn alert_count_range(
        &self,
        host_id: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<u64, FleetStorageError> {
        let connection = self.connection();
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM alert_events
             WHERE host_id = ?1 AND started_at_ms BETWEEN ?2 AND ?3",
            params![host_id, from_ms as i64, to_ms as i64],
            |row| row.get(0),
        )?;
        Ok(count as u64)
    }

    /// Acknowledge an alert.
    pub fn acknowledge_alert(&self, id: i64, now: u64) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE alert_events SET acknowledged_at_ms = ?2 WHERE id = ?1",
            params![id, now as i64],
        )? > 0)
    }

    /// Silence an alert until a timestamp.
    pub fn silence_alert(&self, id: i64, until: u64) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE alert_events SET silenced_until_ms = ?2 WHERE id = ?1",
            params![id, until as i64],
        )? > 0)
    }
}

impl FleetStorage {
    /// Store a benchmark request queued by an authorized collector client.
    /// The agent still needs a local-owner grant before it can run.
    pub fn enqueue_benchmark_request(
        &self,
        host_id: &str,
        job: &super::protocol::BenchmarkJob,
    ) -> Result<bool, FleetStorageError> {
        job.validate()
            .map_err(|error| FleetStorageError::InvalidData(error.to_string()))?;
        let connection = self.connection();
        let changed = connection.execute(
            "INSERT OR IGNORE INTO benchmark_requests
                (request_id, host_id, workload, duration_ms, threads, storage_file_bytes,
                 nonce, issued_at_ms, expires_at_ms, status)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'pending')",
            params![
                job.request_id,
                host_id,
                job.workload,
                job.duration_ms as i64,
                job.threads as i64,
                job.storage_file_bytes as i64,
                job.nonce,
                job.issued_at_ms as i64,
                job.expires_at_ms as i64,
            ],
        )?;
        Ok(changed == 1)
    }

    /// Next pending, unexpired benchmark for one host.
    pub fn pending_benchmark(
        &self,
        host_id: &str,
        now: u64,
    ) -> Result<Option<super::protocol::BenchmarkJob>, FleetStorageError> {
        let connection = self.connection();
        connection
            .query_row(
                "SELECT request_id, workload, duration_ms, threads, storage_file_bytes,
                        issued_at_ms, expires_at_ms, nonce
                 FROM benchmark_requests
                 WHERE host_id = ?1 AND status = 'pending' AND expires_at_ms > ?2
                 ORDER BY issued_at_ms LIMIT 1",
                params![host_id, now as i64],
                |row| {
                    Ok(super::protocol::BenchmarkJob {
                        request_id: row.get(0)?,
                        workload: row.get(1)?,
                        duration_ms: row.get::<_, i64>(2)? as u64,
                        threads: row.get::<_, i64>(3)? as u32,
                        storage_file_bytes: row.get::<_, i64>(4)? as u64,
                        issued_at_ms: row.get::<_, i64>(5)? as u64,
                        expires_at_ms: row.get::<_, i64>(6)? as u64,
                        nonce: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(FleetStorageError::from)
    }

    /// Record an agent's benchmark outcome. Only a pending request for the
    /// same host can be completed, so one host cannot finish another's job.
    pub fn complete_benchmark_request(
        &self,
        request_id: &str,
        host_id: &str,
        status: &str,
        result_json: Option<&str>,
        error: Option<&str>,
        now: u64,
    ) -> Result<bool, FleetStorageError> {
        if !matches!(
            status,
            "completed" | "failed" | "rejected" | "cancelled" | "interrupted"
        ) {
            return Err(FleetStorageError::InvalidData(
                "invalid benchmark status".into(),
            ));
        }
        let connection = self.connection();
        let changed = connection.execute(
            "UPDATE benchmark_requests
             SET status = ?3, result_json = ?4, error = ?5, completed_at_ms = ?6, updated_at_ms = ?6
             WHERE request_id = ?1 AND host_id = ?2 AND status IN ('pending','running')",
            params![request_id, host_id, status, result_json, error, now as i64],
        )?;
        Ok(changed == 1)
    }

    /// Bounded stored result JSON for one benchmark request.
    pub fn benchmark_result(&self, request_id: &str) -> Result<Option<String>, FleetStorageError> {
        let connection = self.connection();
        connection
            .query_row(
                "SELECT result_json FROM benchmark_requests WHERE request_id = ?1",
                params![request_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(FleetStorageError::from)
    }

    /// Record that an agent started a request. Only pending requests can
    /// start, which prevents duplicate execution.
    pub fn mark_benchmark_running(
        &self,
        request_id: &str,
        host_id: &str,
        now: u64,
    ) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE benchmark_requests
             SET status = 'running', started_at_ms = ?3, updated_at_ms = ?3
             WHERE request_id = ?1 AND host_id = ?2 AND status = 'pending'",
            params![request_id, host_id, now as i64],
        )? == 1)
    }

    /// Mark a running request as interrupted (agent restart or stale lease).
    pub fn interrupt_benchmark_request(
        &self,
        request_id: &str,
        host_id: &str,
        error: &str,
        now: u64,
    ) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE benchmark_requests
             SET status = 'interrupted', error = ?3, completed_at_ms = ?4, updated_at_ms = ?4
             WHERE request_id = ?1 AND host_id = ?2 AND status = 'running'",
            params![request_id, host_id, error, now as i64],
        )? == 1)
    }

    /// Recover requests left running by a crashed agent or collector. This is
    /// bookkeeping only; it cannot stop a process.
    pub fn interrupt_stale_running(
        &self,
        now: u64,
        stale_after_ms: u64,
    ) -> Result<usize, FleetStorageError> {
        let cutoff = now.saturating_sub(stale_after_ms) as i64;
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE benchmark_requests
             SET status = 'interrupted', error = 'no heartbeat from the agent within the stale window',
                 completed_at_ms = ?1, updated_at_ms = ?1
             WHERE status = 'running' AND COALESCE(updated_at_ms, started_at_ms, issued_at_ms) <= ?2",
            params![now as i64, cutoff],
        )?)
    }

    /// List queued and completed benchmark requests.
    pub fn benchmark_requests(
        &self,
        host_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<BenchmarkRequestRow>, FleetStorageError> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT request_id, host_id, workload, duration_ms, threads, status,
                    issued_at_ms, expires_at_ms, completed_at_ms, error,
                    started_at_ms, updated_at_ms
             FROM benchmark_requests
             WHERE (?1 IS NULL OR host_id = ?1)
             ORDER BY issued_at_ms DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![host_id, limit.clamp(1, 10_000)], |row| {
            Ok(BenchmarkRequestRow {
                request_id: row.get(0)?,
                host_id: row.get(1)?,
                workload: row.get(2)?,
                duration_ms: row.get::<_, i64>(3)? as u64,
                threads: row.get::<_, i64>(4)? as u32,
                status: row.get(5)?,
                issued_at_ms: row.get::<_, i64>(6)? as u64,
                expires_at_ms: row.get::<_, i64>(7)? as u64,
                completed_at_ms: row.get::<_, Option<i64>>(8)?.map(|value| value as u64),
                error: row.get(9)?,
                started_at_ms: row.get::<_, Option<i64>>(10)?.map(|value| value as u64),
                updated_at_ms: row.get::<_, Option<i64>>(11)?.map(|value| value as u64),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(FleetStorageError::from)
    }

    /// Mark expired pending requests explicitly instead of leaving them
    /// pending forever.
    pub fn expire_benchmark_requests(&self, now: u64) -> Result<usize, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE benchmark_requests SET status = 'expired', completed_at_ms = ?1
             WHERE status = 'pending' AND expires_at_ms <= ?1",
            params![now as i64],
        )?)
    }

    /// Cancel a request that has not started. Already-running or terminal
    /// requests are not affected; there is no remote process control.
    pub fn cancel_benchmark_request(
        &self,
        request_id: &str,
        now: u64,
    ) -> Result<bool, FleetStorageError> {
        let connection = self.connection();
        Ok(connection.execute(
            "UPDATE benchmark_requests SET status = 'cancelled', completed_at_ms = ?2
             WHERE request_id = ?1 AND status = 'pending'",
            params![request_id, now as i64],
        )? == 1)
    }
}

/// Stored benchmark request.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchmarkRequestRow {
    pub request_id: String,
    pub host_id: String,
    pub workload: String,
    pub duration_ms: u64,
    pub threads: u32,
    pub status: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub error: Option<String>,
    pub started_at_ms: Option<u64>,
    pub updated_at_ms: Option<u64>,
}

fn read_alert_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<super::alerts::AlertEventRow> {
    Ok(super::alerts::AlertEventRow {
        id: row.get(0)?,
        rule_id: row.get(1)?,
        host_id: row.get(2)?,
        severity: row.get(3)?,
        started_at_ms: row.get::<_, i64>(4)? as u64,
        ended_at_ms: row.get::<_, Option<i64>>(5)?.map(|value| value as u64),
        value: row.get(6)?,
        threshold: row.get(7)?,
        message: row.get(8)?,
        acknowledged_at_ms: row.get::<_, Option<i64>>(9)?.map(|value| value as u64),
        silenced_until_ms: row.get::<_, Option<i64>>(10)?.map(|value| value as u64),
    })
}

fn severity_name(severity: super::protocol::EventSeverity) -> &'static str {
    severity_str(severity)
}

fn parse_severity(value: &str) -> super::protocol::EventSeverity {
    use super::protocol::EventSeverity;
    match value {
        "critical" => EventSeverity::Critical,
        "warning" => EventSeverity::Warning,
        "notice" => EventSeverity::Notice,
        _ => EventSeverity::Info,
    }
}

/// Exact summary statistics for a metric range.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetricSummaryRow {
    pub count: u64,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Newest power reading of one device of a host.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerReading {
    pub metric: String,
    pub device: Option<String>,
    pub watts: Option<f64>,
    pub availability: String,
    pub timestamp_ms: u64,
}

/// Stored notification delivery attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationRow {
    pub id: i64,
    pub alert_event_id: i64,
    pub channel: String,
    pub destination: String,
    pub status: String,
    pub attempts: u32,
    pub created_at_ms: u64,
    pub last_attempt_ms: Option<u64>,
    pub error: Option<String>,
}

/// Stored anomaly observation.
#[derive(Debug, Clone, PartialEq)]
pub struct AnomalyRow {
    pub metric: String,
    pub timestamp_ms: u64,
    pub value: f64,
    pub expected: f64,
    pub deviation: f64,
    pub method: String,
}

/// Stored container state.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerRow {
    pub container_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub health: Option<String>,
    pub restart_count: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<i64>,
    pub memory_limit_bytes: Option<i64>,
    pub updated_at_ms: u64,
}

/// Stored systemd unit state.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceRow {
    pub unit: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub main_pid: Option<u32>,
    pub memory_bytes: Option<i64>,
    pub failed: bool,
    pub updated_at_ms: u64,
}

/// Stored service health check.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceCheckRow {
    pub name: String,
    pub target: String,
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub status_code: Option<u16>,
    pub detail: String,
    pub checked_at_ms: u64,
}

const HOST_SELECT_WITH_WHERE: &str =
    "SELECT host_id, display_name, description, group_name, environment, role,
            tags_json, os, kernel, architecture, agent_version, capabilities_json,
            key_generation, status, enrolled_at_ms, last_seen_ms, last_telemetry_ms,
            last_boot_id, last_instance_id, expected_interval_ms, identity_conflict
     FROM hosts WHERE host_id = ?1";

fn read_host(row: &rusqlite::Row<'_>) -> rusqlite::Result<HostRow> {
    let tags_json: String = row.get(6)?;
    let capabilities_json: String = row.get(11)?;
    let status: String = row.get(13)?;
    Ok(HostRow {
        host_id: row.get(0)?,
        display_name: row.get(1)?,
        description: row.get(2)?,
        group: row.get(3)?,
        environment: row.get(4)?,
        role: row.get(5)?,
        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        os: row.get(7)?,
        kernel: row.get(8)?,
        architecture: row.get(9)?,
        agent_version: row.get(10)?,
        capabilities: serde_json::from_str(&capabilities_json).unwrap_or_default(),
        key_generation: row.get(12)?,
        status: HostStatus::parse(&status).unwrap_or(HostStatus::Registered),
        enrolled_at_ms: row.get::<_, i64>(14)? as u64,
        last_seen_ms: row.get::<_, Option<i64>>(15)?.map(|value| value as u64),
        last_telemetry_ms: row.get::<_, Option<i64>>(16)?.map(|value| value as u64),
        last_boot_id: row.get(17)?,
        last_instance_id: row.get(18)?,
        expected_interval_ms: row.get::<_, i64>(19)? as u64,
        identity_conflict: row.get::<_, i64>(20)? != 0,
    })
}

fn severity_str(severity: super::protocol::EventSeverity) -> &'static str {
    use super::protocol::EventSeverity;
    match severity {
        EventSeverity::Info => "info",
        EventSeverity::Notice => "notice",
        EventSeverity::Warning => "warning",
        EventSeverity::Critical => "critical",
    }
}

fn escape_like(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

const SCHEMA_V1: &str = r#"
CREATE TABLE hosts (
    host_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    group_name TEXT NOT NULL DEFAULT '',
    environment TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    os TEXT NOT NULL DEFAULT '',
    kernel TEXT NOT NULL DEFAULT '',
    architecture TEXT NOT NULL DEFAULT '',
    agent_version TEXT NOT NULL DEFAULT '',
    capabilities_json TEXT NOT NULL DEFAULT '[]',
    key_generation INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'registered'
        CHECK (status IN ('registered','active','disabled','revoked')),
    enrolled_at_ms INTEGER NOT NULL,
    last_seen_ms INTEGER,
    last_telemetry_ms INTEGER,
    last_boot_id TEXT,
    last_instance_id TEXT,
    expected_interval_ms INTEGER NOT NULL DEFAULT 1000,
    identity_conflict INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE enrollment_tokens (
    token_hash TEXT PRIMARY KEY,
    label TEXT NOT NULL DEFAULT '',
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    used_at_ms INTEGER,
    used_by_host TEXT
);

CREATE TABLE telemetry_batches (
    batch_id TEXT PRIMARY KEY,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    collected_at_ms INTEGER NOT NULL,
    ingested_at_ms INTEGER NOT NULL,
    samples INTEGER NOT NULL,
    payload_sha256 TEXT NOT NULL
);
CREATE INDEX batches_host_time ON telemetry_batches(host_id, collected_at_ms);

CREATE TABLE samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    metric TEXT NOT NULL,
    device TEXT,
    labels_json TEXT NOT NULL DEFAULT '{}',
    unit TEXT NOT NULL,
    value REAL,
    availability TEXT NOT NULL,
    source TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    ingested_at_ms INTEGER NOT NULL,
    batch_id TEXT NOT NULL
);
CREATE INDEX samples_host_metric_time ON samples(host_id, metric, timestamp_ms);
CREATE INDEX samples_host_time ON samples(host_id, timestamp_ms);
CREATE INDEX samples_batch ON samples(batch_id);

CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    ingested_at_ms INTEGER NOT NULL,
    device TEXT,
    message TEXT NOT NULL,
    details_json TEXT NOT NULL DEFAULT '{}',
    batch_id TEXT NOT NULL
);
CREATE INDEX events_host_time ON events(host_id, timestamp_ms);

CREATE TABLE anomalies (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    metric TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    value REAL NOT NULL,
    expected REAL NOT NULL,
    deviation REAL NOT NULL,
    method TEXT NOT NULL,
    batch_id TEXT NOT NULL
);
CREATE INDEX anomalies_host_time ON anomalies(host_id, timestamp_ms);

CREATE TABLE collector_health (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    collector TEXT NOT NULL,
    availability TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    errors INTEGER NOT NULL DEFAULT 0,
    timestamp_ms INTEGER NOT NULL,
    batch_id TEXT NOT NULL
);
CREATE INDEX health_host_time ON collector_health(host_id, timestamp_ms);

CREATE TABLE heartbeats (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    instance_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    sent_at_ms INTEGER NOT NULL,
    received_at_ms INTEGER NOT NULL,
    spool_batches INTEGER NOT NULL,
    spool_bytes INTEGER NOT NULL,
    dropped_batches INTEGER NOT NULL
);
CREATE INDEX heartbeats_host ON heartbeats(host_id, id);

CREATE TABLE agent_status (
    host_id TEXT PRIMARY KEY REFERENCES hosts(host_id) ON DELETE CASCADE,
    instance_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    agent_version TEXT NOT NULL,
    uptime_s INTEGER NOT NULL,
    cpu_percent REAL,
    rss_bytes INTEGER,
    spool_batches INTEGER NOT NULL,
    spool_bytes INTEGER NOT NULL,
    sent_batches INTEGER NOT NULL,
    retried_batches INTEGER NOT NULL,
    dropped_batches INTEGER NOT NULL,
    last_error TEXT,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE containers (
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    container_id TEXT NOT NULL,
    name TEXT NOT NULL,
    image TEXT NOT NULL,
    state TEXT NOT NULL,
    health TEXT,
    restart_count INTEGER NOT NULL DEFAULT 0,
    started_at_ms INTEGER,
    cpu_percent REAL,
    memory_bytes INTEGER,
    memory_limit_bytes INTEGER,
    network_rx_bytes INTEGER,
    network_tx_bytes INTEGER,
    block_read_bytes INTEGER,
    block_write_bytes INTEGER,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (host_id, container_id)
);

CREATE TABLE services (
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    unit TEXT NOT NULL,
    load_state TEXT NOT NULL,
    active_state TEXT NOT NULL,
    sub_state TEXT NOT NULL,
    active_enter_ms INTEGER,
    inactive_enter_ms INTEGER,
    main_pid INTEGER,
    memory_bytes INTEGER,
    cpu_nanoseconds INTEGER,
    n_restarts INTEGER,
    failed INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (host_id, unit)
);

CREATE TABLE service_checks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    target TEXT NOT NULL,
    ok INTEGER NOT NULL,
    latency_ms INTEGER,
    status_code INTEGER,
    detail TEXT NOT NULL DEFAULT '',
    checked_at_ms INTEGER NOT NULL
);
CREATE INDEX service_checks_host ON service_checks(host_id, name, id);

CREATE TABLE infrastructure_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT REFERENCES hosts(host_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    message TEXT NOT NULL,
    details_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE alert_rules (
    rule_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    scope_kind TEXT NOT NULL DEFAULT 'host',
    scope_value TEXT NOT NULL DEFAULT '',
    metric TEXT NOT NULL,
    comparison TEXT NOT NULL,
    threshold REAL NOT NULL,
    min_duration_ms INTEGER NOT NULL DEFAULT 0,
    hysteresis REAL NOT NULL DEFAULT 0,
    cooldown_ms INTEGER NOT NULL DEFAULT 0,
    severity TEXT NOT NULL DEFAULT 'warning',
    description TEXT NOT NULL DEFAULT '',
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE alert_state (
    rule_id TEXT NOT NULL REFERENCES alert_rules(rule_id) ON DELETE CASCADE,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    since_ms INTEGER NOT NULL,
    last_value REAL,
    last_fired_ms INTEGER,
    PRIMARY KEY (rule_id, host_id)
);

CREATE TABLE alert_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_id TEXT NOT NULL,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    severity TEXT NOT NULL,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    value REAL,
    threshold REAL,
    message TEXT NOT NULL,
    acknowledged_at_ms INTEGER,
    silenced_until_ms INTEGER,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX alert_events_host ON alert_events(host_id, started_at_ms);

CREATE TABLE maintenance_windows (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_kind TEXT NOT NULL,
    scope_value TEXT NOT NULL,
    starts_at_ms INTEGER NOT NULL,
    ends_at_ms INTEGER NOT NULL,
    reason TEXT NOT NULL DEFAULT ''
);

CREATE TABLE notification_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alert_event_id INTEGER NOT NULL,
    channel TEXT NOT NULL,
    destination TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    last_attempt_ms INTEGER,
    error TEXT
);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE benchmark_requests (
    request_id TEXT PRIMARY KEY,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    workload TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    threads INTEGER NOT NULL,
    storage_file_bytes INTEGER NOT NULL DEFAULT 0,
    nonce TEXT NOT NULL UNIQUE,
    issued_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','completed','failed','rejected','cancelled','expired')),
    result_json TEXT,
    error TEXT,
    completed_at_ms INTEGER
);
CREATE INDEX benchmark_requests_host ON benchmark_requests(host_id, status, issued_at_ms);
"#;

const SCHEMA_V3: &str = r#"
CREATE TABLE benchmark_requests_v3 (
    request_id TEXT PRIMARY KEY,
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    workload TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    threads INTEGER NOT NULL,
    storage_file_bytes INTEGER NOT NULL DEFAULT 0,
    nonce TEXT NOT NULL UNIQUE,
    issued_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','running','completed','failed','rejected','cancelled','expired','interrupted')),
    result_json TEXT,
    error TEXT,
    completed_at_ms INTEGER,
    started_at_ms INTEGER,
    updated_at_ms INTEGER
);
INSERT INTO benchmark_requests_v3
    (request_id, host_id, workload, duration_ms, threads, storage_file_bytes, nonce,
     issued_at_ms, expires_at_ms, status, result_json, error, completed_at_ms)
SELECT request_id, host_id, workload, duration_ms, threads, storage_file_bytes, nonce,
       issued_at_ms, expires_at_ms, status, result_json, error, completed_at_ms
FROM benchmark_requests;
DROP TABLE benchmark_requests;
ALTER TABLE benchmark_requests_v3 RENAME TO benchmark_requests;
CREATE INDEX benchmark_requests_host ON benchmark_requests(host_id, status, issued_at_ms);
"#;

/// Docker's container list has no restart count, so the column must accept an
/// unknown value; `NOT NULL` rejected every batch that carried containers.
/// Also clears identity conflicts recorded by the previous detection rule.
const SCHEMA_V4: &str = r#"
CREATE TABLE containers_v4 (
    host_id TEXT NOT NULL REFERENCES hosts(host_id) ON DELETE CASCADE,
    container_id TEXT NOT NULL,
    name TEXT NOT NULL,
    image TEXT NOT NULL,
    state TEXT NOT NULL,
    health TEXT,
    restart_count INTEGER,
    started_at_ms INTEGER,
    cpu_percent REAL,
    memory_bytes INTEGER,
    memory_limit_bytes INTEGER,
    network_rx_bytes INTEGER,
    network_tx_bytes INTEGER,
    block_read_bytes INTEGER,
    block_write_bytes INTEGER,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (host_id, container_id)
);
INSERT INTO containers_v4
SELECT host_id, container_id, name, image, state, health, restart_count, started_at_ms,
       cpu_percent, memory_bytes, memory_limit_bytes, network_rx_bytes, network_tx_bytes,
       block_read_bytes, block_write_bytes, updated_at_ms
FROM containers;
DROP TABLE containers;
ALTER TABLE containers_v4 RENAME TO containers;
-- Earlier releases set this flag on every agent restart. A real conflict is
-- detected again within two heartbeats.
UPDATE hosts SET identity_conflict = 0;
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::protocol::{EventSeverity, HostEvent, MetricSample, TelemetryBatch};
    use crate::model::availability::Availability;
    use std::collections::BTreeMap;

    const HOST_A: &str = "h_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HOST_B: &str = "h_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn registration(name: &str) -> HostRegistration {
        HostRegistration {
            display_name: name.into(),
            description: "test".into(),
            group: "lab".into(),
            environment: "test".into(),
            role: "server".into(),
            tags: vec!["edge".into()],
            os: "Linux".into(),
            kernel: "6.0".into(),
            architecture: "x86_64".into(),
            agent_version: "0.9.0".into(),
            capabilities: vec!["cpu".into()],
        }
    }

    fn add_host(storage: &FleetStorage, host_id: &str, name: &str) {
        storage
            .upsert_host(&registration(name), host_id, 1, 1_000)
            .unwrap();
    }

    fn batch(id: &str, host_id: &str, sequence: u64, timestamp: u64) -> TelemetryBatch {
        TelemetryBatch {
            batch_id: id.into(),
            host_id: host_id.into(),
            agent_instance_id: "i_1".into(),
            session_id: "s_1".into(),
            boot_id: "boot-1".into(),
            sequence,
            collected_at_ms: timestamp,
            samples: vec![MetricSample {
                metric: "cpu.utilization".into(),
                device: None,
                labels: BTreeMap::new(),
                unit: "percent".into(),
                value: Some(10.0 + sequence as f64),
                availability: Availability::Available,
                source: "proc.stat".into(),
                timestamp_ms: timestamp,
            }],
            events: vec![HostEvent {
                kind: "test".into(),
                severity: EventSeverity::Info,
                timestamp_ms: timestamp,
                device: None,
                message: "event".into(),
                details: BTreeMap::new(),
            }],
            anomalies: Vec::new(),
            collector_health: Vec::new(),
            containers: Vec::new(),
            services: Vec::new(),
            service_checks: Vec::new(),
        }
    }

    #[test]
    fn schema_migrates_to_current_version() {
        let storage = FleetStorage::in_memory().unwrap();
        assert_eq!(storage.schema_version(), SCHEMA_VERSION);
        storage.integrity_check().unwrap();
        storage.migrate().unwrap();
    }

    #[test]
    fn version_one_database_is_migrated_without_data_loss() {
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path().join("fleet.db");
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            connection.execute_batch(SCHEMA_V1).unwrap();
            connection.pragma_update(None, "user_version", 1).unwrap();
            connection
                .execute(
                    "INSERT INTO hosts (host_id, display_name, enrolled_at_ms)
                     VALUES (?1, 'legacy', 1000)",
                    params![HOST_A],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO containers (host_id, container_id, name, image, state,
                        restart_count, updated_at_ms)
                     VALUES (?1, 'aa', 'web', 'nginx', 'running', 3, 1000)",
                    params![HOST_A],
                )
                .unwrap();
        }
        let storage = FleetStorage::open(&path).unwrap();
        assert_eq!(storage.schema_version(), SCHEMA_VERSION);
        let containers = storage.containers(HOST_A).unwrap();
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].restart_count, Some(3));
        assert_eq!(
            storage.host(HOST_A).unwrap().unwrap().display_name,
            "legacy"
        );
        storage.integrity_check().unwrap();
    }

    #[test]
    fn hosts_round_trip_and_are_searchable() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        add_host(&storage, HOST_B, "beta");
        assert_eq!(storage.hosts(10, None).unwrap().len(), 2);
        let found = storage.hosts(10, Some("alp")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].display_name, "alpha");
        assert_eq!(found[0].tags, vec!["edge".to_string()]);
        // LIKE wildcards in user input are escaped.
        assert!(storage.hosts(10, Some("%")).unwrap().is_empty());
    }

    #[test]
    fn enrollment_tokens_are_single_use_and_expire() {
        let storage = FleetStorage::in_memory().unwrap();
        storage
            .create_enrollment_token("hash-a", "first", 1_000, 2_000)
            .unwrap();
        assert!(
            storage
                .consume_enrollment_token("hash-a", HOST_A, 1_500)
                .unwrap()
        );
        assert!(
            !storage
                .consume_enrollment_token("hash-a", HOST_B, 1_600)
                .unwrap()
        );
        storage
            .create_enrollment_token("hash-b", "expired", 1_000, 1_100)
            .unwrap();
        assert!(
            !storage
                .consume_enrollment_token("hash-b", HOST_A, 2_000)
                .unwrap()
        );
        assert!(
            !storage
                .consume_enrollment_token("unknown", HOST_A, 1_500)
                .unwrap()
        );
    }

    #[test]
    fn duplicate_batches_are_not_stored_twice() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        let batch = batch("b_1", HOST_A, 1, 1_000);
        assert_eq!(
            storage.ingest_batch(&batch, "hash", 1_100).unwrap(),
            IngestOutcome::Accepted { samples: 1 }
        );
        assert_eq!(
            storage.ingest_batch(&batch, "hash", 1_200).unwrap(),
            IngestOutcome::Duplicate
        );
        assert_eq!(
            storage
                .query_samples(&SampleQuery {
                    host_id: HOST_A.into(),
                    limit: 10,
                    ..Default::default()
                })
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn hosts_are_strictly_isolated() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        add_host(&storage, HOST_B, "beta");
        storage
            .ingest_batch(&batch("b_a", HOST_A, 1, 1_000), "h", 1_100)
            .unwrap();
        storage
            .ingest_batch(&batch("b_b", HOST_B, 1, 1_000), "h", 1_100)
            .unwrap();
        let query = |host: &str| SampleQuery {
            host_id: host.into(),
            limit: 100,
            ..Default::default()
        };
        assert_eq!(storage.query_samples(&query(HOST_A)).unwrap().len(), 1);
        assert_eq!(storage.query_samples(&query(HOST_B)).unwrap().len(), 1);
        storage.remove_host(HOST_A).unwrap();
        assert!(storage.query_samples(&query(HOST_A)).unwrap().is_empty());
        assert_eq!(storage.query_samples(&query(HOST_B)).unwrap().len(), 1);
    }

    #[test]
    fn benchmark_requests_are_host_scoped_and_completed_once() {
        use crate::fleet::protocol::BenchmarkJob;
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        add_host(&storage, HOST_B, "beta");
        let now = now_ms();
        let job = BenchmarkJob {
            request_id: "req_1".into(),
            workload: "cpu_integer".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            issued_at_ms: now,
            expires_at_ms: now + 60_000,
            nonce: "nonce_1".into(),
        };
        assert!(storage.enqueue_benchmark_request(HOST_A, &job).unwrap());
        assert!(!storage.enqueue_benchmark_request(HOST_A, &job).unwrap());
        assert_eq!(
            storage.pending_benchmark(HOST_A, now).unwrap(),
            Some(job.clone())
        );
        assert_eq!(storage.pending_benchmark(HOST_B, now).unwrap(), None);
        // The wrong host cannot complete the request.
        assert!(
            !storage
                .complete_benchmark_request("req_1", HOST_B, "completed", None, None, now + 1)
                .unwrap()
        );
        assert!(
            storage
                .complete_benchmark_request("req_1", HOST_A, "completed", Some("{}"), None, now + 2)
                .unwrap()
        );
        assert_eq!(storage.pending_benchmark(HOST_A, now).unwrap(), None);
        assert!(
            !storage
                .complete_benchmark_request("req_1", HOST_A, "completed", None, None, now + 3)
                .unwrap()
        );
        let rows = storage.benchmark_requests(Some(HOST_A), 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "completed");

        // Expired requests are not handed out and can be marked expired.
        let expired = BenchmarkJob {
            request_id: "req_2".into(),
            nonce: "nonce_2".into(),
            issued_at_ms: now - 10_000,
            expires_at_ms: now - 1,
            ..job
        };
        storage.enqueue_benchmark_request(HOST_A, &expired).unwrap();
        assert_eq!(storage.pending_benchmark(HOST_A, now).unwrap(), None);
        assert!(storage.expire_benchmark_requests(now).unwrap() >= 1);
        let rows = storage.benchmark_requests(Some(HOST_A), 10).unwrap();
        assert_eq!(
            rows.iter()
                .find(|row| row.request_id == "req_2")
                .unwrap()
                .status,
            "expired"
        );
    }

    #[test]
    fn benchmark_running_and_interrupted_states_are_explicit() {
        use crate::fleet::protocol::BenchmarkJob;
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        let now = now_ms();
        let job = BenchmarkJob {
            request_id: "req_run".into(),
            workload: "cpu_integer".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            issued_at_ms: now,
            expires_at_ms: now + 60_000,
            nonce: "nonce_run".into(),
        };
        storage.enqueue_benchmark_request(HOST_A, &job).unwrap();
        assert!(
            storage
                .mark_benchmark_running("req_run", HOST_A, now + 1)
                .unwrap()
        );
        // A second start is refused, preventing duplicate execution.
        assert!(
            !storage
                .mark_benchmark_running("req_run", HOST_A, now + 2)
                .unwrap()
        );
        assert_eq!(storage.pending_benchmark(HOST_A, now + 3).unwrap(), None);
        // Running work cannot be cancelled, only interrupted.
        assert!(
            !storage
                .cancel_benchmark_request("req_run", now + 4)
                .unwrap()
        );
        assert!(
            storage
                .interrupt_benchmark_request("req_run", HOST_A, "agent restarted", now + 5)
                .unwrap()
        );
        let rows = storage.benchmark_requests(Some(HOST_A), 10).unwrap();
        assert_eq!(rows[0].status, "interrupted");
        assert_eq!(rows[0].started_at_ms, Some(now + 1));
        assert_eq!(rows[0].error.as_deref(), Some("agent restarted"));

        // Stale running rows are recovered by the collector.
        let second = BenchmarkJob {
            request_id: "req_stale".into(),
            nonce: "nonce_stale".into(),
            ..job
        };
        storage.enqueue_benchmark_request(HOST_A, &second).unwrap();
        storage
            .mark_benchmark_running("req_stale", HOST_A, now)
            .unwrap();
        assert!(
            storage
                .interrupt_stale_running(now + 10_000_000, 60_000)
                .unwrap()
                >= 1
        );
    }

    #[test]
    fn unregistered_host_cannot_submit() {
        let storage = FleetStorage::in_memory().unwrap();
        assert!(matches!(
            storage.ingest_batch(&batch("b_1", HOST_A, 1, 1_000), "h", 1_100),
            Err(FleetStorageError::HostNotFound(_))
        ));
    }

    #[test]
    fn revoked_host_cannot_submit_and_registration_does_not_revive_it() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        assert!(storage.revoke_host(HOST_A, 2_000).unwrap());
        assert!(matches!(
            storage.ingest_batch(&batch("b_1", HOST_A, 1, 1_000), "h", 1_100),
            Err(FleetStorageError::HostNotFound(_))
        ));
        assert!(
            storage
                .upsert_host(&registration("alpha"), HOST_A, 1, 2_100)
                .is_err()
        );
        assert_eq!(
            storage.host(HOST_A).unwrap().unwrap().status,
            HostStatus::Revoked
        );
    }

    #[test]
    fn latest_power_keeps_the_newest_state_of_every_source() {
        let storage = FleetStorage::in_memory().unwrap();
        storage
            .upsert_host(&registration("a"), HOST_A, 1, 0)
            .unwrap();
        let power = |metric: &str, device: &str, value: Option<f64>, state: Availability| {
            let mut sample = batch("x", HOST_A, 1, 0).samples.remove(0);
            sample.metric = metric.into();
            sample.device = Some(device.into());
            sample.unit = "watts".into();
            sample.value = value;
            sample.availability = state;
            sample
        };
        let ingest = |sequence: u64, at_ms: u64, samples: Vec<MetricSample>| {
            let mut batch = batch(&format!("b_{sequence}"), HOST_A, sequence, at_ms);
            batch.samples = samples;
            for sample in &mut batch.samples {
                sample.timestamp_ms = at_ms;
            }
            storage.ingest_batch(&batch, "hash", at_ms).unwrap();
        };
        let ok = Availability::Available;
        ingest(
            1,
            1_000,
            vec![power("battery.power_watts", "BAT0", Some(5.0), ok)],
        );
        ingest(
            2,
            50_000,
            vec![
                power("gpu.power_watts", "card0", Some(30.0), ok),
                power("gpu.power_watts", "card1", Some(9.0), ok),
            ],
        );
        ingest(
            3,
            60_000,
            vec![
                power("gpu.power_watts", "card0", Some(40.0), ok),
                power("gpu.power_watts", "card1", None, Availability::Stale),
                power(
                    "power.average_watts",
                    "intel-rapl:0",
                    None,
                    Availability::PermissionRestricted,
                ),
            ],
        );
        let readings = storage.latest_power(HOST_A, 10_000).unwrap();
        let seen: Vec<_> = readings
            .iter()
            .map(|one| {
                (
                    one.device.as_deref().unwrap(),
                    one.watts,
                    one.availability.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("card0", Some(40.0), "available"),
                ("card1", None, "stale"),
                ("intel-rapl:0", None, "permission_restricted"),
            ]
        );
        assert!(storage.latest_power(HOST_B, 0).unwrap().is_empty());
    }

    #[test]
    fn availability_distinguishes_states() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        add_host(&storage, HOST_B, "beta");
        assert_eq!(
            storage
                .availability(HOST_A, 10_000, 15_000, 60_000)
                .unwrap(),
            AgentAvailability::Unknown
        );
        storage.mark_seen(HOST_A, 10_000).unwrap();
        assert_eq!(
            storage
                .availability(HOST_A, 12_000, 15_000, 60_000)
                .unwrap(),
            AgentAvailability::Online
        );
        assert_eq!(
            storage
                .availability(HOST_A, 30_000, 15_000, 60_000)
                .unwrap(),
            AgentAvailability::Delayed
        );
        assert_eq!(
            storage
                .availability(HOST_A, 100_000, 15_000, 60_000)
                .unwrap(),
            AgentAvailability::TemporarilyDisconnected
        );
        assert_eq!(
            storage
                .availability(HOST_A, 200_000, 15_000, 60_000)
                .unwrap(),
            AgentAvailability::Unreachable
        );
        storage.revoke_host(HOST_B, 1).unwrap();
        assert_eq!(
            storage
                .availability(HOST_B, 200_000, 15_000, 60_000)
                .unwrap(),
            AgentAvailability::Revoked
        );
    }

    #[test]
    fn host_summaries_attribute_counts_per_host() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        add_host(&storage, HOST_B, "beta");
        storage
            .ingest_batch(&batch("b_a1", HOST_A, 1, 1_000), "h", 1_100)
            .unwrap();
        for sequence in 1..=3 {
            storage
                .ingest_batch(
                    &batch(
                        &format!("b_b{sequence}"),
                        HOST_B,
                        sequence,
                        1_000 + sequence,
                    ),
                    "h",
                    1_100,
                )
                .unwrap();
        }
        let summaries = storage.host_summaries(2_000, 15_000, 60_000).unwrap();
        let find = |id: &str| {
            summaries
                .iter()
                .find(|summary| summary.host.host_id == id)
                .unwrap()
        };
        assert_eq!(find(HOST_A).samples, 1);
        assert_eq!(find(HOST_A).events, 1);
        assert_eq!(find(HOST_B).samples, 3);
        assert_eq!(find(HOST_B).events, 3);
        assert_eq!(find(HOST_B).open_alerts, 0);
        assert_eq!(find(HOST_B).containers, 0);
        assert_eq!(find(HOST_B).failed_services, 0);
    }

    fn heartbeat(storage: &FleetStorage, instance: &str, boot: &str) -> bool {
        storage.note_agent_instance(HOST_A, instance, boot).unwrap();
        storage
            .record_heartbeat(HOST_A, instance, "s_1", 1_000, 1_000, 0, 0, 0)
            .unwrap();
        storage.host(HOST_A).unwrap().unwrap().identity_conflict
    }

    #[test]
    fn restarts_and_reboots_are_not_identity_conflicts() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        assert!(!heartbeat(&storage, "i_1", "boot-1"));
        assert!(!heartbeat(&storage, "i_1", "boot-1"));
        assert!(!heartbeat(&storage, "i_2", "boot-1"), "agent restart");
        assert!(!heartbeat(&storage, "i_3", "boot-2"), "reboot");
    }

    #[test]
    fn concurrent_instances_are_flagged_until_the_key_is_replaced() {
        for clone_boot in ["boot-1", "boot-2"] {
            let storage = FleetStorage::in_memory().unwrap();
            add_host(&storage, HOST_A, "alpha");
            assert!(!heartbeat(&storage, "i_1", "boot-1"));
            assert!(!heartbeat(&storage, "i_2", clone_boot));
            assert!(heartbeat(&storage, "i_1", "boot-1"), "{clone_boot}");
            assert!(heartbeat(&storage, "i_3", "boot-3"), "the flag stays set");

            add_host(&storage, HOST_A, "alpha");
            assert!(!heartbeat(&storage, "i_4", "boot-3"), "enrolled again");
        }
    }

    #[test]
    fn inventory_is_stored_on_change_and_survives_retention() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        let mut inventory = HostInventory {
            host_id: HOST_A.into(),
            agent_instance_id: "i_1".into(),
            session_id: "s_1".into(),
            collected_at_ms: 1,
            cpu_model: Some("cpu".into()),
            cpu_cores: 4,
            cpu_threads: 8,
            memory_total_bytes: 1024,
            os: None,
            kernel: Some("6.0".into()),
            architecture: "x86_64".into(),
            virtualization: None,
            gpu_names: Vec::new(),
            disk_names: Vec::new(),
            network_interfaces: Vec::new(),
            capabilities: Vec::new(),
        };
        let reports = |storage: &FleetStorage| -> Vec<String> {
            let connection = storage.connection();
            let mut statement = connection
                .prepare(
                    "SELECT details_json FROM infrastructure_events
                     WHERE kind = 'inventory_report' ORDER BY id",
                )
                .unwrap();
            let rows = statement.query_map([], |row| row.get(0)).unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        storage.record_inventory(&inventory, 1_000).unwrap();
        storage.record_inventory(&inventory, 2_000).unwrap();
        assert_eq!(reports(&storage).len(), 1);
        inventory.kernel = Some("6.1".into());
        storage.record_inventory(&inventory, 3_000).unwrap();
        assert_eq!(reports(&storage).len(), 2);

        storage.delete_telemetry_before(10_000).unwrap();
        let kept = reports(&storage);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].contains("6.1"));
    }

    #[test]
    fn summaries_and_retention_work() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        storage
            .ingest_batch(&batch("b_1", HOST_A, 1, 1_000), "h", 1_100)
            .unwrap();
        let summaries = storage.host_summaries(1_200, 15_000, 60_000).unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].samples, 1);
        let removed = storage
            .apply_retention(1, 10 * 24 * 60 * 60 * 1000)
            .unwrap();
        assert!(removed >= 1);
    }

    #[test]
    fn storage_limit_drops_the_oldest_history_first() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        let now = 100 * DAY_MS;
        for day in 0..40u64 {
            let at = now - day * DAY_MS;
            let mut entry = batch(&format!("b_{day}"), HOST_A, day + 1, at);
            let sample = entry.samples[0].clone();
            entry.samples = vec![sample; 200];
            storage.ingest_batch(&entry, "h", at).unwrap();
        }
        let count = || storage.host_summaries(now, 1, 2).unwrap()[0].samples;
        assert_eq!(count(), 40 * 200);

        // Within the limit nothing is removed.
        assert_eq!(storage.enforce_storage_limit(u64::MAX, 30, now).unwrap(), 0);
        let limit = storage.live_bytes().unwrap() / 2;
        assert!(storage.enforce_storage_limit(limit, 30, now).unwrap() > 0);
        assert!(storage.live_bytes().unwrap() <= limit);
        assert!(count() > 0, "recent history is kept");
        let oldest = storage
            .query_samples(&SampleQuery {
                host_id: HOST_A.into(),
                limit: 1,
                ..Default::default()
            })
            .unwrap()[0]
            .timestamp_ms;
        assert!(oldest > now - 30 * DAY_MS);

        // An unreachable limit still keeps the most recent hour.
        storage.enforce_storage_limit(0, 30, now).unwrap();
        assert_eq!(count(), 200);
    }

    #[test]
    fn repeated_service_check_results_are_stored_once() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        for (index, checked_at_ms) in [1_000, 1_000, 1_000, 16_000].into_iter().enumerate() {
            let sequence = index as u64 + 1;
            let mut entry = batch(&format!("b_{index}"), HOST_A, sequence, 1_000 * sequence);
            entry.service_checks = vec![ServiceCheckObservation {
                name: "api".into(),
                target: "tcp://127.0.0.1:1".into(),
                ok: true,
                latency_ms: Some(1),
                status_code: None,
                detail: "ok".into(),
                checked_at_ms,
            }];
            storage.ingest_batch(&entry, "h", 20_000).unwrap();
        }
        let stored: i64 = storage
            .connection()
            .query_row("SELECT COUNT(*) FROM service_checks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(stored, 2);
    }

    #[test]
    fn stopped_containers_disappear_from_the_current_state() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        let container = |id: &str| ContainerObservation {
            container_id: id.into(),
            name: id.into(),
            image: "image".into(),
            state: "running".into(),
            health: None,
            restart_count: None,
            started_at_ms: None,
            cpu_percent: None,
            memory_bytes: None,
            memory_limit_bytes: None,
            network_rx_bytes: None,
            network_tx_bytes: None,
            block_read_bytes: None,
            block_write_bytes: None,
            observed_at_ms: 1_000,
        };
        let mut first = batch("b_1", HOST_A, 1, 1_000);
        first.containers = vec![container("aa"), container("bb")];
        storage.ingest_batch(&first, "h", 1_100).unwrap();
        let mut second = batch("b_2", HOST_A, 2, 2_000);
        second.containers = vec![container("bb")];
        storage.ingest_batch(&second, "h", 2_100).unwrap();
        let remaining = storage.containers(HOST_A).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].container_id, "bb");
        assert_eq!(remaining[0].restart_count, None, "unknown is not zero");

        // A batch without container data says nothing about containers.
        storage
            .ingest_batch(&batch("b_3", HOST_A, 3, 3_000), "h", 3_100)
            .unwrap();
        assert_eq!(storage.containers(HOST_A).unwrap().len(), 1);
    }

    #[test]
    fn metric_summary_is_exact_for_stored_samples() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        for (index, value) in [4.0, 8.0].into_iter().enumerate() {
            let mut b = batch(
                &format!("b_{index}"),
                HOST_A,
                index as u64 + 1,
                1_000 + index as u64,
            );
            b.samples[0].value = Some(value);
            b.samples[0].timestamp_ms = 1_000 + index as u64;
            storage.ingest_batch(&b, "h", 2_000).unwrap();
        }
        let summary = storage
            .metric_summary(HOST_A, "cpu.utilization", 0, 10_000)
            .unwrap();
        assert_eq!(summary.count, 2);
        assert_eq!(summary.mean, Some(6.0));
        assert_eq!(summary.min, Some(4.0));
        assert_eq!(summary.max, Some(8.0));
    }

    #[test]
    fn oversized_strings_are_rejected_before_storage() {
        let storage = FleetStorage::in_memory().unwrap();
        add_host(&storage, HOST_A, "alpha");
        let mut b = batch("b_1", HOST_A, 1, 1_000);
        b.samples[0].metric = "x".repeat(97);
        let frame = crate::fleet::protocol::ClientFrame {
            protocol: 1,
            request_id: "r".into(),
            sent_at_ms: 1,
            auth: None,
            message: crate::fleet::protocol::ClientMessage::Telemetry(b),
        };
        assert!(frame.validate().is_err());
    }
}
