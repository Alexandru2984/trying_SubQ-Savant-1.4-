//! Exclusive ownership of an application profile.
//!
//! A single advisory `flock` on a profile-local file decides which process may
//! perform startup recovery, recording and other writes that depend on being
//! the only owner. The lock is released automatically when the process exits.
//! It is not a daemon and never blocks: a second instance simply runs in
//! read-only-profile mode.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;

/// Held for the lifetime of the owning application instance.
#[derive(Debug)]
pub struct ProfileLock {
    file: File,
}

impl ProfileLock {
    /// Try to take the lock. `Ok(None)` means another instance owns it.
    pub fn acquire(path: &Path) -> std::io::Result<Option<Self>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        // SAFETY: `flock` only inspects the file descriptor owned by `file`,
        // which stays open for the lifetime of the returned guard.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result == 0 {
            return Ok(Some(Self { file }));
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EWOULDBLOCK) => Ok(None),
            _ => Err(error),
        }
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        // SAFETY: the descriptor is still owned by `self.file`; unlocking is
        // best-effort and the lock is also released when the file closes.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_owner_per_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.lock");
        let first = ProfileLock::acquire(&path).unwrap().expect("first lock");
        assert!(
            ProfileLock::acquire(&path).unwrap().is_none(),
            "second owner must be refused"
        );
        drop(first);
        assert!(
            ProfileLock::acquire(&path).unwrap().is_some(),
            "lock must be reusable"
        );
    }

    #[test]
    fn isolated_profiles_do_not_contend() {
        let dir = tempfile::tempdir().unwrap();
        let first = ProfileLock::acquire(&dir.path().join("a/profile.lock")).unwrap();
        let second = ProfileLock::acquire(&dir.path().join("b/profile.lock")).unwrap();
        assert!(first.is_some() && second.is_some());
    }
}
