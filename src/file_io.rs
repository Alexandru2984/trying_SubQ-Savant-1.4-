//! Bounded reads and atomic writes for files outside the application's control.
//!
//! Checking a file's size and then reading it by path trusts that the file
//! does not change in between and that the size means something: a FIFO blocks
//! and `/dev/zero` reports zero bytes. These helpers bound the read itself.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Permissions of files that hold secrets or host identity.
pub const PRIVATE_MODE: u32 = 0o600;

/// Read at most `limit` bytes from any readable source, including a pipe.
///
/// For parsers that enforce their own size bound: pass that bound plus one, so
/// oversized input is still recognized without loading all of it.
pub fn read_prefix(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read a whole regular file of at most `max_bytes`.
pub fn read_regular(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    read_open(open_regular(path)?, max_bytes)
}

/// Why a private file was refused.
#[derive(Debug, thiserror::Error)]
pub enum PrivateFileError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("insecure permissions {0:o}; expected 0600 or stricter")]
    Permissions(u32),
}

/// Read a small text file that only its owner may access. Permissions are
/// checked on the open file, so it cannot be swapped after the check.
pub fn read_private(path: &Path, max_bytes: u64) -> Result<String, PrivateFileError> {
    let file = open_regular(path)?;
    let mode = file.metadata()?.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(PrivateFileError::Permissions(mode));
    }
    String::from_utf8(read_open(file, max_bytes)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error).into())
}

fn open_regular(path: &Path) -> io::Result<File> {
    // Without O_NONBLOCK, opening a FIFO waits for a writer.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

fn read_open(file: File, max_bytes: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("file is larger than {max_bytes} bytes"),
        ));
    }
    Ok(bytes)
}

/// Replace `path` atomically with `contents`, creating it with `mode`.
///
/// The temporary file has a unique name and is opened with `create_new`, so a
/// planted symlink is never followed and no other file is overwritten.
/// Renaming replaces the destination entry itself, so a symlinked destination
/// is replaced rather than written through.
pub fn write_atomic(path: &Path, contents: &[u8], mode: u32) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let temporary = path.with_file_name(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        crate::export::unique_token()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)?;
    let outcome = file
        .write_all(contents)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&temporary, path));
    if outcome.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn reads_are_bounded_even_when_the_size_is_unknown() {
        assert_eq!(read_prefix(Path::new("/dev/zero"), 16).unwrap().len(), 16);
        assert_eq!(
            read_regular(Path::new("/dev/zero"), 16).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("data");
        std::fs::write(&path, b"12345").unwrap();
        assert_eq!(read_regular(&path, 5).unwrap(), b"12345");
        assert_eq!(
            read_regular(&path, 4).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
    }

    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("fifo");
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: `name` is a valid NUL-terminated path owned by this test.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(
            read_regular(&path, 16).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn private_files_must_not_be_shared() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("secret");
        write_atomic(&path, b"secret", PRIVATE_MODE).unwrap();
        assert_eq!(read_private(&path, 64).unwrap(), "secret");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(matches!(
            read_private(&path, 64),
            Err(PrivateFileError::Permissions(0o640))
        ));
    }

    #[test]
    fn atomic_writes_leave_neighbours_and_symlink_targets_alone() {
        let directory = TempDir::new().unwrap();
        let neighbour = directory.path().join("report.tmp");
        std::fs::write(&neighbour, b"mine").unwrap();
        let victim = directory.path().join("victim");
        std::fs::write(&victim, b"original").unwrap();
        let path = directory.path().join("report.json");
        std::os::unix::fs::symlink(&victim, &path).unwrap();

        write_atomic(&path, b"new", PRIVATE_MODE).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(&victim).unwrap(), b"original");
        assert_eq!(std::fs::read(&neighbour).unwrap(), b"mine");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            PRIVATE_MODE
        );
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 3);
    }
}
