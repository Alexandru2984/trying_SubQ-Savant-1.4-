//! Explicit local profile backup and isolated restoration.
//!
//! A backup is a directory containing a versioned manifest, the settings file
//! and a *consistent* SQLite copy (made with SQLite's online backup API, not a
//! file copy of a live database). Every payload file is verified by SHA-256
//! before restoration. Restoration refuses to touch the active profile and
//! refuses a non-empty target.

use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const BACKUP_FORMAT: &str = "hardwarescope.profile-backup";
pub const BACKUP_VERSION: u32 = 1;
pub const MANIFEST_NAME: &str = "manifest.json";
pub const SETTINGS_NAME: &str = "settings.json";
pub const DATABASE_NAME: &str = "hardwarescope.sqlite3";

pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_DATABASE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("malformed manifest: {0}")]
    Manifest(String),
    #[error("unsupported backup version {0}")]
    UnsupportedVersion(u32),
    #[error("unsupported backup format {0:?}")]
    UnsupportedFormat(String),
    #[error("backup file {name} failed integrity verification")]
    Integrity { name: String },
    #[error("backup file {name} is larger than allowed")]
    TooLarge { name: String },
    #[error("backup contains an unexpected entry {0:?}")]
    UnexpectedEntry(String),
    #[error("the destination already contains data; refusing to overwrite")]
    DestinationNotEmpty,
    #[error("refusing to restore into the active profile")]
    ActiveProfile,
    #[error("the backup has no restorable payload")]
    EmptyBackup,
    #[error("backup file {name} has size {actual}, manifest declares {declared}")]
    SizeMismatch {
        name: String,
        actual: u64,
        declared: u64,
    },
    #[error("backup entry {0} is not a regular file")]
    NotRegular(String),
    #[error("backup settings are invalid: {0}")]
    InvalidSettings(String),
    #[error("backup database is invalid: {0}")]
    InvalidDatabase(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format: String,
    pub version: u32,
    pub created_at_ms: u64,
    pub app_version: String,
    pub files: Vec<BackupFile>,
}

impl BackupManifest {
    fn allowed_limit(name: &str) -> u64 {
        match name {
            SETTINGS_NAME => MAX_SETTINGS_BYTES,
            DATABASE_NAME => MAX_DATABASE_BYTES,
            _ => 0,
        }
    }

    /// Bounded validation of untrusted manifests.
    pub fn validate(&self) -> Result<(), BackupError> {
        if self.format != BACKUP_FORMAT {
            return Err(BackupError::UnsupportedFormat(self.format.clone()));
        }
        if self.version == 0 || self.version > BACKUP_VERSION {
            return Err(BackupError::UnsupportedVersion(self.version));
        }
        if self.files.len() > MAX_FILES {
            return Err(BackupError::Manifest("too many files".to_string()));
        }
        let mut seen = std::collections::HashSet::new();
        for file in &self.files {
            if Self::allowed_limit(&file.name) == 0 {
                return Err(BackupError::UnexpectedEntry(file.name.clone()));
            }
            if !seen.insert(file.name.clone()) {
                return Err(BackupError::Manifest(format!(
                    "duplicate entry {}",
                    file.name
                )));
            }
            if file.bytes > Self::allowed_limit(&file.name) {
                return Err(BackupError::TooLarge {
                    name: file.name.clone(),
                });
            }
            if file.sha256.len() != 64
                || !file
                    .sha256
                    .chars()
                    .all(|character| character.is_ascii_hexdigit())
            {
                return Err(BackupError::Manifest(format!(
                    "invalid digest for {}",
                    file.name
                )));
            }
        }
        if self.files.is_empty() {
            return Err(BackupError::EmptyBackup);
        }
        Ok(())
    }
}

fn sha256_file(path: &Path) -> Result<String, BackupError> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Consistent SQLite copy through the online backup API.
pub fn backup_database(source: &Path, destination: &Path) -> Result<(), BackupError> {
    let source_connection = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut destination_connection = Connection::open(destination)?;
    let backup = rusqlite::backup::Backup::new(&source_connection, &mut destination_connection)?;
    backup.run_to_completion(5, Duration::from_millis(50), None)?;
    Ok(())
}

/// Validate a settings file with bounded reads. Unlike the runtime loader this
/// rejects corrupt files instead of falling back to defaults.
fn validate_settings(path: &Path) -> Result<(), BackupError> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(BackupError::NotRegular(SETTINGS_NAME.to_string()));
    }
    let bytes = crate::file_io::read_regular(path, MAX_SETTINGS_BYTES).map_err(|error| {
        if error.kind() == std::io::ErrorKind::FileTooLarge {
            BackupError::TooLarge {
                name: SETTINGS_NAME.to_string(),
            }
        } else {
            error.into()
        }
    })?;
    let mut settings: crate::config::Settings = serde_json::from_slice(&bytes)
        .map_err(|error| BackupError::InvalidSettings(error.to_string()))?;
    settings.validate();
    Ok(())
}

/// Validate SQLite integrity and schema version of a restored database.
fn validate_database(path: &Path) -> Result<(), BackupError> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(BackupError::NotRegular(DATABASE_NAME.to_string()));
    }
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(BackupError::InvalidDatabase(format!(
            "integrity check: {integrity}"
        )));
    }
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 0 || version as u32 > crate::storage::SCHEMA_VERSION {
        return Err(BackupError::InvalidDatabase(format!(
            "unsupported schema version {version}"
        )));
    }
    Ok(())
}

fn staging_directory(parent: &Path, tag: &str) -> Result<PathBuf, BackupError> {
    std::fs::create_dir_all(parent)?;
    let path = parent.join(format!(
        ".hardwarescope-{tag}-{}.tmp",
        crate::export::unique_token()
    ));
    std::fs::create_dir(&path)?;
    Ok(path)
}

/// Atomically rename a fully prepared staging directory, refusing to replace
/// an existing destination (`renameat2` with `RENAME_NOREPLACE`).
fn rename_noreplace(staging: &Path, destination: &Path) -> Result<(), BackupError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;

    let from = CString::new(staging.as_os_str().as_bytes())
        .map_err(|_| BackupError::Manifest("staging path contains NUL".to_string()))?;
    let to = CString::new(destination.as_os_str().as_bytes())
        .map_err(|_| BackupError::Manifest("destination path contains NUL".to_string()))?;
    // SAFETY: both arguments are valid NUL-terminated paths for the duration
    // of the call, and renameat2 does not retain them.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EEXIST) {
        Err(BackupError::DestinationNotEmpty)
    } else if error.raw_os_error() == Some(libc::ENOSYS) {
        Err(BackupError::Manifest(
            "filesystem does not support atomic no-replace rename".to_string(),
        ))
    } else {
        Err(error.into())
    }
}

/// Publish a fully prepared staging directory atomically. The destination
/// must not exist; nothing is ever written into an existing directory.
fn publish_directory(staging: &Path, destination: &Path) -> Result<(), BackupError> {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
    }
    rename_noreplace(staging, destination)
}

/// Create a backup of a profile into a new directory.
pub fn create_backup(
    profile: &Path,
    destination: &Path,
    now_ms: u64,
) -> Result<BackupManifest, BackupError> {
    if destination.exists() {
        return Err(BackupError::DestinationNotEmpty);
    }
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let staging = staging_directory(parent, "backup")?;
    let outcome = (|| -> Result<BackupManifest, BackupError> {
        let settings_source = profile.join(SETTINGS_NAME);
        if settings_source.is_file() {
            let metadata = std::fs::metadata(&settings_source)?;
            if metadata.len() > MAX_SETTINGS_BYTES {
                return Err(BackupError::TooLarge {
                    name: SETTINGS_NAME.to_string(),
                });
            }
            std::fs::copy(&settings_source, staging.join(SETTINGS_NAME))?;
        }
        let database_source = profile.join(DATABASE_NAME);
        if database_source.is_file() {
            backup_database(&database_source, &staging.join(DATABASE_NAME))?;
        }
        let mut files = Vec::new();
        for name in [SETTINGS_NAME, DATABASE_NAME] {
            let path = staging.join(name);
            if path.is_file() {
                let bytes = std::fs::metadata(&path)?.len();
                files.push(BackupFile {
                    name: name.to_string(),
                    bytes,
                    sha256: sha256_file(&path)?,
                });
            }
        }
        if files.is_empty() {
            return Err(BackupError::EmptyBackup);
        }
        let manifest = BackupManifest {
            format: BACKUP_FORMAT.to_string(),
            version: BACKUP_VERSION,
            created_at_ms: now_ms,
            app_version: crate::VERSION.to_string(),
            files,
        };
        manifest.validate()?;
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| BackupError::Manifest(error.to_string()))?;
        std::fs::write(staging.join(MANIFEST_NAME), json)?;
        publish_directory(&staging, destination)?;
        Ok(manifest)
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    outcome
}

/// Read and validate a manifest with a hard size limit.
pub fn read_manifest(backup: &Path) -> Result<BackupManifest, BackupError> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let path = backup.join(MANIFEST_NAME);
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return Err(BackupError::NotRegular(MANIFEST_NAME.to_string()));
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(BackupError::NotRegular(MANIFEST_NAME.to_string()));
    }
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(BackupError::TooLarge {
            name: MANIFEST_NAME.to_string(),
        });
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(BackupError::TooLarge {
            name: MANIFEST_NAME.to_string(),
        });
    }
    let manifest: BackupManifest =
        serde_json::from_slice(&bytes).map_err(|error| BackupError::Manifest(error.to_string()))?;
    manifest.validate()?;
    Ok(manifest)
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Verify and restore a backup into a *new* isolated profile directory.
///
/// `active_profile` is the live profile; restoration into it is refused.
pub fn restore_backup(
    backup: &Path,
    target: &Path,
    active_profile: Option<&Path>,
) -> Result<BackupManifest, BackupError> {
    if let Some(active) = active_profile
        && absolute(target) == absolute(active)
    {
        return Err(BackupError::ActiveProfile);
    }
    if target.exists() {
        return Err(BackupError::DestinationNotEmpty);
    }
    let manifest = read_manifest(backup)?;
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let staging = staging_directory(parent, "restore")?;
    let outcome = (|| -> Result<BackupManifest, BackupError> {
        for file in &manifest.files {
            let source = backup.join(&file.name);
            let limit = BackupManifest::allowed_limit(&file.name);
            // O_NOFOLLOW rejects a symlink at open time, closing the check/use
            // race on the payload path.
            let mut source_file = match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&source)
            {
                Ok(file) => file,
                Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                    return Err(BackupError::NotRegular(file.name.clone()));
                }
                Err(error) => return Err(error.into()),
            };
            let metadata = source_file.metadata()?;
            if !metadata.is_file() {
                return Err(BackupError::NotRegular(file.name.clone()));
            }
            if metadata.len() > limit {
                return Err(BackupError::TooLarge {
                    name: file.name.clone(),
                });
            }
            if metadata.len() != file.bytes {
                return Err(BackupError::SizeMismatch {
                    name: file.name.clone(),
                    actual: metadata.len(),
                    declared: file.bytes,
                });
            }
            let staged = staging.join(&file.name);
            let mut destination = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staged)?;
            let copied =
                std::io::copy(&mut source_file.by_ref().take(limit + 1), &mut destination)?;
            if copied != file.bytes {
                return Err(BackupError::SizeMismatch {
                    name: file.name.clone(),
                    actual: copied,
                    declared: file.bytes,
                });
            }
            if sha256_file(&staged)? != file.sha256 {
                return Err(BackupError::Integrity {
                    name: file.name.clone(),
                });
            }
        }
        if manifest.files.iter().any(|file| file.name == SETTINGS_NAME) {
            validate_settings(&staging.join(SETTINGS_NAME))?;
        }
        if manifest.files.iter().any(|file| file.name == DATABASE_NAME) {
            validate_database(&staging.join(DATABASE_NAME))?;
        }
        publish_directory(&staging, target)?;
        Ok(manifest)
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    outcome
}

/// Read-only verification of a backup directory.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BackupInspection {
    pub manifest: BackupManifest,
    pub database_schema_version: Option<u32>,
}

/// Verify a backup without writing anything: manifest bounds, payload sizes and
/// SHA-256 digests, settings validity and database integrity/schema.
///
/// This is the inspection/dry-run counterpart of [`restore_backup`]. It proves
/// content integrity, not authenticity or factual correctness.
pub fn inspect_backup(backup: &Path) -> Result<BackupInspection, BackupError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let manifest = read_manifest(backup)?;
    for file in &manifest.files {
        let path = backup.join(&file.name);
        let limit = BackupManifest::allowed_limit(&file.name);
        let mut source = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(source) => source,
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(BackupError::NotRegular(file.name.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        let metadata = source.metadata()?;
        if !metadata.is_file() {
            return Err(BackupError::NotRegular(file.name.clone()));
        }
        if metadata.len() > limit {
            return Err(BackupError::TooLarge {
                name: file.name.clone(),
            });
        }
        if metadata.len() != file.bytes {
            return Err(BackupError::SizeMismatch {
                name: file.name.clone(),
                actual: metadata.len(),
                declared: file.bytes,
            });
        }
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > file.bytes {
                return Err(BackupError::SizeMismatch {
                    name: file.name.clone(),
                    actual: total,
                    declared: file.bytes,
                });
            }
            hasher.update(&buffer[..read]);
        }
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if digest != file.sha256 {
            return Err(BackupError::Integrity {
                name: file.name.clone(),
            });
        }
    }
    if manifest.files.iter().any(|file| file.name == SETTINGS_NAME) {
        validate_settings(&backup.join(SETTINGS_NAME))?;
    }
    let mut database_schema_version = None;
    if manifest.files.iter().any(|file| file.name == DATABASE_NAME) {
        let path = backup.join(DATABASE_NAME);
        validate_database(&path)?;
        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        database_schema_version = u32::try_from(version).ok();
    }
    Ok(BackupInspection {
        manifest,
        database_schema_version,
    })
}

/// Verify everything a restore would need, without writing anything.
///
/// Applies the same target guards as [`restore_backup`] (never the active
/// profile, never an existing destination) and then verifies the backup
/// payload. Use this for a dry run or an operator preview.
pub fn verify_restore(
    backup: &Path,
    target: &Path,
    active_profile: Option<&Path>,
) -> Result<BackupInspection, BackupError> {
    if let Some(active) = active_profile
        && absolute(target) == absolute(active)
    {
        return Err(BackupError::ActiveProfile);
    }
    if target.exists() {
        return Err(BackupError::DestinationNotEmpty);
    }
    inspect_backup(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::storage::{SampleRow, SessionStatus, Storage};

    fn synthetic_profile(dir: &Path, samples: u64) -> PathBuf {
        let profile = dir.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        Settings::default()
            .save_to(&profile.join(SETTINGS_NAME))
            .unwrap();
        let mut storage = Storage::open(&profile.join(DATABASE_NAME)).unwrap();
        let id = storage
            .start_session("kept recording", 1_000, 1000)
            .unwrap();
        let rows: Vec<SampleRow> = (0..samples)
            .map(|index| SampleRow {
                metric_id: "cpu.usage".to_string(),
                timestamp_ms: index,
                value: Some(index as f64),
            })
            .collect();
        storage.insert_samples(id, &rows).unwrap();
        storage
            .finish_session(id, SessionStatus::Completed, 2_000)
            .unwrap();
        storage
            .save_benchmark(1, "cpu_integer", "{}", "{\"throughput\":1.0}")
            .unwrap();
        profile
    }

    #[test]
    fn backup_and_isolated_restore_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 50);
        let backup = dir.path().join("backup");
        let manifest = create_backup(&profile, &backup, 123).unwrap();
        assert_eq!(manifest.version, BACKUP_VERSION);
        assert_eq!(manifest.files.len(), 2);
        assert!(manifest.files.iter().all(|file| file.sha256.len() == 64));

        let restored = dir.path().join("restored");
        let read = restore_backup(&backup, &restored, Some(&profile)).unwrap();
        assert_eq!(read, manifest);
        let settings = Settings::load_from(&restored.join(SETTINGS_NAME));
        assert_eq!(settings.language, Settings::default().language);
        let storage = Storage::open_read_only(&restored.join(DATABASE_NAME)).unwrap();
        let sessions = storage.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].sample_count, 50);
        assert_eq!(storage.benchmarks().unwrap().len(), 1);
        // Original profile untouched.
        assert!(profile.join(DATABASE_NAME).is_file());
    }

    #[test]
    fn live_database_is_copied_consistently_through_the_backup_api() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 0);
        // Keep a writer connection open with committed WAL data.
        let mut storage = Storage::open(&profile.join(DATABASE_NAME)).unwrap();
        let id = storage.start_session("live", 10, 1000).unwrap();
        storage
            .insert_samples(
                id,
                &[SampleRow {
                    metric_id: "m".into(),
                    timestamp_ms: 1,
                    value: Some(7.0),
                }],
            )
            .unwrap();
        let backup = dir.path().join("backup-live");
        create_backup(&profile, &backup, 1).unwrap();
        let restored_dir = dir.path().join("restored-live");
        restore_backup(&backup, &restored_dir, Some(&profile)).unwrap();
        let restored = Storage::open_read_only(&restored_dir.join(DATABASE_NAME)).unwrap();
        assert!(
            restored
                .sessions()
                .unwrap()
                .iter()
                .any(|session| session.label == "live" && session.sample_count == 1)
        );
        drop(storage);
    }

    #[test]
    fn refuses_the_active_profile_and_non_empty_targets() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        assert!(matches!(
            restore_backup(&backup, &profile, Some(&profile)),
            Err(BackupError::ActiveProfile)
        ));
        let non_empty = dir.path().join("occupied");
        std::fs::create_dir_all(&non_empty).unwrap();
        std::fs::write(non_empty.join("file"), b"x").unwrap();
        assert!(matches!(
            restore_backup(&backup, &non_empty, Some(&profile)),
            Err(BackupError::DestinationNotEmpty)
        ));
        let backup_again = create_backup(&profile, &backup, 2);
        assert!(matches!(
            backup_again,
            Err(BackupError::DestinationNotEmpty)
        ));
    }

    #[test]
    fn restore_verification_applies_target_guards_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();

        let target = dir.path().join("verified-target");
        let inspection = verify_restore(&backup, &target, Some(&profile)).unwrap();
        assert_eq!(
            inspection.database_schema_version,
            Some(crate::storage::SCHEMA_VERSION)
        );
        assert!(!target.exists(), "verification must not create the target");

        assert!(matches!(
            verify_restore(&backup, &profile, Some(&profile)),
            Err(BackupError::ActiveProfile)
        ));
        std::fs::create_dir_all(&target).unwrap();
        assert!(matches!(
            verify_restore(&backup, &target, Some(&profile)),
            Err(BackupError::DestinationNotEmpty)
        ));
    }

    #[test]
    fn inspection_verifies_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        let manifest = create_backup(&profile, &backup, 1).unwrap();
        let before: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let inspection = inspect_backup(&backup).unwrap();
        assert_eq!(inspection.manifest, manifest);
        assert_eq!(
            inspection.database_schema_version,
            Some(crate::storage::SCHEMA_VERSION)
        );
        let after: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            before.len(),
            after.len(),
            "inspection must not create files"
        );
    }

    #[test]
    fn inspection_rejects_tampered_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        let database = backup.join(DATABASE_NAME);
        let mut bytes = std::fs::read(&database).unwrap();
        bytes[0] ^= 0xff;
        std::fs::write(&database, bytes).unwrap();
        assert!(matches!(
            inspect_backup(&backup),
            Err(BackupError::Integrity { .. })
        ));
    }

    #[test]
    fn tampered_payload_is_rejected_before_restoration() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        let database = backup.join(DATABASE_NAME);
        let mut bytes = std::fs::read(&database).unwrap();
        bytes[0] ^= 0xff;
        std::fs::write(&database, bytes).unwrap();
        let restored = dir.path().join("restored");
        assert!(matches!(
            restore_backup(&backup, &restored, Some(&profile)),
            Err(BackupError::Integrity { .. })
        ));
        assert!(
            !restored.exists(),
            "nothing is written when integrity fails"
        );
    }

    fn rewrite_manifest(backup: &Path, mutate: impl FnOnce(&mut BackupManifest)) {
        let mut manifest = read_manifest(backup).unwrap();
        mutate(&mut manifest);
        std::fs::write(
            backup.join(MANIFEST_NAME),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn declared_and_actual_sizes_must_match() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        rewrite_manifest(&backup, |manifest| {
            let entry = manifest
                .files
                .iter_mut()
                .find(|file| file.name == DATABASE_NAME)
                .unwrap();
            entry.bytes += 1;
        });
        let restored = dir.path().join("restored");
        assert!(matches!(
            restore_backup(&backup, &restored, Some(&profile)),
            Err(BackupError::SizeMismatch { .. })
        ));
        assert!(!restored.exists());
    }

    #[test]
    fn symlinked_payloads_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        let settings = backup.join(SETTINGS_NAME);
        std::fs::remove_file(&settings).unwrap();
        std::os::unix::fs::symlink(profile.join(SETTINGS_NAME), &settings).unwrap();
        let restored = dir.path().join("restored");
        assert!(matches!(
            restore_backup(&backup, &restored, Some(&profile)),
            Err(BackupError::NotRegular(_))
        ));
        assert!(!restored.exists());
    }

    #[test]
    fn invalid_settings_and_databases_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);

        // Settings that are valid JSON but not a settings document.
        let backup = dir.path().join("backup-settings");
        create_backup(&profile, &backup, 1).unwrap();
        let settings_path = backup.join(SETTINGS_NAME);
        std::fs::write(&settings_path, b"{\"theme\": 42}").unwrap();
        let bytes = std::fs::metadata(&settings_path).unwrap().len();
        let hash = sha256_file(&settings_path).unwrap();
        rewrite_manifest(&backup, |manifest| {
            let entry = manifest
                .files
                .iter_mut()
                .find(|file| file.name == SETTINGS_NAME)
                .unwrap();
            entry.bytes = bytes;
            entry.sha256 = hash;
        });
        assert!(matches!(
            restore_backup(
                &backup,
                &dir.path().join("restored-settings"),
                Some(&profile)
            ),
            Err(BackupError::InvalidSettings(_)) | Err(BackupError::Database(_))
        ));

        // A corrupted SQLite payload with a matching manifest entry.
        let backup = dir.path().join("backup-database");
        create_backup(&profile, &backup, 1).unwrap();
        let database_path = backup.join(DATABASE_NAME);
        std::fs::write(&database_path, b"this is not a sqlite database").unwrap();
        let bytes = std::fs::metadata(&database_path).unwrap().len();
        let hash = sha256_file(&database_path).unwrap();
        rewrite_manifest(&backup, |manifest| {
            let entry = manifest
                .files
                .iter_mut()
                .find(|file| file.name == DATABASE_NAME)
                .unwrap();
            entry.bytes = bytes;
            entry.sha256 = hash;
        });
        assert!(matches!(
            restore_backup(
                &backup,
                &dir.path().join("restored-database"),
                Some(&profile)
            ),
            Err(BackupError::Database(_)) | Err(BackupError::InvalidDatabase(_))
        ));
    }

    #[test]
    fn an_existing_target_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        assert!(matches!(
            restore_backup(&backup, &target, Some(&profile)),
            Err(BackupError::DestinationNotEmpty)
        ));
    }

    #[test]
    fn publication_is_atomic_and_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(staging.join("payload"), b"data").unwrap();
        let destination = dir.path().join("destination");
        publish_directory(&staging, &destination).unwrap();
        assert!(!staging.exists(), "staging is consumed by the rename");
        assert_eq!(std::fs::read(destination.join("payload")).unwrap(), b"data");

        // A competing destination is refused; nothing is merged into it.
        let staging2 = dir.path().join("staging2");
        std::fs::create_dir(&staging2).unwrap();
        std::fs::write(staging2.join("other"), b"x").unwrap();
        assert!(matches!(
            publish_directory(&staging2, &destination),
            Err(BackupError::DestinationNotEmpty)
        ));
        assert!(!destination.join("other").exists());
        assert!(staging2.exists(), "caller still owns the staging directory");
        std::fs::remove_dir_all(&staging2).unwrap();
    }

    fn make_fifo(path: &Path) {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt as _;
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name` is a valid NUL-terminated path and mkfifo has no
        // memory-safety side effects.
        let result = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        assert_eq!(
            result,
            0,
            "mkfifo failed: {}",
            std::io::Error::last_os_error()
        );
    }

    #[test]
    fn special_files_are_rejected_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        std::fs::create_dir(&backup).unwrap();
        // A FIFO at the manifest path: O_NONBLOCK prevents a blocking open.
        make_fifo(&backup.join(MANIFEST_NAME));
        let outcome = read_manifest(&backup);
        assert!(
            matches!(outcome, Err(BackupError::NotRegular(_))),
            "{outcome:?}"
        );

        // A FIFO as a payload entry is rejected before any read as well.
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup-payload");
        create_backup(&profile, &backup, 1).unwrap();
        let payload = backup.join(SETTINGS_NAME);
        std::fs::remove_file(&payload).unwrap();
        make_fifo(&payload);
        let restored = dir.path().join("restored");
        let outcome = restore_backup(&backup, &restored, Some(&profile));
        assert!(
            matches!(outcome, Err(BackupError::NotRegular(_))),
            "{outcome:?}"
        );
        assert!(!restored.exists());
    }

    #[test]
    fn interrupted_staging_is_cleaned_up_and_unrelated_staging_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        Settings::default()
            .save_to(&profile.join(SETTINGS_NAME))
            .unwrap();
        // A corrupt database makes the SQLite backup fail after staging began.
        std::fs::write(profile.join(DATABASE_NAME), b"not a database").unwrap();
        let destination = dir.path().join("backup");
        assert!(create_backup(&profile, &destination, 1).is_err());
        assert!(!destination.exists());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hardwarescope-backup-")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "owned staging must be removed: {leftovers:?}"
        );

        // An unrelated pre-existing staging entry is never touched.
        let unrelated = dir.path().join(".hardwarescope-backup-unrelated.tmp");
        std::fs::create_dir(&unrelated).unwrap();
        std::fs::write(unrelated.join("keep"), b"x").unwrap();
        std::fs::remove_file(profile.join(DATABASE_NAME)).unwrap();
        Settings::default()
            .save_to(&profile.join(SETTINGS_NAME))
            .unwrap();
        create_backup(&profile, &destination, 2).unwrap();
        assert!(unrelated.join("keep").is_file());
    }

    #[test]
    fn missing_payload_is_rejected_by_inspection_and_restore() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        std::fs::remove_file(backup.join(DATABASE_NAME)).unwrap();
        let target = dir.path().join("restored");
        assert!(matches!(inspect_backup(&backup), Err(BackupError::Io(_))));
        assert!(matches!(
            verify_restore(&backup, &target, Some(&profile)),
            Err(BackupError::Io(_))
        ));
        assert!(matches!(
            restore_backup(&backup, &target, Some(&profile)),
            Err(BackupError::Io(_))
        ));
        assert!(!target.exists(), "a failed restore must publish nothing");
    }

    #[test]
    fn failed_restore_cleans_its_owned_staging() {
        let dir = tempfile::tempdir().unwrap();
        let profile = synthetic_profile(dir.path(), 5);
        let backup = dir.path().join("backup");
        create_backup(&profile, &backup, 1).unwrap();
        // Valid JSON that is not a settings document, with a matching manifest
        // entry so verification reaches the settings check.
        let settings_path = backup.join(SETTINGS_NAME);
        std::fs::write(&settings_path, b"{\"theme\": 42}").unwrap();
        let bytes = std::fs::metadata(&settings_path).unwrap().len();
        let hash = sha256_file(&settings_path).unwrap();
        rewrite_manifest(&backup, |manifest| {
            let entry = manifest
                .files
                .iter_mut()
                .find(|file| file.name == SETTINGS_NAME)
                .unwrap();
            entry.bytes = bytes;
            entry.sha256 = hash;
        });
        let target = dir.path().join("restored");
        assert!(matches!(
            restore_backup(&backup, &target, Some(&profile)),
            Err(BackupError::InvalidSettings(_))
        ));
        assert!(!target.exists());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hardwarescope-restore-")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "restore staging removed: {leftovers:?}"
        );
    }

    #[test]
    fn symlinked_manifest_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        std::fs::create_dir(&backup).unwrap();
        let real = dir.path().join("real-manifest.json");
        let manifest = BackupManifest {
            format: BACKUP_FORMAT.to_string(),
            version: BACKUP_VERSION,
            created_at_ms: 1,
            app_version: "0.5.0".to_string(),
            files: vec![BackupFile {
                name: SETTINGS_NAME.to_string(),
                bytes: 1,
                sha256: "a".repeat(64),
            }],
        };
        std::fs::write(&real, serde_json::to_vec(&manifest).unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, backup.join(MANIFEST_NAME)).unwrap();
        let outcome = read_manifest(&backup);
        assert!(
            matches!(outcome, Err(BackupError::NotRegular(_))),
            "unexpected outcome: {outcome:?}"
        );
    }

    #[test]
    fn malformed_or_future_manifests_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        std::fs::create_dir_all(&backup).unwrap();
        let write = |manifest: &BackupManifest| {
            std::fs::write(
                backup.join(MANIFEST_NAME),
                serde_json::to_vec(manifest).unwrap(),
            )
            .unwrap();
        };
        let valid = BackupManifest {
            format: BACKUP_FORMAT.to_string(),
            version: BACKUP_VERSION,
            created_at_ms: 1,
            app_version: "0.5.0".to_string(),
            files: vec![BackupFile {
                name: SETTINGS_NAME.to_string(),
                bytes: 1,
                sha256: "a".repeat(64),
            }],
        };
        write(&BackupManifest {
            version: 99,
            ..valid.clone()
        });
        assert!(matches!(
            read_manifest(&backup),
            Err(BackupError::UnsupportedVersion(99))
        ));
        write(&BackupManifest {
            format: "other".to_string(),
            ..valid.clone()
        });
        assert!(matches!(
            read_manifest(&backup),
            Err(BackupError::UnsupportedFormat(_))
        ));
        write(&BackupManifest {
            files: vec![BackupFile {
                name: "../../etc/passwd".to_string(),
                bytes: 1,
                sha256: "a".repeat(64),
            }],
            ..valid.clone()
        });
        assert!(matches!(
            read_manifest(&backup),
            Err(BackupError::UnexpectedEntry(_))
        ));
        write(&BackupManifest {
            files: vec![BackupFile {
                name: SETTINGS_NAME.to_string(),
                bytes: MAX_SETTINGS_BYTES + 1,
                sha256: "a".repeat(64),
            }],
            ..valid.clone()
        });
        assert!(matches!(
            read_manifest(&backup),
            Err(BackupError::TooLarge { .. })
        ));
        write(&BackupManifest {
            files: vec![BackupFile {
                name: SETTINGS_NAME.to_string(),
                bytes: 1,
                sha256: "zz".to_string(),
            }],
            ..valid
        });
        assert!(matches!(
            read_manifest(&backup),
            Err(BackupError::Manifest(_))
        ));
    }
}
