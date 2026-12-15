//! Background sampling engine.
//!
//! One worker thread owns the collectors. Live snapshots go into a single
//! shared "latest" slot: a new snapshot replaces an unconsumed older one, so
//! the dashboard always shows the newest coherent telemetry and the oldest
//! data is the data that is discarded. Replacements are counted.
//!
//! Recording is independent of the UI: the worker feeds a bounded recording
//! queue owned by a dedicated writer thread. A slow or blocked dashboard can
//! therefore never lose recorded samples; only the bounded recording queue can
//! overflow, and that is counted and reported.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::inventory::{Sampler, SamplingConfig};
use crate::model::snapshot::Snapshot;
use crate::platform::linux::gpu::GpuPollingPolicy;
use crate::storage::{RecordingFeed, sample_rows_from_snapshot};

/// Commands accepted by the sampling worker.
#[derive(Clone)]
pub enum SamplingCommand {
    Pause,
    Resume,
    SetGpuPolicy(GpuPollingPolicy),
    SetConfig(SamplingConfig),
    StartRecording(RecordingFeed, std::sync::mpsc::Sender<()>),
    StopRecording(std::sync::mpsc::Sender<()>),
    SetRecordingPaused(bool),
    Shutdown,
}

/// Handle to the background sampler.
pub struct SamplingEngine {
    latest: Arc<Mutex<Option<Snapshot>>>,
    commands: Sender<SamplingCommand>,
    handle: Option<JoinHandle<()>>,
    replaced: Arc<AtomicU64>,
    paused: bool,
}

impl SamplingEngine {
    /// Start sampling with the given cadence and GPU policy.
    pub fn start(config: SamplingConfig, gpu_policy: GpuPollingPolicy) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let replaced = Arc::new(AtomicU64::new(0));
        let (commands, command_rx) = channel();
        let worker_latest = Arc::clone(&latest);
        let worker_replaced = Arc::clone(&replaced);
        let handle = std::thread::Builder::new()
            .name("hardwarescope-sampler".to_string())
            .spawn(move || {
                let mut sampler = Sampler::new();
                sampler.set_gpu_policy(gpu_policy);
                run_worker(sampler, config, worker_latest, command_rx, worker_replaced);
            })
            .ok();
        Self {
            latest,
            commands,
            handle,
            replaced,
            paused: false,
        }
    }

    /// Take the newest snapshot, if one arrived since the last call.
    pub fn try_latest(&mut self) -> Option<Snapshot> {
        let mut slot = self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.take()
    }

    /// Number of unconsumed snapshots replaced by newer ones.
    pub fn replaced_snapshots(&self) -> u64 {
        self.replaced.load(Ordering::Relaxed)
    }

    pub fn pause(&mut self) {
        if !self.paused {
            self.paused = true;
            let _ = self.commands.send(SamplingCommand::Pause);
        }
    }

    pub fn resume(&mut self) {
        if self.paused {
            self.paused = false;
            let _ = self.commands.send(SamplingCommand::Resume);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn set_gpu_policy(&mut self, policy: GpuPollingPolicy) {
        let _ = self.commands.send(SamplingCommand::SetGpuPolicy(policy));
    }

    /// Reconfigure cadence in place. Recording and collector state are kept.
    pub fn set_config(&mut self, config: SamplingConfig) {
        let _ = self.commands.send(SamplingCommand::SetConfig(config));
    }

    /// Begin forwarding snapshots to a recording writer.
    pub fn start_recording(&mut self, feed: RecordingFeed) {
        let (acknowledged, _receiver) = std::sync::mpsc::channel();
        let _ = self
            .commands
            .send(SamplingCommand::StartRecording(feed, acknowledged));
    }

    /// Attach a recording feed and wait, bounded, until the worker confirms it.
    /// Returns false when the worker is gone or did not answer.
    pub fn start_recording_sync(&mut self, feed: RecordingFeed) -> bool {
        let (acknowledged, receiver) = std::sync::mpsc::channel();
        if self
            .commands
            .send(SamplingCommand::StartRecording(feed, acknowledged))
            .is_err()
        {
            return false;
        }
        receiver.recv_timeout(Duration::from_secs(5)).is_ok()
    }

    /// Ask the worker to stop forwarding snapshots (fire and forget).
    pub fn stop_recording(&mut self) {
        let (acknowledged, _receiver) = std::sync::mpsc::channel();
        let _ = self
            .commands
            .send(SamplingCommand::StopRecording(acknowledged));
    }

    /// Detach the recording feed and wait, bounded, for the worker to confirm.
    /// After `true` is returned the sampler can no longer submit to the feed.
    pub fn stop_recording_sync(&mut self, timeout: Duration) -> bool {
        let (acknowledged, receiver) = std::sync::mpsc::channel();
        if self
            .commands
            .send(SamplingCommand::StopRecording(acknowledged))
            .is_err()
        {
            return false;
        }
        receiver.recv_timeout(timeout).is_ok()
    }

    pub fn set_recording_paused(&mut self, paused: bool) {
        let _ = self
            .commands
            .send(SamplingCommand::SetRecordingPaused(paused));
    }

    /// Stop the worker and wait for it to exit.
    pub fn shutdown(&mut self) {
        let _ = self.commands.send(SamplingCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SamplingEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Publish one snapshot: feed recording first (it must not depend on UI
/// consumption), then replace the live slot.
fn publish(
    latest: &Mutex<Option<Snapshot>>,
    replaced: &AtomicU64,
    recording: Option<&RecordingFeed>,
    snapshot: Snapshot,
) {
    if let Some(feed) = recording {
        feed.submit(sample_rows_from_snapshot(&snapshot));
    }
    let mut slot = latest
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.replace(snapshot).is_some() {
        replaced.fetch_add(1, Ordering::Relaxed);
    }
}

fn run_worker(
    mut sampler: Sampler,
    mut config: SamplingConfig,
    latest: Arc<Mutex<Option<Snapshot>>>,
    commands: Receiver<SamplingCommand>,
    replaced: Arc<AtomicU64>,
) {
    // Warm up immediately so the dashboard is populated without waiting a
    // full interval for the first snapshot.
    publish(&latest, &replaced, None, sampler.sample(&config));
    let mut paused = false;
    let mut recording: Option<RecordingFeed> = None;
    let mut recording_paused = false;
    loop {
        let wait = if paused {
            Duration::from_millis(500)
        } else {
            config.interval
        };
        match commands.recv_timeout(wait) {
            Ok(SamplingCommand::Shutdown)
            | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(SamplingCommand::Pause) => paused = true,
            Ok(SamplingCommand::Resume) => paused = false,
            Ok(SamplingCommand::SetGpuPolicy(policy)) => sampler.set_gpu_policy(policy),
            Ok(SamplingCommand::SetConfig(new_config)) => config = new_config,
            Ok(SamplingCommand::StartRecording(feed, acknowledged)) => {
                recording = Some(feed);
                recording_paused = false;
                let _ = acknowledged.send(());
            }
            Ok(SamplingCommand::StopRecording(acknowledged)) => {
                recording = None;
                recording_paused = false;
                let _ = acknowledged.send(());
            }
            Ok(SamplingCommand::SetRecordingPaused(value)) => {
                recording_paused = value;
                if let Some(feed) = &recording {
                    feed.set_paused(value);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if paused {
                    continue;
                }
                let snapshot = sampler.sample(&config);
                let sink = if recording_paused {
                    None
                } else {
                    recording.as_ref()
                };
                publish(&latest, &replaced, sink, snapshot);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile_lock::ProfileLock;
    use crate::storage::RecordingSession;
    use std::time::{Duration, Instant};

    fn wait_for_snapshot(engine: &mut SamplingEngine, timeout: Duration) -> Option<Snapshot> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(snapshot) = engine.try_latest() {
                return Some(snapshot);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn live_slot_keeps_the_newest_snapshot() {
        let latest = Mutex::new(None);
        let replaced = AtomicU64::new(0);
        for at in 1..=3u64 {
            publish(
                &latest,
                &replaced,
                None,
                Snapshot {
                    sampled_at_ms: at,
                    ..Default::default()
                },
            );
        }
        let slot = latest.lock().unwrap();
        assert_eq!(
            slot.as_ref().unwrap().sampled_at_ms,
            3,
            "newest sample must win"
        );
        assert_eq!(
            replaced.load(Ordering::Relaxed),
            2,
            "two older samples were evicted"
        );
    }

    #[test]
    fn samples_pause_and_resume() {
        let config = SamplingConfig::validated(250, 1, 1);
        let mut engine = SamplingEngine::start(config, GpuPollingPolicy::Conservative);
        let first = wait_for_snapshot(&mut engine, Duration::from_secs(5)).expect("first snapshot");
        assert!(first.sampled_at_ms > 0);

        engine.pause();
        std::thread::sleep(Duration::from_millis(600));
        let _ = engine.try_latest();
        std::thread::sleep(Duration::from_millis(700));
        assert!(engine.try_latest().is_none(), "no samples while paused");

        engine.resume();
        assert!(wait_for_snapshot(&mut engine, Duration::from_secs(5)).is_some());
        engine.shutdown();
    }

    #[test]
    fn recording_continues_when_the_ui_never_reads() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("rec.sqlite3");
        let mut engine = SamplingEngine::start(
            SamplingConfig::validated(250, 1, 1),
            GpuPollingPolicy::Conservative,
        );
        let session =
            RecordingSession::start(&database, "engine", 250, Duration::from_millis(500)).unwrap();
        let feed = session.feed();
        assert!(
            engine.start_recording_sync(feed.clone()),
            "the sampler must acknowledge recording attachment"
        );

        // Observable condition with a bounded deadline; no fixed "enough time"
        // assumption and no UI snapshot consumption.
        let wait_for_samples = |feed: &crate::storage::RecordingFeed, minimum: u64| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while feed.status().samples_written < minimum && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            feed.status().samples_written
        };
        let first = wait_for_samples(&feed, 1);
        assert!(first > 0, "no samples recorded: {:?}", feed.status());

        // Reconfiguring cadence must not detach the recording.
        engine.set_config(SamplingConfig::validated(250, 1, 1));
        let second = wait_for_samples(&feed, first + 1);
        assert!(
            second > first,
            "reconfiguration detached the recording: {:?}",
            feed.status()
        );

        engine.stop_recording();
        let status = session.stop();
        engine.shutdown();
        assert_eq!(
            status.state,
            crate::storage::RecordingState::Completed,
            "{status:?}"
        );
        assert!(status.samples_written > 0);
        let storage = crate::storage::Storage::open_read_only(&database).unwrap();
        assert!(storage.sample_count(status.session_id).unwrap() > 0);
    }

    #[test]
    fn stopping_recording_is_synchronized_with_the_producer() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("stop.sqlite3");
        let mut engine = SamplingEngine::start(
            SamplingConfig::validated(250, 1, 1),
            GpuPollingPolicy::Conservative,
        );
        let session =
            RecordingSession::start(&database, "stop", 250, Duration::from_millis(500)).unwrap();
        let feed = session.feed();
        assert!(engine.start_recording_sync(feed.clone()));
        let deadline = Instant::now() + Duration::from_secs(20);
        while feed.status().samples_written == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(feed.status().samples_written > 0);
        assert!(
            engine.stop_recording_sync(Duration::from_secs(5)),
            "the worker must acknowledge producer detachment"
        );
        let status = session.stop();
        engine.shutdown();
        assert_eq!(
            status.state,
            crate::storage::RecordingState::Completed,
            "{status:?}"
        );
        assert!(status.error.is_none());
        let storage = crate::storage::Storage::open_read_only(&database).unwrap();
        assert_eq!(
            storage.sample_count(status.session_id).unwrap(),
            status.samples_written
        );
    }

    #[test]
    fn stopping_after_worker_shutdown_is_reported() {
        let mut engine = SamplingEngine::start(
            SamplingConfig::validated(250, 1, 1),
            GpuPollingPolicy::Conservative,
        );
        engine.shutdown();
        assert!(!engine.stop_recording_sync(Duration::from_millis(100)));
    }

    #[test]
    fn isolated_profiles_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        let first = ProfileLock::acquire(&dir.path().join("a.lock")).unwrap();
        let second = ProfileLock::acquire(&dir.path().join("b.lock")).unwrap();
        assert!(first.is_some());
        assert!(second.is_some());
    }
}
