//! Operating-context classification for statistical baselines.
//!
//! A temperature sample taken while the machine is idle is not directly
//! comparable with one taken during a sustained GPU workload, nor is a
//! battery-powered sample comparable with one taken on AC. This module turns
//! the existing coherent snapshot into a small, explicit context key. The
//! thresholds below are screening heuristics, not manufacturer limits.

use serde::{Deserialize, Serialize};

use crate::model::snapshot::{SensorCategory, Snapshot};

/// Where the machine is drawing power from, when the platform reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

/// Dominant workload inferred from bounded telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadClass {
    Idle,
    Cpu,
    Gpu,
    Memory,
    Storage,
    Mixed,
}

/// Thermal operating region. `Saturated` requires a kernel throttle counter;
/// a high temperature alone is only `Elevated`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalState {
    Normal,
    Elevated,
    Saturated,
}

/// Whether this sample is a startup sample or follows a suspend/resume gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleState {
    Running,
    Startup,
    Resume,
}

/// Coarse operating context. It is intentionally small and explainable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatingContext {
    pub power: PowerSource,
    pub workload: WorkloadClass,
    pub thermal: ThermalState,
    pub lifecycle: LifecycleState,
}

impl OperatingContext {
    /// Deterministic 64-bit key used to separate detector baselines.
    pub fn key(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for byte in [
            self.power as u8,
            self.workload as u8,
            self.thermal as u8,
            self.lifecycle as u8,
        ] {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// Whether the transition invalidates all prior baselines.
    pub fn requires_reset(&self, previous: &Self) -> bool {
        self.lifecycle == LifecycleState::Resume
            || self.power != previous.power
            || (self.thermal == ThermalState::Saturated
                && previous.thermal != ThermalState::Saturated)
    }
}

/// Result of observing one snapshot through the context tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextObservation {
    pub context: OperatingContext,
    pub previous: Option<OperatingContext>,
    pub changed: bool,
    pub suspend_resume: bool,
    pub startup: bool,
}

/// Stateful classifier. It never reads hardware directly; it only consumes the
/// coherent snapshot produced by the sampler.
#[derive(Debug, Default)]
pub struct ContextTracker {
    previous: Option<OperatingContext>,
    previous_at_ms: Option<u64>,
}

impl ContextTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, snapshot: &Snapshot) -> ContextObservation {
        let startup = self.previous.is_none();
        let suspend_resume = !startup
            && (snapshot.interval_ms > 10_000
                || self.previous_at_ms.is_some_and(|previous| {
                    snapshot.sampled_at_ms.saturating_sub(previous) > 10_000
                }));
        let lifecycle = if startup {
            LifecycleState::Startup
        } else if suspend_resume {
            LifecycleState::Resume
        } else {
            LifecycleState::Running
        };
        let context = OperatingContext {
            power: classify_power(snapshot),
            workload: classify_workload(snapshot),
            thermal: classify_thermal(snapshot),
            lifecycle,
        };
        let previous = self.previous;
        let changed = previous != Some(context);
        self.previous = Some(context);
        self.previous_at_ms = Some(snapshot.sampled_at_ms);
        ContextObservation {
            context,
            previous,
            changed,
            suspend_resume,
            startup,
        }
    }
}

fn classify_power(snapshot: &Snapshot) -> PowerSource {
    if snapshot.batteries.is_empty() {
        return PowerSource::Unknown;
    }
    let discharging = snapshot.batteries.iter().any(|battery| {
        battery.status.eq_ignore_ascii_case("discharging") || battery.ac_online == Some(false)
    });
    if discharging {
        return PowerSource::Battery;
    }
    if snapshot
        .batteries
        .iter()
        .any(|battery| battery.ac_online == Some(true))
        || snapshot.batteries.iter().any(|battery| {
            battery.status.eq_ignore_ascii_case("charging")
                || battery.status.eq_ignore_ascii_case("full")
        })
    {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    }
}

fn classify_workload(snapshot: &Snapshot) -> WorkloadClass {
    let cpu = snapshot.cpu.total_usage_percent.unwrap_or(0.0).max(0.0);
    let gpu = if snapshot.gpu_fresh {
        snapshot
            .gpus
            .iter()
            .filter_map(|gpu| gpu.utilization_percent)
            .reduce(f64::max)
            .unwrap_or(0.0)
            .max(0.0)
    } else {
        0.0
    };
    let pressure = snapshot.memory.pressure_some_avg10.unwrap_or(0.0).max(0.0);
    let swap_active = snapshot.memory.swap_in_bytes_per_sec.unwrap_or(0.0) > 0.0
        || snapshot.memory.swap_out_bytes_per_sec.unwrap_or(0.0) > 0.0;
    let memory = if swap_active {
        pressure.max(50.0)
    } else {
        pressure
    };
    let storage = snapshot
        .disks
        .iter()
        .filter_map(|disk| disk.utilization_percent)
        .reduce(f64::max)
        .unwrap_or(0.0)
        .max(0.0);

    let scores = [
        (WorkloadClass::Cpu, cpu),
        (WorkloadClass::Gpu, gpu),
        (WorkloadClass::Memory, memory),
        (WorkloadClass::Storage, storage),
    ];
    let (class, score) = scores
        .into_iter()
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .unwrap_or((WorkloadClass::Mixed, 0.0));
    if score < 15.0 {
        WorkloadClass::Idle
    } else if score < 50.0 {
        WorkloadClass::Mixed
    } else {
        class
    }
}

fn classify_thermal(snapshot: &Snapshot) -> ThermalState {
    let throttle_delta = snapshot.throttling.package_delta.unwrap_or(0)
        + snapshot
            .throttling
            .per_core
            .iter()
            .filter_map(|core| core.delta)
            .sum::<u64>();
    if throttle_delta > 0 {
        return ThermalState::Saturated;
    }
    let sensor_temperature = snapshot
        .sensors
        .iter()
        .filter(|sensor| sensor.category == SensorCategory::Temperature)
        .filter_map(|sensor| sensor.value)
        .reduce(f64::max);
    let gpu_temperature = if snapshot.gpu_fresh {
        snapshot
            .gpus
            .iter()
            .filter_map(|gpu| gpu.temperature_c)
            .reduce(f64::max)
    } else {
        None
    };
    let hottest = sensor_temperature
        .into_iter()
        .chain(gpu_temperature)
        .reduce(f64::max);
    if hottest.is_some_and(|temperature| temperature >= 85.0) {
        ThermalState::Elevated
    } else {
        ThermalState::Normal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::snapshot::{BatterySample, CpuSample, DiskSample, GpuSample, MemorySample};

    fn snapshot() -> Snapshot {
        Snapshot {
            sampled_at_ms: 1_000,
            interval_ms: 1_000,
            ..Snapshot::default()
        }
    }

    #[test]
    fn idle_and_busy_workloads_are_distinguished() {
        let idle = snapshot();
        assert_eq!(classify_workload(&idle), WorkloadClass::Idle);

        let busy = Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(90.0),
                ..CpuSample::default()
            },
            ..Snapshot::default()
        };
        assert_eq!(classify_workload(&busy), WorkloadClass::Cpu);
    }

    #[test]
    fn storage_and_memory_workloads_are_distinguished() {
        let storage = Snapshot {
            disks: vec![DiskSample {
                utilization_percent: Some(90.0),
                ..DiskSample::default()
            }],
            ..Snapshot::default()
        };
        assert_eq!(classify_workload(&storage), WorkloadClass::Storage);

        let memory = Snapshot {
            memory: MemorySample {
                pressure_some_avg10: Some(30.0),
                swap_in_bytes_per_sec: Some(1024.0),
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        assert_eq!(classify_workload(&memory), WorkloadClass::Memory);
    }

    #[test]
    fn gpu_workload_requires_fresh_telemetry() {
        let mut gpu = snapshot();
        gpu.gpus = vec![GpuSample {
            id: "gpu0".to_string(),
            utilization_percent: Some(95.0),
            ..GpuSample::default()
        }];
        gpu.gpu_fresh = false;
        assert_eq!(classify_workload(&gpu), WorkloadClass::Idle);
        gpu.gpu_fresh = true;
        assert_eq!(classify_workload(&gpu), WorkloadClass::Gpu);
    }

    #[test]
    fn battery_and_ac_are_reported_when_known() {
        let mut value = snapshot();
        value.batteries = vec![BatterySample {
            ac_online: Some(false),
            status: "Discharging".to_string(),
            ..BatterySample::default()
        }];
        assert_eq!(classify_power(&value), PowerSource::Battery);
        value.batteries[0].ac_online = Some(true);
        value.batteries[0].status = "Charging".to_string();
        assert_eq!(classify_power(&value), PowerSource::Ac);
    }

    #[test]
    fn throttle_counter_is_thermal_saturation_not_just_temperature() {
        let mut value = snapshot();
        value.sensors = vec![crate::model::snapshot::SensorReading {
            id: "test:temp".to_string(),
            chip: "test".to_string(),
            device: None,
            label: "temp".to_string(),
            category: SensorCategory::Temperature,
            unit: crate::model::units::Unit::Celsius,
            availability: crate::model::availability::Availability::Available,
            value: Some(90.0),
            source: "test".to_string(),
            timestamp_ms: 1_000,
        }];
        assert_eq!(classify_thermal(&value), ThermalState::Elevated);
        value.throttling.package_delta = Some(1);
        assert_eq!(classify_thermal(&value), ThermalState::Saturated);
    }

    #[test]
    fn tracker_detects_resume_and_changes_context() {
        let mut tracker = ContextTracker::new();
        let first = tracker.observe(&snapshot());
        assert!(first.startup);
        assert_eq!(first.context.lifecycle, LifecycleState::Startup);

        let second = tracker.observe(&Snapshot {
            sampled_at_ms: 2_000,
            interval_ms: 1_000,
            ..Snapshot::default()
        });
        assert!(!second.suspend_resume);
        assert_eq!(second.context.lifecycle, LifecycleState::Running);

        let resumed = tracker.observe(&Snapshot {
            sampled_at_ms: 60_000,
            interval_ms: 58_000,
            ..Snapshot::default()
        });
        assert!(resumed.suspend_resume);
        assert_eq!(resumed.context.lifecycle, LifecycleState::Resume);
    }

    #[test]
    fn context_key_is_stable_and_mode_sensitive() {
        let base = OperatingContext {
            power: PowerSource::Ac,
            workload: WorkloadClass::Idle,
            thermal: ThermalState::Normal,
            lifecycle: LifecycleState::Running,
        };
        assert_eq!(base.key(), base.key());
        let busy = OperatingContext {
            workload: WorkloadClass::Cpu,
            ..base
        };
        assert_ne!(base.key(), busy.key());
        assert!(!busy.requires_reset(&base));
    }
}
