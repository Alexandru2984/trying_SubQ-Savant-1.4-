//! Filesystem destination classification for benchmarks, reports and exports.
//!
//! Distinguishes memory-backed (tmpfs/ramfs), network-backed and ordinary
//! storage so a benchmark on `/tmp` is never presented as NVMe performance.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What is known about a destination directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationInfo {
    pub path: PathBuf,
    pub exists: bool,
    pub is_directory: bool,
    pub filesystem: Option<String>,
    pub mount_point: Option<PathBuf>,
    pub device: Option<String>,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub read_only: Option<bool>,
    pub memory_backed: bool,
    pub network_backed: bool,
}

/// Filesystem types that keep data in RAM.
pub fn is_memory_filesystem(filesystem: &str, mount_point: &str, device: &str) -> bool {
    let filesystem = filesystem.to_ascii_lowercase();
    filesystem == "tmpfs"
        || filesystem == "ramfs"
        || filesystem == "devtmpfs"
        || mount_point == "/dev/shm"
        || device.starts_with("tmpfs")
}

/// Filesystem types whose I/O traverses a network.
pub fn is_network_filesystem(filesystem: &str) -> bool {
    let filesystem = filesystem.to_ascii_lowercase();
    matches!(
        filesystem.as_str(),
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "smbfs"
            | "sshfs"
            | "fuse.sshfs"
            | "9p"
            | "afs"
            | "davfs"
    ) || filesystem.starts_with("fuse.sshfs")
}

/// Classify known values without touching the filesystem (unit-testable).
#[allow(clippy::too_many_arguments)]
pub fn classify(
    path: &Path,
    exists: bool,
    is_directory: bool,
    filesystem: Option<String>,
    mount_point: Option<PathBuf>,
    device: Option<String>,
    total_bytes: Option<u64>,
    available_bytes: Option<u64>,
    read_only: Option<bool>,
) -> DestinationInfo {
    let fs = filesystem.clone().unwrap_or_default();
    let mount = mount_point
        .as_ref()
        .map(|mount| mount.to_string_lossy().to_string())
        .unwrap_or_default();
    let dev = device.clone().unwrap_or_default();
    DestinationInfo {
        path: path.to_path_buf(),
        exists,
        is_directory,
        filesystem,
        mount_point,
        device,
        total_bytes,
        available_bytes,
        read_only,
        memory_backed: !fs.is_empty() && is_memory_filesystem(&fs, &mount, &dev),
        network_backed: !fs.is_empty() && is_network_filesystem(&fs),
    }
}

/// Inspect a real path using only mounted-filesystem metadata.
pub fn inspect(path: &Path) -> DestinationInfo {
    let metadata = std::fs::metadata(path).ok();
    let exists = metadata.is_some();
    let is_directory = metadata.as_ref().map(|meta| meta.is_dir()).unwrap_or(false);
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let disks = sysinfo::Disks::new_with_refreshed_list().ok();
    let mut best: Option<&sysinfo::Disk> = None;
    if let Some(disks) = &disks {
        for disk in disks {
            if canonical.starts_with(disk.mount_point()) {
                let better = best
                    .map(|current| {
                        disk.mount_point().as_os_str().len()
                            > current.mount_point().as_os_str().len()
                    })
                    .unwrap_or(true);
                if better {
                    best = Some(disk);
                }
            }
        }
    }
    match best {
        Some(disk) => classify(
            &canonical,
            exists,
            is_directory,
            Some(disk.file_system().to_string_lossy().to_string()),
            Some(disk.mount_point().to_path_buf()),
            Some(disk.name().to_string_lossy().to_string()),
            Some(disk.total_space()),
            Some(disk.available_space()),
            Some(disk.is_read_only()),
        ),
        None => classify(
            &canonical,
            exists,
            is_directory,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tmpfs_is_memory_backed() {
        assert!(is_memory_filesystem("tmpfs", "/tmp", "tmpfs"));
        assert!(is_memory_filesystem("tmpfs", "/run", "tmpfs"));
        assert!(is_memory_filesystem("anything", "/dev/shm", ""));
        assert!(!is_memory_filesystem("ext4", "/", "/dev/nvme0n1p2"));
        assert!(!is_memory_filesystem("btrfs", "/home", "/dev/sda2"));
    }

    #[test]
    fn network_filesystems_are_recognized() {
        for fs in ["nfs", "nfs4", "cifs", "smb3", "sshfs", "fuse.sshfs", "9p"] {
            assert!(is_network_filesystem(fs), "{fs}");
        }
        assert!(!is_network_filesystem("ext4"));
        assert!(!is_network_filesystem("btrfs"));
        assert!(!is_network_filesystem("tmpfs"));
    }

    #[test]
    fn classification_never_claims_unknown_filesystems() {
        let info = classify(
            Path::new("/somewhere"),
            true,
            true,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(!info.memory_backed);
        assert!(!info.network_backed);
        assert_eq!(info.filesystem, None);
    }

    #[test]
    fn classification_marks_tmpfs_and_nfs() {
        let memory = classify(
            Path::new("/tmp"),
            true,
            true,
            Some("tmpfs".to_string()),
            Some(PathBuf::from("/tmp")),
            Some("tmpfs".to_string()),
            Some(100),
            Some(50),
            Some(false),
        );
        assert!(memory.memory_backed);
        assert!(!memory.network_backed);

        let network = classify(
            Path::new("/mnt/nas"),
            true,
            true,
            Some("nfs4".to_string()),
            Some(PathBuf::from("/mnt/nas")),
            Some("nas:/export".to_string()),
            None,
            None,
            None,
        );
        assert!(network.network_backed);
        assert!(!network.memory_backed);

        let disk = classify(
            Path::new("/data"),
            true,
            true,
            Some("ext4".to_string()),
            Some(PathBuf::from("/")),
            Some("/dev/nvme0n1p2".to_string()),
            Some(1_000),
            Some(500),
            Some(false),
        );
        assert!(!disk.memory_backed);
        assert!(!disk.network_backed);
    }

    #[test]
    fn inspect_handles_existing_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let existing = inspect(dir.path());
        assert!(existing.exists);
        assert!(existing.is_directory);
        let missing = inspect(&dir.path().join("missing"));
        assert!(!missing.exists);
        assert!(!missing.is_directory);
    }
}
