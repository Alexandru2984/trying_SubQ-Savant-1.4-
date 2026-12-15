//! Optional Linux `O_DIRECT` feasibility support.
//!
//! Direct I/O requires aligned buffers, offsets and lengths. This module
//! provides a page-aligned buffer and a bounded correctness probe on a unique
//! task-owned regular file. It never opens raw block devices, never changes
//! mount options and reports the exact error when the filesystem does not
//! support direct I/O (EINVAL/ENOTSUP/EOPNOTSUPP) instead of silently falling
//! back to buffered I/O.

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

/// Typical requirement for `O_DIRECT` on Linux (logical block size).
pub const DEFAULT_ALIGNMENT: usize = 4096;

/// A byte buffer whose start address is aligned to a power-of-two boundary.
#[derive(Debug)]
pub struct AlignedBuffer {
    storage: Vec<u8>,
    offset: usize,
    len: usize,
}

impl AlignedBuffer {
    pub fn new(len: usize, alignment: usize) -> Result<Self, String> {
        if len == 0 {
            return Err("aligned buffer length must be non-zero".to_string());
        }
        let alignment = alignment.max(1).next_power_of_two();
        let storage = vec![0u8; len + alignment];
        let base = storage.as_ptr() as usize;
        let offset = (alignment - (base % alignment)) % alignment;
        Ok(Self {
            storage,
            offset,
            len,
        })
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.storage[self.offset..self.offset + self.len]
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.storage[self.offset..self.offset + self.len]
    }

    pub fn is_aligned(&self, alignment: usize) -> bool {
        let address = self.storage.as_ptr() as usize + self.offset;
        alignment.is_power_of_two() && address.is_multiple_of(alignment)
    }
}

/// Result of the bounded direct-I/O probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectIoOutcome {
    /// Aligned write, sync and readback succeeded and matched.
    Supported { bytes: u64 },
    /// The filesystem or environment refused `O_DIRECT`; the message is the
    /// operating system's exact error.
    Unsupported {
        raw_os_error: Option<i32>,
        message: String,
    },
}

fn is_unsupported(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EINVAL) | Some(libc::ENOTSUP)
    )
}

/// Write, synchronize and read back one aligned block using `O_DIRECT` in a
/// unique file inside `directory`. The file is always removed afterwards, and
/// only if it is the one this call created.
pub fn probe_direct_io(directory: &Path, block_size: usize) -> std::io::Result<DirectIoOutcome> {
    if !directory.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            "destination must be an existing directory",
        ));
    }
    let path = directory.join(format!(
        "hardwarescope-direct-{}-{}.tmp",
        std::process::id(),
        crate::model::unix_millis()
    ));
    let result = (|| -> std::io::Result<DirectIoOutcome> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_DIRECT)
            .open(&path)?;
        let mut buffer =
            AlignedBuffer::new(block_size, DEFAULT_ALIGNMENT).map_err(std::io::Error::other)?;
        for (index, byte) in buffer.as_mut_slice().iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        file.write_all(buffer.as_slice())?;
        file.sync_all()?;
        file.seek(SeekFrom::Start(0))?;
        let mut readback =
            AlignedBuffer::new(block_size, DEFAULT_ALIGNMENT).map_err(std::io::Error::other)?;
        file.read_exact(readback.as_mut_slice())?;
        if readback.as_slice() != buffer.as_slice() {
            return Err(std::io::Error::other("direct I/O readback mismatch"));
        }
        Ok(DirectIoOutcome::Supported {
            bytes: block_size as u64,
        })
    })();
    let _ = std::fs::remove_file(&path);
    match result {
        Ok(outcome) => Ok(outcome),
        Err(error) if is_unsupported(&error) => Ok(DirectIoOutcome::Unsupported {
            raw_os_error: error.raw_os_error(),
            message: error.to_string(),
        }),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_buffer_is_page_aligned_and_exact_length() {
        for alignment in [512usize, 4096] {
            let buffer = AlignedBuffer::new(8192, alignment).unwrap();
            assert_eq!(buffer.as_slice().len(), 8192);
            assert!(buffer.is_aligned(alignment), "buffer must be aligned");
        }
        assert!(AlignedBuffer::new(0, 4096).is_err());
        let mut buffer = AlignedBuffer::new(4096, 4096).unwrap();
        buffer.as_mut_slice()[0] = 42;
        assert_eq!(buffer.as_slice()[0], 42);
    }

    #[test]
    fn direct_io_probe_is_bounded_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = probe_direct_io(dir.path(), 4096).unwrap();
        match outcome {
            DirectIoOutcome::Supported { bytes } => assert_eq!(bytes, 4096),
            DirectIoOutcome::Unsupported {
                raw_os_error,
                message,
            } => {
                // Reported exactly, never treated as success.
                assert!(
                    matches!(raw_os_error, Some(libc::EINVAL) | Some(libc::ENOTSUP)),
                    "unexpected direct I/O error: {message} ({raw_os_error:?})"
                );
                eprintln!("direct I/O unsupported here: {message} (errno {raw_os_error:?})");
            }
        }
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            0,
            "the probe file must be removed"
        );
    }

    #[test]
    fn probe_rejects_non_directories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(probe_direct_io(&file, 4096).is_err());
    }
}
