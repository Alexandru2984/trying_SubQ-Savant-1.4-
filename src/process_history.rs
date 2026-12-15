//! Opt-in, bounded per-process resource history.
//!
//! A process is identified by PID *and* start time. A recycled PID therefore
//! never inherits another process's history. Tracking is explicit (pin) and
//! session-scoped; nothing is persisted by default.

use std::collections::BTreeMap;

use crate::history::{RingBuffer, SeriesPoint};
use crate::model::snapshot::ProcessSample;

/// Maximum simultaneously pinned processes.
pub const MAX_TRACKED_PROCESSES: usize = 8;
/// Maximum retained points per series.
pub const MAX_PROCESS_POINTS: usize = 300;

/// Stable process identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessKey {
    pub pid: u32,
    /// Process start time in milliseconds since boot.
    pub start_time_ms: u64,
}

impl ProcessKey {
    /// Identity requires the kernel-reported start time; a process without it
    /// is not pinned rather than being tracked by a reusable PID alone.
    pub fn from_sample(sample: &ProcessSample) -> Option<Self> {
        let start = sample.start_time_s?;
        if !start.is_finite() || start < 0.0 {
            return None;
        }
        Some(Self {
            pid: sample.pid,
            start_time_ms: (start * 1000.0).round() as u64,
        })
    }
}

/// Bounded history for one pinned process.
#[derive(Debug, Clone)]
pub struct ProcessTrack {
    pub key: ProcessKey,
    pub name: String,
    pub cpu: RingBuffer<SeriesPoint>,
    pub rss: RingBuffer<SeriesPoint>,
    pub io_read: RingBuffer<SeriesPoint>,
    pub io_write: RingBuffer<SeriesPoint>,
    pub threads: RingBuffer<SeriesPoint>,
    pub last_seen_ms: u64,
    /// True after the exact process identity disappeared.
    pub ended: bool,
}

impl ProcessTrack {
    fn new(key: ProcessKey, name: String, at_ms: u64) -> Self {
        Self {
            key,
            name,
            cpu: RingBuffer::new(MAX_PROCESS_POINTS),
            rss: RingBuffer::new(MAX_PROCESS_POINTS),
            io_read: RingBuffer::new(MAX_PROCESS_POINTS),
            io_write: RingBuffer::new(MAX_PROCESS_POINTS),
            threads: RingBuffer::new(MAX_PROCESS_POINTS),
            last_seen_ms: at_ms,
            ended: false,
        }
    }
}

/// Explicitly selected process histories.
#[derive(Debug)]
pub struct ProcessHistoryStore {
    tracks: BTreeMap<ProcessKey, ProcessTrack>,
    capacity: usize,
}

impl Default for ProcessHistoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessHistoryStore {
    pub fn new() -> Self {
        Self {
            tracks: BTreeMap::new(),
            capacity: MAX_TRACKED_PROCESSES,
        }
    }

    pub fn is_pinned(&self, sample: &ProcessSample) -> bool {
        ProcessKey::from_sample(sample).is_some_and(|key| self.tracks.contains_key(&key))
    }

    /// Pin one process, returning its stable key.
    pub fn pin(&mut self, sample: &ProcessSample, at_ms: u64) -> Result<ProcessKey, String> {
        let key = ProcessKey::from_sample(sample)
            .ok_or_else(|| "process has no stable start time".to_string())?;
        if self.tracks.contains_key(&key) {
            return Ok(key);
        }
        if self.tracks.len() >= self.capacity {
            return Err(format!(
                "at most {MAX_TRACKED_PROCESSES} processes can be tracked"
            ));
        }
        self.tracks
            .insert(key, ProcessTrack::new(key, sample.name.clone(), at_ms));
        Ok(key)
    }

    pub fn unpin(&mut self, key: &ProcessKey) -> bool {
        self.tracks.remove(key).is_some()
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn keys(&self) -> Vec<ProcessKey> {
        self.tracks.keys().copied().collect()
    }

    pub fn track(&self, key: &ProcessKey) -> Option<&ProcessTrack> {
        self.tracks.get(key)
    }

    pub fn tracks(&self) -> impl Iterator<Item = &ProcessTrack> {
        self.tracks.values()
    }

    /// Update pinned tracks from one fresh process snapshot.
    ///
    /// Only an exact PID + start-time match is updated. A new process that
    /// reuses a PID is ignored, and the old track is marked ended.
    pub fn observe(&mut self, processes: &[ProcessSample], at_ms: u64) {
        let mut seen = std::collections::HashSet::new();
        for sample in processes {
            let Some(key) = ProcessKey::from_sample(sample) else {
                continue;
            };
            if let Some(track) = self.tracks.get_mut(&key) {
                track.name = sample.name.clone();
                track.last_seen_ms = at_ms;
                track.ended = false;
                track.cpu.push(SeriesPoint {
                    at_ms,
                    value: sample.cpu_percent,
                });
                track.rss.push(SeriesPoint {
                    at_ms,
                    value: sample.rss_bytes.map(|value| value as f64),
                });
                track.io_read.push(SeriesPoint {
                    at_ms,
                    value: sample.read_bytes.map(|value| value as f64),
                });
                track.io_write.push(SeriesPoint {
                    at_ms,
                    value: sample.write_bytes.map(|value| value as f64),
                });
                track.threads.push(SeriesPoint {
                    at_ms,
                    value: sample.threads.map(|value| value as f64),
                });
                seen.insert(key);
            }
        }
        for (key, track) in &mut self.tracks {
            if !seen.contains(key) {
                track.ended = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, start: f64, name: &str) -> ProcessSample {
        ProcessSample {
            pid,
            name: name.to_string(),
            start_time_s: Some(start),
            cpu_percent: Some(1.0),
            rss_bytes: Some(1024),
            threads: Some(2),
            ..ProcessSample::default()
        }
    }

    #[test]
    fn pinning_requires_identity_and_is_bounded() {
        let mut store = ProcessHistoryStore::new();
        let anonymous = ProcessSample {
            pid: 10,
            start_time_s: None,
            ..ProcessSample::default()
        };
        assert!(store.pin(&anonymous, 1).is_err());

        for index in 0..MAX_TRACKED_PROCESSES as u32 {
            store.pin(&process(index + 1, 1.0, "worker"), 1).unwrap();
        }
        assert_eq!(store.len(), MAX_TRACKED_PROCESSES);
        assert!(store.pin(&process(999, 1.0, "one-too-many"), 1).is_err());
        // The same identity is idempotent.
        let first = ProcessKey {
            pid: 1,
            start_time_ms: 1000,
        };
        assert_eq!(store.pin(&process(1, 1.0, "worker"), 2).unwrap(), first);
        assert_eq!(store.len(), MAX_TRACKED_PROCESSES);
    }

    #[test]
    fn pid_reuse_never_inherits_history() {
        let mut store = ProcessHistoryStore::new();
        let old = process(42, 10.0, "old");
        let key = store.pin(&old, 100).unwrap();
        store.observe(&[old], 200);
        assert_eq!(store.track(&key).unwrap().cpu.len(), 1);

        // Same PID, different start time: a different process.
        let reused = process(42, 20.0, "new");
        store.observe(std::slice::from_ref(&reused), 300);
        let track = store.track(&key).unwrap();
        assert!(track.ended, "the old identity must be marked ended");
        assert_eq!(track.cpu.len(), 1, "no samples are transferred");
        assert_eq!(track.name, "old");
        assert!(!store.is_pinned(&reused));
    }

    #[test]
    fn disappearance_and_reappearance_are_tracked() {
        let mut store = ProcessHistoryStore::new();
        let sample = process(7, 3.0, "daemon");
        let key = store.pin(&sample, 1).unwrap();
        store.observe(&[], 2);
        assert!(store.track(&key).unwrap().ended);
        store.observe(&[sample], 3);
        assert!(!store.track(&key).unwrap().ended);
        assert_eq!(store.track(&key).unwrap().last_seen_ms, 3);
    }

    #[test]
    fn history_is_bounded_and_unpin_removes_it() {
        let mut store = ProcessHistoryStore::new();
        let sample = process(5, 1.0, "app");
        let key = store.pin(&sample, 0).unwrap();
        for index in 0..(MAX_PROCESS_POINTS as u64 + 50) {
            store.observe(std::slice::from_ref(&sample), index);
        }
        assert_eq!(store.track(&key).unwrap().cpu.len(), MAX_PROCESS_POINTS);
        assert!(store.unpin(&key));
        assert!(store.track(&key).is_none());
        assert!(store.is_empty());
    }
}
