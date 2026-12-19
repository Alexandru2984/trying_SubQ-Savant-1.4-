//! Structured snapshots produced by collectors and consumed by the UI,
//! history storage, reports and the headless CLI.
//!
//! Optional numeric fields mean "unavailable", never zero. Static strings are
//! `Option<String>` because a property may simply not exist on a device.

use super::devices::{DmiMemoryInventory, PciDevice, StorageController, UsbDevice};
use super::{Availability, Unit};
use serde::{Deserialize, Serialize};

/// Linux CPU time accounting, in milliseconds since boot.
///
/// `guest` time has already been removed from `user`, and `guest_nice` from
/// `nice`, to avoid double counting (Linux includes them there).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuTimes {
    pub user_ms: f64,
    pub nice_ms: f64,
    pub system_ms: f64,
    pub idle_ms: f64,
    pub iowait_ms: f64,
    pub irq_ms: f64,
    pub softirq_ms: f64,
    pub steal_ms: f64,
    pub guest_ms: f64,
    pub guest_nice_ms: f64,
}

impl CpuTimes {
    /// Total accounted time.
    pub fn total_ms(&self) -> f64 {
        self.user_ms
            + self.nice_ms
            + self.system_ms
            + self.idle_ms
            + self.iowait_ms
            + self.irq_ms
            + self.softirq_ms
            + self.steal_ms
            + self.guest_ms
            + self.guest_nice_ms
    }

    pub fn busy_ms(&self) -> f64 {
        (self.total_ms() - self.idle_ms - self.iowait_ms).max(0.0)
    }
}

/// Time spent at one CPU frequency, as reported by cpufreq statistics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrequencyResidency {
    pub frequency_hz: f64,
    /// Average residency across processors over the interval, 0-100.
    pub residency_percent: Option<f64>,
    pub delta_ms: Option<f64>,
}

/// Utilization of a single logical processor.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuCoreSample {
    pub id: u32,
    pub usage_percent: Option<f64>,
    pub frequency_hz: Option<f64>,
}

/// One kernel-exposed CPU idle state definition.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IdleStateDefinition {
    pub index: u32,
    pub name: String,
    pub description: Option<String>,
    pub exit_latency_us: Option<u64>,
    pub target_residency_us: Option<u64>,
    pub disabled: Option<bool>,
}

/// Aggregated idle-state usage over one interval.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IdleStateUsage {
    pub index: u32,
    pub name: String,
    pub exit_latency_us: Option<u64>,
    pub target_residency_us: Option<u64>,
    pub usage_delta: Option<u64>,
    pub residency_delta_us: Option<u64>,
    /// Average residency across online logical processors, 0-100.
    pub residency_percent: Option<f64>,
}

/// Kernel CPU idle-state telemetry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuIdleSample {
    pub driver: Option<String>,
    pub states: Vec<IdleStateUsage>,
}

/// Kernel-reported CPU vulnerability status, preserved verbatim.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuVulnerability {
    pub name: String,
    pub status: String,
}

/// One kernel-reported thermal trip point.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThermalLimit {
    pub zone: String,
    pub kind: String,
    pub celsius: Option<f64>,
}

/// One kernel thermal cooling device. Values are read-only: HardwareScope
/// never writes `cur_state` or changes a fan/thermal policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoolingDeviceSample {
    pub name: String,
    pub kind: String,
    pub max_state: Option<u32>,
    pub current_state: Option<u32>,
    pub availability: Availability,
    pub source: String,
}

impl CoolingDeviceSample {
    pub fn utilization_percent(&self) -> Option<f64> {
        let max = self.max_state?;
        let current = self.current_state?;
        (max > 0).then(|| (current.min(max) as f64 / max as f64 * 100.0).clamp(0.0, 100.0))
    }
}

/// One physical core in the topology view.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuCoreTopology {
    pub id: u32,
    pub numa_node: Option<u32>,
    pub siblings: Vec<u32>,
    pub core_class: Option<String>,
}

/// One physical package ("socket").
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuPackageTopology {
    pub id: u32,
    pub cores: Vec<CpuCoreTopology>,
}

/// Package/core/thread topology derived from sysfs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuTopology {
    pub packages: Vec<CpuPackageTopology>,
    pub offline_cpus: Vec<u32>,
}

/// Throttle counter for one logical processor as exposed by the kernel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoreThrottle {
    pub id: u32,
    pub count: u64,
    pub delta: Option<u64>,
}

/// Thermal-throttle counters. A counter is evidence; frequency reduction alone
/// is not.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThrottleSample {
    pub per_core: Vec<CoreThrottle>,
    pub package_count: Option<u64>,
    pub package_delta: Option<u64>,
    pub availability: Availability,
}

/// Live CPU telemetry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuSample {
    pub total_usage_percent: Option<f64>,
    pub user_percent: Option<f64>,
    pub system_percent: Option<f64>,
    pub idle_percent: Option<f64>,
    pub iowait_percent: Option<f64>,
    pub irq_percent: Option<f64>,
    pub per_core: Vec<CpuCoreSample>,
    /// Mean of the per-logical-processor `scaling_cur_freq` values, in hertz.
    /// This is the frequency requested/reported by the OS, not an effective
    /// measured clock.
    pub average_frequency_hz: Option<f64>,
    pub load_average: LoadAverage,
    pub context_switches_per_sec: Option<f64>,
    pub interrupts_per_sec: Option<f64>,
    /// Frequency residency, slow-collected; preserved between collections.
    pub frequency_residency: Vec<FrequencyResidency>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct LoadAverage {
    pub one: f64,
    pub five: f64,
    pub fifteen: f64,
    /// Number of scheduling entities currently runnable.
    pub runnable: Option<u64>,
    /// Total number of processes/threads.
    pub total_threads: Option<u64>,
}

/// One EDAC memory-controller or DIMM error counter row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryErrorSample {
    pub controller: String,
    pub dimm: Option<String>,
    pub label: Option<String>,
    pub location: Option<String>,
    pub memory_type: Option<String>,
    pub corrected_errors: Option<u64>,
    pub uncorrected_errors: Option<u64>,
    pub availability: Availability,
    pub source: String,
}

impl MemoryErrorSample {
    pub fn identifier(&self) -> String {
        match &self.dimm {
            Some(dimm) => format!("{}:{}", self.controller, dimm),
            None => self.controller.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwapKind {
    Partition,
    File,
    Zram,
    Unknown,
}

impl SwapKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Partition => "partition",
            Self::File => "file",
            Self::Zram => "zram",
            Self::Unknown => "unknown",
        }
    }
}

/// One active swap area from `/proc/swaps`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwapDeviceSample {
    pub name: String,
    pub kind: SwapKind,
    pub size_bytes: u64,
    pub used_bytes: u64,
    pub priority: i32,
    pub availability: Availability,
    pub source: String,
}

impl SwapDeviceSample {
    pub fn stable_id(&self) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for byte in self.name.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("swap-{hash:016x}")
    }

    pub fn used_percent(&self) -> Option<f64> {
        (self.size_bytes > 0).then(|| {
            (self.used_bytes.min(self.size_bytes) as f64 / self.size_bytes as f64 * 100.0)
                .clamp(0.0, 100.0)
        })
    }
}

/// Memory and swap telemetry in bytes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemorySample {
    pub total_bytes: u64,
    pub available_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub buffers_bytes: Option<u64>,
    pub cached_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
    pub reclaimable_bytes: Option<u64>,
    pub swap_total_bytes: u64,
    pub swap_free_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub swap_in_bytes_per_sec: Option<f64>,
    pub swap_out_bytes_per_sec: Option<f64>,
    /// `/proc/pressure/memory` `some avg10`, in percent.
    pub pressure_some_avg10: Option<f64>,
    /// `/proc/pressure/memory` `full avg10`, in percent.
    pub pressure_full_avg10: Option<f64>,
    pub anonymous_bytes: Option<u64>,
    pub slab_bytes: Option<u64>,
    pub hugepages_total: Option<u64>,
    pub hugepages_free: Option<u64>,
    pub hugepage_size_bytes: Option<u64>,
    pub major_faults_per_sec: Option<f64>,
    pub minor_faults_per_sec: Option<f64>,
    pub numa_nodes: Vec<NumaMemory>,
    pub zram_devices: Vec<ZramDevice>,
    pub zswap_enabled: Option<bool>,
    /// EDAC controller/DIMM rows, kept separate to avoid double counting.
    #[serde(default)]
    pub edac: Vec<MemoryErrorSample>,
    /// Active swap areas, kept separate from the aggregate swap counters.
    #[serde(default)]
    pub swap_devices: Vec<SwapDeviceSample>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NumaMemory {
    pub node: u32,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Kernel-reported relative distances, indexed by node number.
    #[serde(default)]
    pub distance: Vec<u32>,
    /// CPUs the kernel associates with this node.
    #[serde(default)]
    pub cpulist: Option<String>,
}

/// zram statistics from documented sysfs attributes. These are compressed
/// RAM-backed swap/block data, not disk-backed swap.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZramDevice {
    pub name: String,
    pub disksize_bytes: Option<u64>,
    pub original_bytes: Option<u64>,
    pub compressed_bytes: Option<u64>,
    pub memory_used_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskKind {
    Physical,
    Partition,
    DeviceMapper,
    SoftwareRaid,
    Loop,
    Other,
}

/// Static information about one block device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskInfo {
    pub name: String,
    pub kind: DiskKind,
    pub model: Option<String>,
    pub vendor: Option<String>,
    pub firmware: Option<String>,
    pub size_bytes: Option<u64>,
    /// Transport such as `nvme`, `sata`, `usb` where reliably known.
    pub transport: Option<String>,
    pub logical_block_size: Option<u64>,
    pub physical_block_size: Option<u64>,
    pub rotational: Option<bool>,
    pub read_only: Option<bool>,
    pub removable: Option<bool>,
    pub mount_points: Vec<String>,
    pub filesystems: Vec<FilesystemInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesystemInfo {
    pub mount_point: String,
    pub fs_type: Option<String>,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    #[serde(default)]
    pub inodes_total: Option<u64>,
    #[serde(default)]
    pub inodes_free: Option<u64>,
}

/// Live activity of one whole block device.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskSample {
    pub name: String,
    pub read_bytes_per_sec: Option<f64>,
    pub write_bytes_per_sec: Option<f64>,
    pub read_iops: Option<f64>,
    pub write_iops: Option<f64>,
    /// Fraction of wall time with at least one request in flight, 0-100.
    pub utilization_percent: Option<f64>,
    /// Mean request latency over the interval, in milliseconds.
    pub average_latency_ms: Option<f64>,
    /// Requests currently in flight (instantaneous).
    pub queue_depth: Option<u64>,
    /// Lifetime kernel counters, in bytes (sectors * 512).
    pub read_bytes_total: Option<u64>,
    pub write_bytes_total: Option<u64>,
}

/// Static network interface information. Identifying addresses are not kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetInfo {
    pub name: String,
    pub kind: String,
    pub virtual_interface: bool,
    pub operational_state: Option<String>,
    pub speed_mbps: Option<u64>,
    pub mtu: Option<u64>,
}

/// Live network counters and rates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetworkSample {
    pub name: String,
    pub rx_bytes_per_sec: Option<f64>,
    pub tx_bytes_per_sec: Option<f64>,
    pub rx_packets_per_sec: Option<f64>,
    pub tx_packets_per_sec: Option<f64>,
    pub rx_bytes_total: Option<u64>,
    pub tx_bytes_total: Option<u64>,
    pub rx_errors: Option<u64>,
    pub tx_errors: Option<u64>,
    pub rx_dropped: Option<u64>,
    pub tx_dropped: Option<u64>,
    /// Negotiated link speed, when the kernel reports a positive value.
    #[serde(default)]
    pub speed_mbps: Option<u64>,
}

impl NetworkSample {
    /// Busiest-direction utilization against the negotiated link speed.
    /// Full-duplex directions are never added together.
    pub fn utilization_percent(&self) -> Option<f64> {
        let speed = self.speed_mbps? as f64 * 125_000.0;
        if speed <= 0.0 {
            return None;
        }
        let rx = self.rx_bytes_per_sec.filter(|value| value.is_finite())?;
        let tx = self.tx_bytes_per_sec.filter(|value| value.is_finite())?;
        Some((rx.max(tx) / speed * 100.0).clamp(0.0, 100.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorCategory {
    Temperature,
    Fan,
    Voltage,
    Current,
    Power,
    Energy,
    Frequency,
    Utilization,
    Humidity,
    Other,
}

impl SensorCategory {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Temperature => "sensor.category.temperature",
            Self::Fan => "sensor.category.fan",
            Self::Voltage => "sensor.category.voltage",
            Self::Current => "sensor.category.current",
            Self::Power => "sensor.category.power",
            Self::Energy => "sensor.category.energy",
            Self::Frequency => "sensor.category.frequency",
            Self::Utilization => "sensor.category.utilization",
            Self::Humidity => "sensor.category.humidity",
            Self::Other => "sensor.category.other",
        }
    }
}

/// A kernel-reported limit associated with one sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorLimitKind {
    #[default]
    Max,
    Critical,
}

impl SensorLimitKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Max => "max",
            Self::Critical => "critical",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Max => "sensors.limit.max",
            Self::Critical => "sensors.limit.critical",
        }
    }
}

/// One hwmon limit (`tempN_max`/`tempN_crit`) tied to the stable sensor id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorLimit {
    pub sensor_id: String,
    pub chip: String,
    pub label: String,
    pub kind: SensorLimitKind,
    pub unit: Unit,
    pub value: Option<f64>,
    pub availability: Availability,
    pub source: String,
    pub timestamp_ms: u64,
}

/// One normalized sensor reading.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorReading {
    /// Stable identity built from chip name and sensor label, not hwmon index.
    pub id: String,
    pub chip: String,
    pub device: Option<String>,
    pub label: String,
    pub category: SensorCategory,
    pub unit: Unit,
    pub availability: Availability,
    pub value: Option<f64>,
    pub source: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    Other,
    #[default]
    Unknown,
}

impl GpuVendor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
            Self::Apple => "Apple",
            Self::Other => "Other",
            Self::Unknown => "Unknown",
        }
    }
}

/// Static GPU inventory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuInfo {
    /// Stable identifier (PCI address or NVML index/UUID) used for history.
    pub id: String,
    pub name: String,
    pub vendor: GpuVendor,
    pub driver: Option<String>,
    pub driver_version: Option<String>,
    pub pci_id: Option<String>,
    pub integrated: Option<bool>,
    pub dedicated_memory_bytes: Option<u64>,
    pub shared_memory_bytes: Option<u64>,
    pub pcie_link: Option<String>,
}

/// Engine-specific GPU utilization. Vendors expose different engines; absent
/// values are explicit unsupported/unavailable states, never zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuEngineUtilization {
    pub encoder_percent: Option<f64>,
    pub decoder_percent: Option<f64>,
    pub availability: Availability,
    pub source: String,
}

impl Default for GpuEngineUtilization {
    fn default() -> Self {
        Self {
            encoder_percent: None,
            decoder_percent: None,
            availability: Availability::NotSampled,
            source: String::new(),
        }
    }
}

impl GpuEngineUtilization {
    pub fn unsupported(source: impl Into<String>) -> Self {
        Self {
            availability: Availability::Unsupported,
            source: source.into(),
            ..Self::default()
        }
    }

    pub fn unavailable(availability: Availability, source: impl Into<String>) -> Self {
        Self {
            availability,
            source: source.into(),
            ..Self::default()
        }
    }

    pub fn from_values(
        encoder: Option<u32>,
        decoder: Option<u32>,
        source: impl Into<String>,
    ) -> Self {
        let valid = |value: Option<u32>| {
            value
                .filter(|value| *value <= 100)
                .map(|value| value as f64)
        };
        let encoder_percent = valid(encoder);
        let decoder_percent = valid(decoder);
        Self {
            availability: if encoder_percent.is_some() || decoder_percent.is_some() {
                Availability::Available
            } else {
                Availability::Unsupported
            },
            encoder_percent,
            decoder_percent,
            source: source.into(),
        }
    }
}

/// Hardware-reported GPU throttle reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuThrottleReason {
    Idle,
    ApplicationsClocks,
    SoftwarePowerCap,
    HardwareSlowdown,
    SyncBoost,
    SoftwareThermal,
    HardwareThermal,
    HardwarePowerBrake,
    DisplayClock,
    Unknown,
}

impl GpuThrottleReason {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::ApplicationsClocks => "applications_clocks",
            Self::SoftwarePowerCap => "software_power_cap",
            Self::HardwareSlowdown => "hardware_slowdown",
            Self::SyncBoost => "sync_boost",
            Self::SoftwareThermal => "software_thermal",
            Self::HardwareThermal => "hardware_thermal",
            Self::HardwarePowerBrake => "hardware_power_brake",
            Self::DisplayClock => "display_clock",
            Self::Unknown => "unknown",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Idle => "gpu.throttle.idle",
            Self::ApplicationsClocks => "gpu.throttle.applications_clocks",
            Self::SoftwarePowerCap => "gpu.throttle.software_power_cap",
            Self::HardwareSlowdown => "gpu.throttle.hardware_slowdown",
            Self::SyncBoost => "gpu.throttle.sync_boost",
            Self::SoftwareThermal => "gpu.throttle.software_thermal",
            Self::HardwareThermal => "gpu.throttle.hardware_thermal",
            Self::HardwarePowerBrake => "gpu.throttle.hardware_power_brake",
            Self::DisplayClock => "gpu.throttle.display_clock",
            Self::Unknown => "gpu.throttle.unknown",
        }
    }
}

/// Hardware-reported throttle reasons plus explicit availability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuThrottleState {
    pub reasons: Vec<GpuThrottleReason>,
    pub unknown_bits: u64,
    pub throttled: bool,
    pub availability: Availability,
    pub source: String,
}

impl Default for GpuThrottleState {
    fn default() -> Self {
        Self {
            reasons: Vec::new(),
            unknown_bits: 0,
            throttled: false,
            availability: Availability::NotSampled,
            source: String::new(),
        }
    }
}

impl GpuThrottleState {
    pub fn unsupported(source: impl Into<String>) -> Self {
        Self {
            availability: Availability::Unsupported,
            source: source.into(),
            ..Self::default()
        }
    }

    pub fn unavailable(availability: Availability, source: impl Into<String>) -> Self {
        Self {
            availability,
            source: source.into(),
            ..Self::default()
        }
    }

    pub fn from_reported(
        reasons: Vec<GpuThrottleReason>,
        unknown_bits: u64,
        throttled: bool,
        source: impl Into<String>,
    ) -> Self {
        Self {
            reasons,
            unknown_bits,
            throttled,
            availability: Availability::Available,
            source: source.into(),
        }
    }

    pub fn thermal_reason(&self) -> bool {
        self.reasons.iter().any(|reason| {
            matches!(
                reason,
                GpuThrottleReason::SoftwareThermal | GpuThrottleReason::HardwareThermal
            )
        })
    }
}

/// Vendor-reported GPU power limits in watts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuPowerLimits {
    pub enforced_watts: Option<f64>,
    pub configured_watts: Option<f64>,
    pub default_watts: Option<f64>,
    pub minimum_watts: Option<f64>,
    pub maximum_watts: Option<f64>,
    pub availability: Availability,
    pub source: String,
}

impl Default for GpuPowerLimits {
    fn default() -> Self {
        Self {
            enforced_watts: None,
            configured_watts: None,
            default_watts: None,
            minimum_watts: None,
            maximum_watts: None,
            availability: Availability::NotSampled,
            source: String::new(),
        }
    }
}

/// Vendor-reported GPU thermal thresholds in degrees Celsius.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuThermalLimits {
    pub slowdown_c: Option<f64>,
    pub shutdown_c: Option<f64>,
    pub gpu_max_c: Option<f64>,
    pub memory_max_c: Option<f64>,
    pub availability: Availability,
    pub source: String,
}

impl Default for GpuThermalLimits {
    fn default() -> Self {
        Self {
            slowdown_c: None,
            shutdown_c: None,
            gpu_max_c: None,
            memory_max_c: None,
            availability: Availability::NotSampled,
            source: String::new(),
        }
    }
}

/// Vendor-reported GPU ECC state and error counters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuEccState {
    pub currently_enabled: Option<bool>,
    pub pending_enabled: Option<bool>,
    pub corrected_volatile: Option<u64>,
    pub uncorrected_volatile: Option<u64>,
    pub corrected_aggregate: Option<u64>,
    pub uncorrected_aggregate: Option<u64>,
    pub pending_retired_pages: Option<bool>,
    pub availability: Availability,
    pub source: String,
}

impl Default for GpuEccState {
    fn default() -> Self {
        Self {
            currently_enabled: None,
            pending_enabled: None,
            corrected_volatile: None,
            uncorrected_volatile: None,
            corrected_aggregate: None,
            uncorrected_aggregate: None,
            pending_retired_pages: None,
            availability: Availability::NotSampled,
            source: String::new(),
        }
    }
}

impl GpuEccState {
    pub fn unsupported(source: impl Into<String>) -> Self {
        Self {
            availability: Availability::Unsupported,
            source: source.into(),
            ..Self::default()
        }
    }

    pub fn unavailable(availability: Availability, source: impl Into<String>) -> Self {
        Self {
            availability,
            source: source.into(),
            ..Self::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_reported(
        currently_enabled: Option<bool>,
        pending_enabled: Option<bool>,
        corrected_volatile: Option<u64>,
        uncorrected_volatile: Option<u64>,
        corrected_aggregate: Option<u64>,
        uncorrected_aggregate: Option<u64>,
        pending_retired_pages: Option<bool>,
        source: impl Into<String>,
    ) -> Self {
        let any = currently_enabled.is_some()
            || pending_enabled.is_some()
            || corrected_volatile.is_some()
            || uncorrected_volatile.is_some()
            || corrected_aggregate.is_some()
            || uncorrected_aggregate.is_some()
            || pending_retired_pages.is_some();
        Self {
            currently_enabled,
            pending_enabled,
            corrected_volatile,
            uncorrected_volatile,
            corrected_aggregate,
            uncorrected_aggregate,
            pending_retired_pages,
            availability: if any {
                Availability::Available
            } else {
                Availability::Unsupported
            },
            source: source.into(),
        }
    }

    pub fn has_uncorrected(&self) -> bool {
        self.uncorrected_volatile.unwrap_or(0) > 0 || self.uncorrected_aggregate.unwrap_or(0) > 0
    }
}

/// Live GPU telemetry. Every field is optional and vendor-dependent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuSample {
    pub id: String,
    pub utilization_percent: Option<f64>,
    pub memory_utilization_percent: Option<f64>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub temperature_c: Option<f64>,
    pub hotspot_c: Option<f64>,
    pub memory_temperature_c: Option<f64>,
    pub graphics_clock_hz: Option<f64>,
    pub memory_clock_hz: Option<f64>,
    pub power_watts: Option<f64>,
    pub fan_percent: Option<f64>,
    pub fan_rpm: Option<f64>,
    pub performance_state: Option<String>,
    pub pcie_link: Option<String>,
    #[serde(default)]
    pub engine_utilization: GpuEngineUtilization,
    #[serde(default)]
    pub throttle: GpuThrottleState,
    #[serde(default)]
    pub power_limits: GpuPowerLimits,
    #[serde(default)]
    pub thermal_limits: GpuThermalLimits,
    #[serde(default)]
    pub ecc: GpuEccState,
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatterySample {
    pub name: String,
    pub status: String,
    /// Kernel-reported battery chemistry/technology, verbatim and optional.
    #[serde(default)]
    pub chemistry: Option<String>,
    pub capacity_percent: Option<f64>,
    pub energy_now_wh: Option<f64>,
    pub energy_full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub power_w: Option<f64>,
    pub voltage_v: Option<f64>,
    pub current_a: Option<f64>,
    pub cycle_count: Option<u64>,
    /// Derived from full-charge and design capacity; explicitly an estimate.
    pub health_percent_estimate: Option<f64>,
    /// Estimated remaining time in seconds; explicitly an estimate.
    pub time_remaining_s: Option<f64>,
    pub ac_online: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessSample {
    pub pid: u32,
    /// Parent process id from `/proc/<pid>/stat`, when available.
    pub ppid: Option<u32>,
    pub name: String,
    pub cpu_percent: Option<f64>,
    /// Resident set size in bytes (not exact unique physical memory).
    pub rss_bytes: Option<u64>,
    pub virtual_bytes: Option<u64>,
    pub threads: Option<u32>,
    pub state: Option<String>,
    /// Seconds since boot at process start.
    pub start_time_s: Option<f64>,
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
    /// Rates derived from byte-counter deltas over a monotonic interval.
    pub read_bytes_per_sec: Option<f64>,
    pub write_bytes_per_sec: Option<f64>,
}

/// One RAPL/powercap energy domain.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PowerDomainSample {
    /// Stable domain identifier (sysfs directory name).
    pub id: String,
    pub name: String,
    pub availability: Availability,
    pub energy_joules_total: Option<f64>,
    /// Average power derived from the energy delta; not an instantaneous
    /// measurement.
    pub average_power_w: Option<f64>,
    pub max_energy_range_j: Option<f64>,
}

/// Errors isolated to a single collector during one sample.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectorError {
    pub collector: String,
    pub message: String,
}

/// One coherent set of readings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub sampled_at_ms: u64,
    /// Monotonic interval since the previous sample, in milliseconds.
    pub interval_ms: u64,
    /// Wall time spent collecting this sample, in milliseconds.
    pub collection_ms: f64,
    pub cpu: CpuSample,
    pub memory: MemorySample,
    pub disks: Vec<DiskSample>,
    pub networks: Vec<NetworkSample>,
    pub sensors: Vec<SensorReading>,
    #[serde(default)]
    pub sensor_limits: Vec<SensorLimit>,
    #[serde(default)]
    pub cooling_devices: Vec<CoolingDeviceSample>,
    pub gpus: Vec<GpuSample>,
    /// Whether GPU telemetry was collected on this tick. When false, `gpus`
    /// holds the most recent valid state and must not be recorded again.
    pub gpu_fresh: bool,
    pub gpu_sampled_at_ms: Option<u64>,
    /// NVML availability reported by the GPU collector, when queried.
    #[serde(default)]
    pub gpu_nvml_status: Option<String>,
    pub batteries: Vec<BatterySample>,
    pub processes: Vec<ProcessSample>,
    /// Whether the process list was collected on this tick.
    pub process_fresh: bool,
    pub process_sampled_at_ms: Option<u64>,
    pub power_domains: Vec<PowerDomainSample>,
    pub cpu_idle: CpuIdleSample,
    /// Whether idle/throttle/power diagnostics were collected on this tick.
    pub diagnostics_fresh: bool,
    pub diagnostics_sampled_at_ms: Option<u64>,
    pub throttling: ThrottleSample,
    pub errors: Vec<CollectorError>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheInfo {
    pub level: u32,
    pub kind: String,
    pub size_bytes: Option<u64>,
    pub shared_cpu_list: Option<String>,
}

/// Static CPU inventory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuInfo {
    pub vendor: Option<String>,
    pub model_name: Option<String>,
    pub architecture: String,
    pub family: Option<String>,
    pub model: Option<String>,
    pub stepping: Option<String>,
    pub microcode: Option<String>,
    pub physical_packages: u32,
    pub physical_cores: u32,
    pub logical_processors: u32,
    pub threads_per_core: u32,
    pub numa_nodes: Vec<u32>,
    pub caches: Vec<CacheInfo>,
    pub flags: Vec<String>,
    pub virtualization_supported: bool,
    pub frequency_driver: Option<String>,
    pub governor: Option<String>,
    /// Configured `scaling_min_freq` limit (legacy field).
    pub min_frequency_hz: Option<f64>,
    /// Configured `scaling_max_freq` limit (legacy field).
    pub max_frequency_hz: Option<f64>,
    #[serde(default)]
    pub hardware_min_frequency_hz: Option<f64>,
    #[serde(default)]
    pub hardware_max_frequency_hz: Option<f64>,
    #[serde(default)]
    pub scaling_min_frequency_hz: Option<f64>,
    #[serde(default)]
    pub scaling_max_frequency_hz: Option<f64>,
    #[serde(default)]
    pub base_frequency_hz: Option<f64>,
    #[serde(default)]
    pub available_frequencies_hz: Vec<f64>,
    #[serde(default)]
    pub energy_performance_preference: Option<String>,
    #[serde(default)]
    pub energy_performance_available_preferences: Vec<String>,
    /// Core classes the OS explicitly reports (none on most x86 systems).
    pub core_classes: Vec<String>,
    pub topology: CpuTopology,
    pub vulnerabilities: Vec<CpuVulnerability>,
}

/// Read-only DMI/firmware inventory. Serial numbers are intentionally absent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DmiInfo {
    pub system_vendor: Option<String>,
    pub system_model: Option<String>,
    pub board_vendor: Option<String>,
    pub board_name: Option<String>,
    pub board_version: Option<String>,
    pub bios_vendor: Option<String>,
    pub bios_version: Option<String>,
    pub bios_date: Option<String>,
    pub boot_mode: Option<String>,
}

/// Operating-system inventory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OsInfo {
    pub name: Option<String>,
    pub version: Option<String>,
    pub kernel: Option<String>,
    pub architecture: String,
    pub desktop: Option<String>,
    pub session_type: Option<String>,
    pub virtualization: Option<String>,
    pub container: Option<String>,
}

/// Static inventory, collected once at startup (or on explicit refresh).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Inventory {
    pub collected_at_ms: u64,
    pub hostname_redacted: bool,
    pub cpu: CpuInfo,
    pub total_memory_bytes: u64,
    pub gpus: Vec<GpuInfo>,
    pub disks: Vec<DiskInfo>,
    pub network: Vec<NetInfo>,
    pub dmi: DmiInfo,
    pub os: OsInfo,
    pub uptime_s: f64,
    pub sensor_chips: Vec<String>,
    pub pci_devices: Vec<PciDevice>,
    pub usb_devices: Vec<UsbDevice>,
    pub storage_controllers: Vec<StorageController>,
    pub memory_devices: DmiMemoryInventory,
    pub thermal_limits: Vec<ThermalLimit>,
    pub errors: Vec<CollectorError>,
}
