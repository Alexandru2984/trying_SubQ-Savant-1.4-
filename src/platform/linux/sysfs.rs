//! Small, safe helpers for reading kernel pseudo-files.

use std::fs;
use std::io;
use std::path::Path;

/// Read a kernel text file. Process names, mount points and device strings may
/// contain any byte; invalid UTF-8 is replaced instead of losing the file.
pub fn read_text(path: impl AsRef<Path>) -> io::Result<String> {
    fs::read(path).map(|bytes| match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

/// Read a sysfs/procfs attribute as trimmed text.
///
/// Returns `Ok(None)` when the file or its device does not exist. A permission
/// error is propagated so callers can represent it as "permission restricted"
/// instead of pretending a value is zero.
pub fn read_attr(path: impl AsRef<Path>) -> io::Result<Option<String>> {
    match read_text(path) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_utf8_does_not_hide_an_attribute() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("product");
        fs::write(&path, b"Caf\xe9 mouse\n").unwrap();
        assert_eq!(
            read_attr(&path).unwrap().as_deref(),
            Some("Caf\u{fffd} mouse")
        );
        assert_eq!(read_attr(directory.path().join("missing")).unwrap(), None);
    }
}
