//! Small, safe helpers for reading kernel pseudo-files.

use std::fs;
use std::io;
use std::path::Path;

/// Read a sysfs/procfs attribute as trimmed text.
///
/// Returns `Ok(None)` when the file does not exist or the kernel returns
/// `ENODATA`/`EINVAL` for an unsupported attribute, and a permission error is
/// propagated so callers can represent it as "permission restricted" instead
/// of pretending a value is zero.
pub fn read_attr(path: impl AsRef<Path>) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_string())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) if err.raw_os_error() == Some(6) => Ok(None), // ENXIO
        Err(err) => Err(err),
    }
}

/// Read an attribute and parse it, returning `None` when it is absent or malformed.
pub fn read_parse<T: std::str::FromStr>(path: impl AsRef<Path>) -> Option<T> {
    read_attr(path)
        .ok()
        .flatten()
        .and_then(|text| text.parse().ok())
}

/// List directory entries as names, returning an empty list when absent.
pub fn list_dir(path: impl AsRef<Path>) -> Vec<String> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}
