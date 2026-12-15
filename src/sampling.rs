//! Background sampling engine.
//!
//! One worker thread owns the collectors. Snapshots travel through a bounded
//! channel; when the UI cannot keep up the oldest samples are dropped and
//! counted instead of growing memory without limit. Commands (pause, resume,
//! GPU policy, shutdown) share a separate channel.

use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::inventory::{Sampler, SamplingConfig};
use crate::model::snapshot::Snapshot;

/// Capacity of the pending-snapshot queue.
pub const SNAPSHOT_QUEUE_CAPACITY: usize = 4;

/// Commands accepted by the sampling worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamplingCommand {
    Pause,
    Resume,
    SetGpuPolicy(crate::platform::linux::gpu::GpuPollingPolicy),
    Shutdown,
}

/// Handle to the background sampler.
pub struct SamplingEngine {
    snapshots: Receiver<Snapshot>,
    commands: Sender<SamplingCommand>,
    handle: Option<JoinHandle<()>>,
    dropped: Arc<AtomicU64>,
    paused: bool,
}

impl SamplingEngine {
    /// Start sampling with the given cadence and GPU policy.
    pub fn start(
        config: SamplingConfig,
        gpu_policy: crate::platform::linux::gpu::GpuPollingPolicy,
    ) -> Self {
        let (snapshot_tx, snapshots) = sync_channel(SNAPSHOT_QUEUE_CAPACITY);
        let (commands, command_rx) = channel();
        let dropped = Arc::new(AtomicU64::new(0));
        let worker_dropped = Arc::clone(&dropped);
        let handle = std::thread::Builder::new()
            .name("hardwarescope-sampler".to_string())
            .spawn(move || {
                let mut sampler = Sampler::new();
                sampler.set_gpu_policy(gpu_policy);
                run_worker(sampler, config, snapshot_tx, command_rx, worker_dropped);
            })
            .ok();
        Self {
            snapshots,
            commands,
            handle,
            dropped,
            paused: false,
        }
    }

    /// Drain pending snapshots and return the most recent one.
    pub fn try_latest(&mut self) -> Option<Snapshot> {
        let mut latest = None;
        while let Ok(snapshot) = self.snapshots.try_recv() {
            latest = Some(snapshot);
        }
        latest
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

    pub fn set_gpu_policy(&mut self, policy: crate::platform::linux::gpu::GpuPollingPolicy) {
        let _ = self.commands.send(SamplingCommand::SetGpuPolicy(policy));
    }

    /// Number of snapshots discarded because the consumer was too slow.
    pub fn dropped_snapshots(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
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

fn run_worker(
    mut sampler: Sampler,
    config: SamplingConfig,
    snapshots: std::sync::mpsc::SyncSender<Snapshot>,
    commands: Receiver<SamplingCommand>,
    dropped: Arc<AtomicU64>,
) {
    // Warm up immediately so the dashboard is populated without waiting a
    // full interval for the first snapshot.
    let _ = snapshots.try_send(sampler.sample(&config));
    let mut paused = false;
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
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if paused {
                    continue;
                }
                let snapshot = sampler.sample(&config);
                if snapshots.try_send(snapshot).is_err() {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::linux::gpu::GpuPollingPolicy;

    fn wait_for_snapshot(engine: &mut SamplingEngine, timeout: Duration) -> Option<Snapshot> {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if let Some(snapshot) = engine.try_latest() {
                return Some(snapshot);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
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
        assert_eq!(engine.dropped_snapshots(), 0);
    }
}
