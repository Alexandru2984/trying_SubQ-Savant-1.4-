//! Bounded Linux device-change monitoring.
//!
//! Watches directories (the udev database in production) with inotify on a
//! dedicated thread, debounces bursts of events and delivers at most one
//! pending batch through a capacity-one channel. The periodic inventory
//! refresh remains the fallback when no watcher can be started.
//!
//! No privileges are required for ordinary directories. Nothing is written to
//! the watched paths; hardware authorization and power state are untouched.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

/// Maximum names retained per batch.
pub const MAX_BATCH_NAMES: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum HotplugError {
    #[error("no paths to watch")]
    NoPaths,
    #[error("inotify error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotplugBatch {
    /// Changed entry names (bounded).
    pub names: Vec<String>,
    /// Monotonic time of the debounced batch, in milliseconds since start.
    pub at_ms: u64,
}

impl HotplugBatch {
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// Watches one or more directories and reports debounced change batches.
pub struct HotplugMonitor {
    receiver: Receiver<HotplugBatch>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    watched: Vec<PathBuf>,
}

impl HotplugMonitor {
    /// Start a bounded watcher. The thread exits on drop or stop.
    pub fn start(paths: &[PathBuf], debounce: Duration) -> Result<Self, HotplugError> {
        if paths.is_empty() {
            return Err(HotplugError::NoPaths);
        }
        let fd = create_inotify()?;
        for path in paths {
            add_watch(&fd, path)?;
        }
        let (sender, receiver) = sync_channel::<HotplugBatch>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let debounce = debounce.clamp(Duration::from_millis(20), Duration::from_secs(5));
        let handle = std::thread::Builder::new()
            .name("hardwarescope-hotplug".to_string())
            .spawn(move || watch_loop(fd, sender, thread_stop, debounce))
            .map_err(HotplugError::Io)?;
        Ok(Self {
            receiver,
            stop,
            handle: Some(handle),
            watched: paths.to_vec(),
        })
    }

    /// Drain pending batches, keeping the newest.
    pub fn try_latest(&mut self) -> Option<HotplugBatch> {
        let mut latest = None;
        while let Ok(batch) = self.receiver.try_recv() {
            latest = Some(batch);
        }
        latest
    }

    pub fn watched(&self) -> &[PathBuf] {
        &self.watched
    }
}

impl Drop for HotplugMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn create_inotify() -> Result<std::os::fd::OwnedFd, std::io::Error> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: inotify_init1 returns a new owned descriptor or -1.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the descriptor is newly created and uniquely owned here.
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

fn add_watch(fd: &std::os::fd::OwnedFd, path: &std::path::Path) -> Result<(), std::io::Error> {
    use std::ffi::CString;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    let name = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mask = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    // SAFETY: `name` is a valid C path and `fd` is an open inotify descriptor.
    let watch = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), name.as_ptr(), mask) };
    if watch < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn watch_loop(
    fd: std::os::fd::OwnedFd,
    sender: std::sync::mpsc::SyncSender<HotplugBatch>,
    stop: Arc<AtomicBool>,
    debounce: Duration,
) {
    use std::os::fd::AsRawFd as _;

    let started = Instant::now();
    let mut pending: Vec<String> = Vec::new();
    let mut last_event: Option<Instant> = None;
    let mut buffer = [0u8; 8192];
    while !stop.load(Ordering::Relaxed) {
        let mut poll_fd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd for the duration of the call.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, 100) };
        if ready > 0 {
            // SAFETY: the buffer is valid for writes and the descriptor is open.
            let read = unsafe {
                libc::read(
                    fd.as_raw_fd(),
                    buffer.as_mut_ptr() as *mut libc::c_void,
                    buffer.len(),
                )
            };
            if read > 0 {
                collect_names(&buffer[..read as usize], &mut pending);
                pending.truncate(MAX_BATCH_NAMES);
                last_event = Some(Instant::now());
            }
        } else if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                break;
            }
        }
        if let Some(last) = last_event
            && last.elapsed() >= debounce
        {
            let batch = HotplugBatch {
                names: std::mem::take(&mut pending),
                at_ms: started.elapsed().as_millis() as u64,
            };
            last_event = None;
            // Capacity one: if a batch is queued, a refresh is already pending.
            let _ = sender.try_send(batch);
        }
    }
}

fn collect_names(buffer: &[u8], names: &mut Vec<String>) {
    let header = std::mem::size_of::<libc::inotify_event>();
    let mut offset = 0usize;
    while offset + header <= buffer.len() {
        // SAFETY: unaligned read from a byte buffer with enough remaining bytes.
        let event = unsafe {
            std::ptr::read_unaligned(buffer[offset..].as_ptr() as *const libc::inotify_event)
        };
        offset += header + event.len as usize;
        if event.len == 0 {
            continue;
        }
        let start = offset - event.len as usize;
        let end = start + event.len as usize;
        if end > buffer.len() {
            break;
        }
        let raw = &buffer[start..end];
        let name = raw.split(|byte| *byte == 0).next().unwrap_or(&[]);
        if !name.is_empty() {
            names.push(String::from_utf8_lossy(name).to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait_for_batch(monitor: &mut HotplugMonitor, timeout: Duration) -> Option<HotplugBatch> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(batch) = monitor.try_latest() {
                return Some(batch);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn file_changes_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut monitor =
            HotplugMonitor::start(&[dir.path().to_path_buf()], Duration::from_millis(60)).unwrap();
        assert!(monitor.try_latest().is_none(), "nothing yet");
        std::fs::write(dir.path().join("device-a"), b"x").unwrap();
        let batch = wait_for_batch(&mut monitor, Duration::from_secs(3)).expect("batch");
        assert!(!batch.is_empty());
        assert!(
            batch.names.iter().any(|name| name == "device-a"),
            "{batch:?}"
        );
    }

    #[test]
    fn bursts_are_debounced_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut monitor =
            HotplugMonitor::start(&[dir.path().to_path_buf()], Duration::from_millis(200)).unwrap();
        for index in 0..50 {
            std::fs::write(dir.path().join(format!("dev-{index}")), b"x").unwrap();
        }
        let batch = wait_for_batch(&mut monitor, Duration::from_secs(3)).expect("batch");
        assert!(batch.len() <= MAX_BATCH_NAMES);
        assert!(
            batch.len() > 1,
            "burst should be coalesced into one batch: {batch:?}"
        );
        // The debounce window has closed; no duplicate batch is pending.
        std::thread::sleep(Duration::from_millis(250));
        assert!(monitor.try_latest().is_none());
    }

    #[test]
    fn invalid_paths_are_rejected() {
        assert!(matches!(
            HotplugMonitor::start(&[], Duration::from_millis(50)),
            Err(HotplugError::NoPaths)
        ));
        let dir = tempfile::tempdir().unwrap();
        assert!(
            HotplugMonitor::start(&[dir.path().join("missing")], Duration::from_millis(50))
                .is_err()
        );
    }

    #[test]
    fn dropping_the_monitor_joins_the_thread() {
        let dir = tempfile::tempdir().unwrap();
        let monitor =
            HotplugMonitor::start(&[dir.path().to_path_buf()], Duration::from_millis(50)).unwrap();
        let started = Instant::now();
        drop(monitor);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
