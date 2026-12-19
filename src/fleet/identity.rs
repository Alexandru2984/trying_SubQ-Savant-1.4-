//! Stable, application-managed host identity.
//!
//! Identity is generated locally and persisted in a restricted file. It is
//! deliberately independent of IP addresses, hostnames and hardware serial
//! numbers, so a host that changes network address keeps its identity.
//!
//! Every agent process also has a short-lived *instance* identifier and a
//! *boot/session* identifier. A cloned virtual machine that copies the
//! identity file can therefore be detected as two concurrent instances
//! reporting conflicting session information instead of silently
//! impersonating the original.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::crypto::{CryptoError, hex_encode, random_bytes};
use super::protocol::now_ms;

/// Prefix of a stable host identifier.
pub const HOST_ID_PREFIX: &str = "h_";
/// Prefix of a per-process agent instance identifier.
pub const INSTANCE_ID_PREFIX: &str = "i_";
const HOST_RANDOM_BYTES: usize = 16;
const FILE_MODE: u32 = 0o600;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("identity file {0} could not be read: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("identity file {0} could not be written: {1}")]
    Write(PathBuf, std::io::Error),
    #[error("identity file is malformed: {0}")]
    Malformed(String),
    #[error("identity file {0} has insecure permissions {1:o}; expected 0600 or stricter")]
    InsecurePermissions(PathBuf, u32),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
}

/// Persisted part of the identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedIdentity {
    pub format: String,
    pub host_id: String,
    pub created_at_ms: u64,
    /// User-chosen display name; the collector may override it explicitly.
    #[serde(default)]
    pub display_name: Option<String>,
}

/// Runtime identity of one agent process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIdentity {
    pub host_id: String,
    pub instance_id: String,
    pub boot_id: String,
    pub created_at_ms: u64,
    pub display_name: Option<String>,
    pub path: PathBuf,
}

impl HostIdentity {
    /// Load the persisted identity or create a new one.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        if path.exists() {
            return Self::load(path);
        }
        let mut random = [0u8; HOST_RANDOM_BYTES];
        super::crypto::fill_random(&mut random)?;
        let persisted = PersistedIdentity {
            format: "hardwarescope.agent-identity".to_string(),
            host_id: format!("{HOST_ID_PREFIX}{}", hex_encode(&random)),
            created_at_ms: now_ms(),
            display_name: None,
        };
        let identity = Self::from_persisted(persisted, path)?;
        identity.save()?;
        Ok(identity)
    }

    /// Load an existing identity file.
    pub fn load(path: &Path) -> Result<Self, IdentityError> {
        check_permissions(path)?;
        let text =
            fs::read_to_string(path).map_err(|error| IdentityError::Read(path.into(), error))?;
        let persisted: PersistedIdentity = serde_json::from_str(&text)
            .map_err(|error| IdentityError::Malformed(error.to_string()))?;
        if persisted.format != "hardwarescope.agent-identity" {
            return Err(IdentityError::Malformed(format!(
                "unexpected format {:?}",
                persisted.format
            )));
        }
        Self::from_persisted(persisted, path)
    }

    fn from_persisted(persisted: PersistedIdentity, path: &Path) -> Result<Self, IdentityError> {
        if !valid_host_id(&persisted.host_id) {
            return Err(IdentityError::Malformed(format!(
                "invalid host id {:?}",
                persisted.host_id
            )));
        }
        let mut instance = [0u8; 8];
        super::crypto::fill_random(&mut instance)?;
        Ok(Self {
            host_id: persisted.host_id,
            instance_id: format!("{INSTANCE_ID_PREFIX}{}", hex_encode(&instance)),
            boot_id: read_boot_id(),
            created_at_ms: persisted.created_at_ms,
            display_name: persisted.display_name,
            path: path.to_path_buf(),
        })
    }

    /// Persist the stable part of the identity with 0600 permissions.
    pub fn save(&self) -> Result<(), IdentityError> {
        let persisted = PersistedIdentity {
            format: "hardwarescope.agent-identity".to_string(),
            host_id: self.host_id.clone(),
            created_at_ms: self.created_at_ms,
            display_name: self.display_name.clone(),
        };
        let text = serde_json::to_string_pretty(&persisted)
            .map_err(|error| IdentityError::Malformed(error.to_string()))?;
        write_private(&self.path, text.as_bytes())
    }

    /// Set and persist a display name.
    pub fn set_display_name(&mut self, name: Option<String>) -> Result<(), IdentityError> {
        self.display_name = name;
        self.save()
    }
}

/// Validate the stable host identifier format.
pub fn valid_host_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix(HOST_ID_PREFIX) else {
        return false;
    };
    rest.len() == HOST_RANDOM_BYTES * 2 && rest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn check_permissions(path: &Path) -> Result<(), IdentityError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata =
            fs::metadata(path).map_err(|error| IdentityError::Read(path.into(), error))?;
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(IdentityError::InsecurePermissions(path.into(), mode));
        }
    }
    Ok(())
}

/// Write a file readable only by the current user.
pub fn write_private(path: &Path, contents: &[u8]) -> Result<(), IdentityError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| IdentityError::Write(path.into(), error))?;
    }
    let temporary = path.with_extension("tmp");
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(FILE_MODE);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| IdentityError::Write(path.into(), error))?;
        file.write_all(contents)
            .map_err(|error| IdentityError::Write(path.into(), error))?;
        file.sync_all()
            .map_err(|error| IdentityError::Write(path.into(), error))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(FILE_MODE))
            .map_err(|error| IdentityError::Write(path.into(), error))?;
    }
    fs::rename(&temporary, path).map_err(|error| IdentityError::Write(path.into(), error))
}

fn read_boot_id() -> String {
    // Linux exposes a per-boot UUID. Fall back to a random session value on
    // platforms without it so a missing file is never mistaken for "same boot".
    if let Ok(text) = fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        let trimmed = text.trim();
        if !trimmed.is_empty() && trimmed.len() <= 64 {
            return trimmed.to_string();
        }
    }
    random_bytes(16)
        .map(|bytes| format!("session-{}", hex_encode(&bytes)))
        .unwrap_or_else(|_| "session-unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn host_id_format_is_strict() {
        assert!(valid_host_id("h_0123456789abcdef0123456789abcdef"));
        assert!(valid_host_id("h_0123456789ABCDEF0123456789ABCDEF"));
        assert!(!valid_host_id("h_short"));
        assert!(!valid_host_id("x_0123456789abcdef0123456789abcdef"));
        assert!(!valid_host_id("h_0123456789abcdef0123456789abcdeg"));
    }

    #[test]
    fn identity_round_trips_and_is_stable() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("identity.json");
        let first = HostIdentity::load_or_create(&path).unwrap();
        let second = HostIdentity::load(&path).unwrap();
        assert_eq!(first.host_id, second.host_id);
        assert_ne!(first.instance_id, second.instance_id);
        assert!(valid_host_id(&first.host_id));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn display_name_is_persisted() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("identity.json");
        let mut identity = HostIdentity::load_or_create(&path).unwrap();
        identity.set_display_name(Some("edge-1".into())).unwrap();
        assert_eq!(
            HostIdentity::load(&path).unwrap().display_name.as_deref(),
            Some("edge-1")
        );
    }

    #[test]
    fn malformed_identity_is_rejected() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("identity.json");
        write_private(&path, b"{\"format\":\"hardwarescope.agent-identity\",\"host_id\":\"bad\",\"created_at_ms\":1}").unwrap();
        assert!(HostIdentity::load(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn insecure_permissions_are_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("identity.json");
        HostIdentity::load_or_create(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            HostIdentity::load(&path),
            Err(IdentityError::InsecurePermissions(..))
        ));
    }
}
