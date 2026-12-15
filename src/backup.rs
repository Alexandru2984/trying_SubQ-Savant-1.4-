//! Explicit local profile backup and isolated restoration.
//!
//! A backup is a directory containing a versioned manifest, the settings file
//! and a *consistent* SQLite copy (made with SQLite's online backup API, not a
//! file copy of a live database). Every payload file is verified by SHA-256
//! before restoration. Restoration refuses to touch the active profile and
//! refuses a non-empty target.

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

/// Create a backup of a profile into a new (or empty) directory.
pub fn create_backup(
    profile: &Path,
    destination: &Path,
    now_ms: u64,
) -> Result<BackupManifest, BackupError> {
    if destination.exists() {
        if std::fs::read_dir(destination)?.next().is_some() {
            return Err(BackupError::DestinationNotEmpty);
        }
    } else {
        std::fs::create_dir_all(destination)?;
    }

    let settings_source = profile.join(SETTINGS_NAME);
    if settings_source.is_file() {
        let metadata = std::fs::metadata(&settings_source)?;
        if metadata.len() > MAX_SETTINGS_BYTES {
            return Err(BackupError::TooLarge {
                name: SETTINGS_NAME.to_string(),
            });
        }
        std::fs::copy(&settings_source, destination.join(SETTINGS_NAME))?;
    }
    let database_source = profile.join(DATABASE_NAME);
    if database_source.is_file() {
        backup_database(&database_source, &destination.join(DATABASE_NAME))?;
        // The backup API copies pages; drop any WAL companion from the target.
    }

    let mut files = Vec::new();
    for name in [SETTINGS_NAME, DATABASE_NAME] {
        let path = destination.join(name);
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
    std::fs::write(destination.join(MANIFEST_NAME), json)?;
    Ok(manifest)
}

/// Read and validate a manifest with a hard size limit.
pub fn read_manifest(backup: &Path) -> Result<BackupManifest, BackupError> {
    let path = backup.join(MANIFEST_NAME);
    let metadata = std::fs::metadata(&path)?;
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(BackupError::TooLarge {
            name: MANIFEST_NAME.to_string(),
        });
    }
    let bytes = std::fs::read(&path)?;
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
    if target.exists() && std::fs::read_dir(target)?.next().is_some() {
        return Err(BackupError::DestinationNotEmpty);
    }
    let manifest = read_manifest(backup)?;
    // Verify every payload before writing anything.
    for file in &manifest.files {
        let path = backup.join(&file.name);
        let metadata = std::fs::metadata(&path)?;
        if metadata.len() > BackupManifest::allowed_limit(&file.name) {
            return Err(BackupError::TooLarge {
                name: file.name.clone(),
            });
        }
        if sha256_file(&path)? != file.sha256 {
            return Err(BackupError::Integrity {
                name: file.name.clone(),
            });
        }
    }
    std::fs::create_dir_all(target)?;
    for file in &manifest.files {
        let destination = target.join(&file.name);
        if destination.exists() {
            return Err(BackupError::DestinationNotEmpty);
        }
        std::fs::copy(backup.join(&file.name), &destination)?;
    }
    Ok(manifest)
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
