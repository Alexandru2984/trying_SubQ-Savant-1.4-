//! Static inventory assembly and the per-interval sampler that owns all
//! stateful collectors.
//!
//! This module is platform-neutral: it uses the Linux implementation selected
//! by `platform`.

use std::time::{Duration, Instant};

use crate::model::snapshot::{Inventory, Snapshot};
use crate::model::unix_millis;

#[cfg(target_os = "linux")]
use crate::platform::linux::battery::collect_batteries;
#[cfg(target_os = "linux")]
use crate::platform::linux::disk::collect_disks;
#[cfg(target_os = "linux")]
use crate::platform::linux::gpu::GpuPollingPolicy;
#[cfg(target_os = "linux")]
use crate::platform::linux::network::collect_network_info;
#[cfg(target_os = "linux")]
use crate::platform::linux::sysfs::list_dir;
#[cfg(target_os = "linux")]
use crate::platform::linux::system::{collect_dmi, collect_os_info, uptime_seconds};

/// Collect static hardware and platform inventory once.
pub fn collect_inventory() -> Inventory {
    #[cfg(target_os = "linux")]
    {
        let memory = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|contents| {
                crate::platform::linux::memory::parse_meminfo(&contents)
                    .get("MemTotal")
                    .copied()
            })
            .unwrap_or(0);
        Inventory {
            collected_at_ms: unix_millis(),
            hostname_redacted: true,
            cpu: crate::platform::linux::cpu::collect_cpu_info(),
            total_memory_bytes: memory,
            gpus: crate::platform::linux::gpu::collect_gpu_info(),
            disks: collect_disks(),
            network: collect_network_info(),
            dmi: collect_dmi(),
            os: collect_os_info(),
            uptime_s: uptime_seconds(),
            sensor_chips: list_dir("/sys/class/hwmon")
                .into_iter()
                .filter_map(|entry| {
                    std::fs::read_to_string(format!("/sys/class/hwmon/{entry}/name"))
                        .ok()
                        .map(|name| name.trim().to_string())
                })
                .collect(),
            pci_devices: crate::platform::linux::pci::collect_pci_devices(),
            usb_devices: crate::platform::linux::usb::collect_usb_devices(),
            storage_controllers:
                crate::platform::linux::storage_controllers::collect_storage_controllers(),
            memory_devices: crate::platform::linux::dmi_memory::collect_memory_devices(),
            thermal_limits: crate::platform::linux::sensors::collect_thermal_limits_from(
                std::path::Path::new("/sys/class/thermal"),
            ),
            errors: Vec::new(),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Inventory::default()
    }
}

/// Sampling cadence. Values are clamped to safe bounds by the settings layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplingConfig {
    pub interval: Duration,
    /// Sample processes every N ticks (they change more slowly and are costly).
    pub process_every: u32,
    /// Sample GPU telemetry every N ticks.
    pub gpu_every: u32,
    /// Sample idle-state, throttle and powercap diagnostics every N ticks.
    pub diagnostic_every: u32,
}

impl Default for SamplingConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            process_every: 2,
            gpu_every: 2,
            diagnostic_every: 5,
        }
    }
}

impl SamplingConfig {
    /// Clamp user-provided values to a conservative, bounded range.
    pub fn validated(interval_ms: u64, process_every: u32, gpu_every: u32) -> Self {
        Self {
            interval: Duration::from_millis(interval_ms.clamp(250, 10_000)),
            process_every: process_every.clamp(1, 30),
            gpu_every: gpu_every.clamp(1, 30),
            diagnostic_every: 5,
        }
    }
}

/// Owns all stateful collectors and produces coherent snapshots.
pub struct Sampler {
    #[cfg(target_os = "linux")]
    cpu: crate::platform::linux::cpu::CpuCollector,
    #[cfg(target_os = "linux")]
    memory: crate::platform::linux::memory::MemoryCollector,
    #[cfg(target_os = "linux")]
    disks: crate::platform::linux::disk::DiskCollector,
    #[cfg(target_os = "linux")]
    network: crate::platform::linux::network::NetworkCollector,
    #[cfg(target_os = "linux")]
    sensors: crate::platform::linux::sensors::SensorCollector,
    #[cfg(target_os = "linux")]
    gpu: crate::platform::linux::gpu::GpuCollector,
    #[cfg(target_os = "linux")]
    processes: crate::platform::linux::process::ProcessCollector,
    #[cfg(target_os = "linux")]
    powercap: crate::platform::linux::powercap::PowercapCollector,
    #[cfg(target_os = "linux")]
    idle: crate::platform::linux::cpu_diag::IdleStateCollector,
    #[cfg(target_os = "linux")]
    throttle: crate::platform::linux::cpu_diag::ThrottleCollector,
    #[cfg(target_os = "linux")]
    frequency: crate::platform::linux::cpu_diag::FrequencyResidencyCollector,
    #[cfg(target_os = "linux")]
    last_frequency: Vec<crate::model::snapshot::FrequencyResidency>,
    last_sample: Option<Instant>,
    last_process: Option<Instant>,
    last_gpu: Option<Instant>,
    last_gpus: Vec<crate::model::snapshot::GpuSample>,
    last_processes: Vec<crate::model::snapshot::ProcessSample>,
    last_gpu_ms: Option<u64>,
    last_process_ms: Option<u64>,
    last_diagnostics: Option<Instant>,
    last_diagnostics_ms: Option<u64>,
    last_idle: crate::model::snapshot::CpuIdleSample,
    last_throttle: crate::model::snapshot::ThrottleSample,
    last_power: Vec<crate::model::snapshot::PowerDomainSample>,
    tick: u32,
}

impl Sampler {
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self {
                cpu: Default::default(),
                memory: Default::default(),
                disks: Default::default(),
                network: Default::default(),
                sensors: Default::default(),
                gpu: crate::platform::linux::gpu::GpuCollector::new(GpuPollingPolicy::Conservative),
                processes: Default::default(),
                powercap: Default::default(),
                idle: Default::default(),
                throttle: Default::default(),
                frequency: Default::default(),
                last_frequency: Vec::new(),
                last_sample: None,
                last_process: None,
                last_gpu: None,
                last_gpus: Vec::new(),
                last_processes: Vec::new(),
                last_gpu_ms: None,
                last_process_ms: None,
                last_diagnostics: None,
                last_diagnostics_ms: None,
                last_idle: Default::default(),
                last_throttle: Default::default(),
                last_power: Default::default(),
                tick: 0,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self {
                last_sample: None,
                last_process: None,
                last_gpu: None,
                last_gpus: Vec::new(),
                last_processes: Vec::new(),
                last_gpu_ms: None,
                last_process_ms: None,
                last_diagnostics: None,
                last_diagnostics_ms: None,
                last_idle: Default::default(),
                last_throttle: Default::default(),
                last_power: Default::default(),
                tick: 0,
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub fn set_gpu_policy(&mut self, policy: GpuPollingPolicy) {
        self.gpu.set_policy(policy);
    }

    #[cfg(target_os = "linux")]
    pub fn gpu_nvml_status(&self) -> &'static str {
        self.gpu.nvml_status()
    }

    /// Take one snapshot. Individual collector failures are isolated and
    /// reported in `errors` rather than aborting the sample.
    pub fn sample(&mut self, config: &SamplingConfig) -> Snapshot {
        let collection_started = Instant::now();
        let now = Instant::now();
        let monotonic_elapsed = self
            .last_sample
            .map(|previous| now.duration_since(previous))
            .unwrap_or_default();
        let interval_ms = monotonic_elapsed.as_millis() as u64;
        self.last_sample = Some(now);
        self.tick = self.tick.wrapping_add(1);

        #[cfg(target_os = "linux")]
        {
            let mut cpu = self.cpu.sample(monotonic_elapsed);
            let memory = self.memory.sample(monotonic_elapsed);
            let disks = self.disks.sample(monotonic_elapsed);
            let networks = self.network.sample(monotonic_elapsed);
            let sensor_sample = self.sensors.sample(unix_millis());
            let timestamp = unix_millis();
            let gpu_due = self.tick.is_multiple_of(config.gpu_every) || self.last_gpu.is_none();
            let gpu_fresh;
            let gpus = if gpu_due {
                self.last_gpu = Some(now);
                self.last_gpu_ms = Some(timestamp);
                self.last_gpus = self.gpu.sample(timestamp);
                gpu_fresh = true;
                self.last_gpus.clone()
            } else {
                gpu_fresh = false;
                self.last_gpus.clone()
            };
            let process_due =
                self.tick.is_multiple_of(config.process_every) || self.last_process.is_none();
            let process_fresh;
            let processes = if process_due {
                let elapsed = self
                    .last_process
                    .map(|previous| now.duration_since(previous))
                    .unwrap_or(monotonic_elapsed);
                self.last_process = Some(now);
                self.last_process_ms = Some(timestamp);
                self.last_processes = self.processes.sample(elapsed);
                process_fresh = true;
                self.last_processes.clone()
            } else {
                process_fresh = false;
                self.last_processes.clone()
            };
            let diagnostics_due = self.tick.is_multiple_of(config.diagnostic_every)
                || self.last_diagnostics_ms.is_none();
            let diagnostics_fresh;
            let (power_domains, cpu_idle, throttling) = if diagnostics_due {
                // The counters advanced since the previous diagnostics, which
                // is several ticks ago.
                let elapsed = self
                    .last_diagnostics
                    .map(|previous| now.duration_since(previous))
                    .unwrap_or_default();
                self.last_diagnostics = Some(now);
                self.last_diagnostics_ms = Some(timestamp);
                self.last_power = self.powercap.sample(now);
                self.last_idle = self.idle.sample(elapsed);
                self.last_throttle = self.throttle.sample();
                self.last_frequency = self.frequency.sample(elapsed);
                diagnostics_fresh = true;
                (
                    self.last_power.clone(),
                    self.last_idle.clone(),
                    self.last_throttle.clone(),
                )
            } else {
                diagnostics_fresh = false;
                (
                    self.last_power.clone(),
                    self.last_idle.clone(),
                    self.last_throttle.clone(),
                )
            };
            cpu.frequency_residency = self.last_frequency.clone();
            Snapshot {
                sampled_at_ms: timestamp,
                interval_ms,
                collection_ms: collection_started.elapsed().as_secs_f64() * 1000.0,
                cpu,
                memory,
                disks,
                networks,
                sensors: sensor_sample.readings,
                sensor_limits: sensor_sample.limits,
                cooling_devices: sensor_sample.cooling_devices,
                gpus,
                gpu_fresh,
                gpu_sampled_at_ms: self.last_gpu_ms,
                gpu_nvml_status: Some(self.gpu.nvml_status().to_string()),
                batteries: collect_batteries(),
                processes,
                process_fresh,
                process_sampled_at_ms: self.last_process_ms,
                power_domains,
                cpu_idle,
                diagnostics_fresh,
                diagnostics_sampled_at_ms: self.last_diagnostics_ms,
                throttling,
                errors: Vec::new(),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let mut errors = Vec::new();
            errors.push(CollectorError {
                collector: "platform".to_string(),
                message: "no collectors for this platform".to_string(),
            });
            Snapshot {
                sampled_at_ms: timestamp,
                interval_ms,
                collection_ms: collection_started.elapsed().as_secs_f64() * 1000.0,
                errors,
                ..Default::default()
            }
        }
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_interval_is_clamped() {
        assert_eq!(
            SamplingConfig::validated(1, 0, 0).interval,
            Duration::from_millis(250)
        );
        assert_eq!(
            SamplingConfig::validated(999_999, 99, 99).interval,
            Duration::from_secs(10)
        );
        assert_eq!(SamplingConfig::validated(1000, 0, 99).process_every, 1);
        assert_eq!(SamplingConfig::validated(1000, 5, 99).gpu_every, 30);
    }

    #[test]
    fn slower_collectors_preserve_state_and_report_freshness() {
        let mut sampler = Sampler::new();
        let config = SamplingConfig::validated(250, 3, 2);
        let first = sampler.sample(&config);
        assert!(first.gpu_fresh && first.process_fresh);
        assert!(!first.processes.is_empty());

        let second = sampler.sample(&config); // GPU due, processes not
        assert!(second.gpu_fresh);
        assert!(!second.process_fresh);
        assert_eq!(second.processes.len(), first.processes.len());
        assert_eq!(second.process_sampled_at_ms, first.process_sampled_at_ms);

        let third = sampler.sample(&config); // processes due, GPU not
        assert!(!third.gpu_fresh);
        assert!(third.process_fresh);
        assert_eq!(third.gpus.len(), second.gpus.len());
        assert!(third.process_sampled_at_ms >= second.process_sampled_at_ms);
    }

    #[test]
    fn slow_diagnostics_are_cached_but_flagged_not_fresh() {
        let mut sampler = Sampler::new();
        let config = SamplingConfig {
            diagnostic_every: 3,
            ..SamplingConfig::validated(250, 1, 1)
        };
        let samples: Vec<_> = (0..6).map(|_| sampler.sample(&config)).collect();
        let fresh: Vec<bool> = samples
            .iter()
            .map(|sample| sample.diagnostics_fresh)
            .collect();
        assert_eq!(fresh, [true, false, true, false, false, true]);
        assert_eq!(
            samples[1].diagnostics_sampled_at_ms,
            samples[0].diagnostics_sampled_at_ms
        );
        assert_eq!(
            samples[1].cpu_idle.states.len(),
            samples[0].cpu_idle.states.len()
        );
        assert!(samples[5].diagnostics_sampled_at_ms >= samples[2].diagnostics_sampled_at_ms);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn diagnostics_use_the_time_since_the_previous_diagnostics() {
        use crate::platform::linux::cpu_diag::{IdleStateCollector, ThrottleCollector};

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("cpu0/cpuidle/state0");
        let throttle = root.path().join("cpu0/thermal_throttle");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&throttle).unwrap();
        std::fs::write(state.join("name"), "C1").unwrap();
        std::fs::write(state.join("usage"), "1").unwrap();
        std::fs::write(state.join("time"), "0").unwrap();
        std::fs::write(throttle.join("core_throttle_count"), "3").unwrap();

        let mut sampler = Sampler::new();
        sampler.idle = IdleStateCollector::with_root(root.path().into());
        sampler.throttle = ThrottleCollector::with_root(root.path().into());
        let config = SamplingConfig {
            diagnostic_every: 3,
            ..SamplingConfig::validated(250, 30, 30)
        };
        let started = Instant::now();
        assert!(sampler.sample(&config).diagnostics_fresh);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!sampler.sample(&config).diagnostics_fresh);
        // The processor was idle for a quarter of the whole period.
        let idle_us = started.elapsed().as_micros() / 4;
        std::fs::write(state.join("time"), idle_us.to_string()).unwrap();
        let sample = sampler.sample(&config);
        assert!(sample.diagnostics_fresh);
        let residency = sample.cpu_idle.states[0].residency_percent.unwrap();
        assert!((1.0..=26.0).contains(&residency), "{residency}");
        assert_eq!(sample.throttling.per_core[0].count, 3);
    }

    #[test]
    fn sampler_produces_coherent_snapshots() {
        let mut sampler = Sampler::new();
        let config = SamplingConfig::default();
        let first = sampler.sample(&config);
        // /proc/stat advances in 10 ms jiffies; wait long enough for a real
        // delta instead of assuming the two calls straddle a tick.
        std::thread::sleep(Duration::from_millis(60));
        let second = sampler.sample(&config);
        assert!(second.sampled_at_ms >= first.sampled_at_ms);
        assert!(second.interval_ms >= first.interval_ms);
        // Utilization exists only after a previous counter sample.
        #[cfg(target_os = "linux")]
        {
            assert!(second.cpu.total_usage_percent.is_some());
            assert!(second.memory.total_bytes > 0);
        }
    }
}
