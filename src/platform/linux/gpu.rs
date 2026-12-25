//! Graphics adapter inventory and telemetry.
//!
//! Sources, all read-only:
//! - `/sys/class/drm/card*` for PCI identity, driver and AMD/Intel counters.
//! - hwmon attributes attached to the DRM device (temperature, power, fan,
//!   clock).
//! - NVML for NVIDIA telemetry, only when the GPU is already awake (or the
//!   user explicitly selects the aggressive policy).
//!
//! No vendor driver is installed, no kernel module is loaded and no GPU
//! control interface is used.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use nvml_wrapper::Nvml;
use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::{
    Clock, EccCounter, MemoryError, TemperatureSensor, TemperatureThreshold,
};

use crate::model::snapshot::{
    GpuEccState, GpuEngineUtilization, GpuInfo, GpuPowerLimits, GpuSample, GpuThermalLimits,
    GpuThrottleReason, GpuThrottleState, GpuVendor, SensorCategory, SensorReading,
};
use crate::platform::linux::sensors::collect_hwmon_chip;
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// How eagerly GPU telemetry is polled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuPollingPolicy {
    /// Skip vendor telemetry when the GPU is runtime-suspended.
    #[default]
    Conservative,
    /// Query vendor telemetry even when the GPU reports itself suspended.
    /// Explicitly chosen by the user because it may consume extra power.
    Aggressive,
}

/// A DRM card discovered in sysfs.
#[derive(Debug, Clone)]
pub struct DrmCard {
    pub card: String,
    /// PCI address such as `0000:01:00.0`, used as stable identity.
    pub pci_address: String,
    pub vendor_id: u16,
    pub device_id: u16,
    pub driver: Option<String>,
    pub boot_vga: bool,
}

fn parse_hex_id(text: &str) -> Option<u16> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix("0x").unwrap_or(trimmed);
    u16::from_str_radix(digits, 16).ok()
}

/// Domain, bus and device of a sysfs PCI address. NVML formats the domain with
/// eight digits, so its text identifier never equals the sysfs name.
fn parse_pci_address(address: &str) -> Option<(u32, u32, u32)> {
    let hex = |text: &str| u32::from_str_radix(text, 16).ok();
    let mut parts = address.split(':');
    let (domain, bus) = (hex(parts.next()?)?, hex(parts.next()?)?);
    let device = hex(parts.next()?.split_once('.')?.0)?;
    parts.next().is_none().then_some((domain, bus, device))
}

/// Map a PCI vendor ID to a display vendor.
pub fn vendor_from_id(vendor_id: u16) -> GpuVendor {
    match vendor_id {
        0x10de => GpuVendor::Nvidia,
        0x1002 => GpuVendor::Amd,
        0x8086 => GpuVendor::Intel,
        0x106b => GpuVendor::Apple,
        0xffff => GpuVendor::Unknown,
        _ => GpuVendor::Other,
    }
}

/// Factual display name; marketing names are not invented from PCI IDs.
pub fn display_name(vendor: GpuVendor, device_id: u16) -> String {
    match vendor {
        GpuVendor::Unknown => "Graphics adapter".to_string(),
        other => format!("{} GPU ({:04x})", other.as_str(), device_id),
    }
}

/// Human-readable PCIe link description.
pub fn format_pcie(speed: Option<&str>, width: Option<u32>) -> Option<String> {
    let speed = speed?;
    match width {
        Some(width) => Some(format!("{speed} x{width}")),
        None => Some(speed.to_string()),
    }
}

/// Enumerate DRM cards (`card0`, `card1`, ...; connectors are ignored).
pub fn list_drm_cards() -> Vec<DrmCard> {
    let mut cards = Vec::new();
    for entry in list_dir("/sys/class/drm") {
        let Some(_index) = entry
            .strip_prefix("card")
            .and_then(|rest| rest.parse::<u32>().ok())
        else {
            continue;
        };
        let device = Path::new("/sys/class/drm").join(&entry).join("device");
        if !device.exists() {
            continue;
        }
        let pci_address = std::fs::read_link(&device)
            .ok()
            .and_then(|target| {
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| entry.clone());
        let vendor_id = read_attr(device.join("vendor"))
            .ok()
            .flatten()
            .and_then(|value| parse_hex_id(&value))
            .unwrap_or(0xffff);
        let device_id = read_attr(device.join("device"))
            .ok()
            .flatten()
            .and_then(|value| parse_hex_id(&value))
            .unwrap_or(0);
        let driver = std::fs::read_link(device.join("driver"))
            .ok()
            .and_then(|target| {
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            });
        let boot_vga = read_parse::<u64>(device.join("boot_vga"))
            .map(|value| value != 0)
            .unwrap_or(false);
        cards.push(DrmCard {
            card: entry,
            pci_address,
            vendor_id,
            device_id,
            driver,
            boot_vga,
        });
    }
    cards.sort_by(|a, b| a.card.cmp(&b.card));
    cards
}

fn pcie_link(pci_address: &str) -> Option<String> {
    let base = format!("/sys/bus/pci/devices/{pci_address}");
    let speed = read_attr(format!("{base}/current_link_speed"))
        .ok()
        .flatten();
    let width = read_parse::<u32>(format!("{base}/current_link_width"));
    format_pcie(speed.as_deref(), width)
}

fn driver_version(driver: &Option<String>) -> Option<String> {
    let driver = driver.as_ref()?;
    read_attr(format!("/sys/module/{driver}/version"))
        .ok()
        .flatten()
}

/// Collect static GPU inventory without waking a suspended GPU.
pub fn collect_gpu_info() -> Vec<GpuInfo> {
    list_drm_cards()
        .into_iter()
        .map(|card| {
            let device = format!("/sys/class/drm/{}/device", card.card);
            let vendor = vendor_from_id(card.vendor_id);
            let dedicated = read_parse::<u64>(format!("{device}/mem_info_vram_total"));
            let shared = read_parse::<u64>(format!("{device}/mem_info_gtt_total"));
            GpuInfo {
                id: format!("pci:{}", card.pci_address),
                name: display_name(vendor, card.device_id),
                vendor,
                driver: card.driver.clone(),
                driver_version: driver_version(&card.driver),
                pci_id: Some(format!("{:04x}:{:04x}", card.vendor_id, card.device_id)),
                // Integrated/discrete cannot be established reliably from
                // sysfs alone; it stays unavailable rather than guessed.
                integrated: None,
                dedicated_memory_bytes: dedicated,
                shared_memory_bytes: shared,
                pcie_link: pcie_link(&card.pci_address),
            }
        })
        .collect()
}

fn runtime_status(pci_address: &str) -> Option<String> {
    read_attr(format!(
        "/sys/bus/pci/devices/{pci_address}/power/runtime_status"
    ))
    .ok()
    .flatten()
}

/// Assign hwmon sensor readings to GPU metric fields using their labels.
pub fn apply_hwmon_sensors(sensors: &[SensorReading], sample: &mut GpuSample) {
    for sensor in sensors {
        let Some(value) = sensor.value else { continue };
        if !sensor.availability.is_available() {
            continue;
        }
        let label = sensor.label.to_ascii_lowercase();
        match sensor.category {
            SensorCategory::Temperature => {
                if label.contains("junction") || label.contains("hotspot") {
                    sample.hotspot_c = Some(value);
                } else if label.contains("mem") {
                    sample.memory_temperature_c = Some(value);
                } else if sample.temperature_c.is_none() {
                    sample.temperature_c = Some(value);
                }
            }
            SensorCategory::Power => {
                if sample.power_watts.is_none() {
                    sample.power_watts = Some(value);
                }
            }
            SensorCategory::Fan => {
                if sample.fan_rpm.is_none() {
                    sample.fan_rpm = Some(value);
                }
            }
            SensorCategory::Frequency if sample.graphics_clock_hz.is_none() => {
                sample.graphics_clock_hz = Some(value);
            }
            _ => {}
        }
    }
}

fn hwmon_dirs(device: &str) -> Vec<std::path::PathBuf> {
    list_dir(format!("{device}/hwmon"))
        .into_iter()
        .map(|entry| Path::new(device).join("hwmon").join(entry))
        .collect()
}

fn sample_drm_card(card: &DrmCard, timestamp_ms: u64) -> GpuSample {
    let device = format!("/sys/class/drm/{}/device", card.card);
    let mut sample = GpuSample {
        id: format!("pci:{}", card.pci_address),
        source: format!("sysfs:{device}"),
        ..Default::default()
    };
    sample.utilization_percent = read_parse::<f64>(format!("{device}/gpu_busy_percent"));
    sample.memory_utilization_percent = read_parse::<f64>(format!("{device}/mem_busy_percent"));
    sample.vram_used_bytes = read_parse::<u64>(format!("{device}/mem_info_vram_used"));
    sample.vram_total_bytes = read_parse::<u64>(format!("{device}/mem_info_vram_total"));
    sample.pcie_link = pcie_link(&card.pci_address);
    sample.engine_utilization = GpuEngineUtilization::unsupported("drm/hwmon");
    sample.throttle = GpuThrottleState::unsupported("drm/hwmon");
    sample.power_limits = GpuPowerLimits {
        availability: crate::model::Availability::Unsupported,
        source: "drm/hwmon".to_string(),
        ..GpuPowerLimits::default()
    };
    sample.thermal_limits = GpuThermalLimits {
        availability: crate::model::Availability::Unsupported,
        source: "drm/hwmon".to_string(),
        ..GpuThermalLimits::default()
    };
    sample.ecc = GpuEccState::unsupported("drm/hwmon");

    // Intel exposes the current GT frequency in MHz at the card level.
    let intel_freq = read_parse::<f64>(format!("/sys/class/drm/{}/gt_cur_freq_mhz", card.card))
        .or_else(|| read_parse::<f64>(format!("{device}/gt_cur_freq_mhz")));
    if let Some(mhz) = intel_freq {
        sample.graphics_clock_hz = Some(mhz * 1_000_000.0);
    }

    for hwmon in hwmon_dirs(&device) {
        let sensors = collect_hwmon_chip(&hwmon, timestamp_ms).readings;
        apply_hwmon_sensors(&sensors, &mut sample);
    }

    // AMD exposes the current shader clock as a text table with a `*` marker.
    if sample.graphics_clock_hz.is_none()
        && let Ok(table) = std::fs::read_to_string(format!("{device}/pp_dpm_sclk"))
    {
        for line in table.lines() {
            if line.contains('*')
                && let Some(mhz) = line
                    .split_whitespace()
                    .find_map(|part| part.strip_suffix("Mhz"))
                    .and_then(|value| value.parse::<f64>().ok())
            {
                sample.graphics_clock_hz = Some(mhz * 1_000_000.0);
            }
        }
    }
    sample
}

fn throttle_state(
    current: ThrottleReasons,
    supported: ThrottleReasons,
    source: &str,
) -> GpuThrottleState {
    let checks = [
        (ThrottleReasons::GPU_IDLE, GpuThrottleReason::Idle),
        (
            ThrottleReasons::APPLICATIONS_CLOCKS_SETTING,
            GpuThrottleReason::ApplicationsClocks,
        ),
        (
            ThrottleReasons::SW_POWER_CAP,
            GpuThrottleReason::SoftwarePowerCap,
        ),
        (
            ThrottleReasons::HW_SLOWDOWN,
            GpuThrottleReason::HardwareSlowdown,
        ),
        (ThrottleReasons::SYNC_BOOST, GpuThrottleReason::SyncBoost),
        (
            ThrottleReasons::SW_THERMAL_SLOWDOWN,
            GpuThrottleReason::SoftwareThermal,
        ),
        (
            ThrottleReasons::HW_THERMAL_SLOWDOWN,
            GpuThrottleReason::HardwareThermal,
        ),
        (
            ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN,
            GpuThrottleReason::HardwarePowerBrake,
        ),
        (
            ThrottleReasons::DISPLAY_CLOCK_SETTING,
            GpuThrottleReason::DisplayClock,
        ),
    ];
    let mut reasons = Vec::new();
    let mut known = ThrottleReasons::NONE;
    for (flag, reason) in checks {
        known |= flag;
        if supported.contains(flag) && current.contains(flag) {
            reasons.push(reason);
        }
    }
    let unknown_bits = current.bits() & !known.bits();
    if unknown_bits != 0 {
        reasons.push(GpuThrottleReason::Unknown);
    }
    let benign = ThrottleReasons::NONE.bits() | ThrottleReasons::GPU_IDLE.bits();
    GpuThrottleState::from_reported(reasons, unknown_bits, current.bits() & !benign != 0, source)
}

fn milliwatts(value: Option<u32>) -> Option<f64> {
    value
        .filter(|value| *value > 0 && *value <= 1_000_000)
        .map(|value| value as f64 / 1000.0)
}

fn power_limits(
    enforced: Option<u32>,
    configured: Option<u32>,
    default: Option<u32>,
    constraints: Option<(u32, u32)>,
    source: &str,
) -> GpuPowerLimits {
    let enforced_watts = milliwatts(enforced);
    let configured_watts = milliwatts(configured);
    let default_watts = milliwatts(default);
    let minimum_watts = constraints.and_then(|(minimum, _)| milliwatts(Some(minimum)));
    let maximum_watts = constraints.and_then(|(_, maximum)| milliwatts(Some(maximum)));
    GpuPowerLimits {
        availability: if enforced_watts.is_some()
            || configured_watts.is_some()
            || default_watts.is_some()
            || minimum_watts.is_some()
            || maximum_watts.is_some()
        {
            crate::model::Availability::Available
        } else {
            crate::model::Availability::Unsupported
        },
        enforced_watts,
        configured_watts,
        default_watts,
        minimum_watts,
        maximum_watts,
        source: source.to_string(),
    }
}

fn thermal_limits(
    slowdown: Option<u32>,
    shutdown: Option<u32>,
    gpu_max: Option<u32>,
    memory_max: Option<u32>,
    source: &str,
) -> GpuThermalLimits {
    let celsius = |value: Option<u32>| {
        value
            .filter(|value| *value <= 200)
            .map(|value| value as f64)
    };
    let slowdown_c = celsius(slowdown);
    let shutdown_c = celsius(shutdown);
    let gpu_max_c = celsius(gpu_max);
    let memory_max_c = celsius(memory_max);
    GpuThermalLimits {
        availability: if slowdown_c.is_some()
            || shutdown_c.is_some()
            || gpu_max_c.is_some()
            || memory_max_c.is_some()
        {
            crate::model::Availability::Available
        } else {
            crate::model::Availability::Unsupported
        },
        slowdown_c,
        shutdown_c,
        gpu_max_c,
        memory_max_c,
        source: source.to_string(),
    }
}

fn pstate_label(raw: &str) -> String {
    match raw {
        "Zero" => "P0".to_string(),
        "One" => "P1".to_string(),
        "Two" => "P2".to_string(),
        "Three" => "P3".to_string(),
        "Four" => "P4".to_string(),
        "Five" => "P5".to_string(),
        "Six" => "P6".to_string(),
        "Seven" => "P7".to_string(),
        "Eight" => "P8".to_string(),
        other => other.to_string(),
    }
}

/// Sample of an NVIDIA GPU that was deliberately not queried.
fn skipped_nvidia(card: &DrmCard, reason: &str) -> GpuSample {
    let availability = crate::model::Availability::TemporarilyUnavailable;
    GpuSample {
        id: format!("pci:{}", card.pci_address),
        source: format!("nvml (skipped: {reason})"),
        engine_utilization: GpuEngineUtilization::unavailable(availability, "nvml"),
        throttle: GpuThrottleState::unavailable(availability, "nvml"),
        power_limits: GpuPowerLimits {
            availability,
            source: "nvml".to_string(),
            ..GpuPowerLimits::default()
        },
        thermal_limits: GpuThermalLimits {
            availability,
            source: "nvml".to_string(),
            ..GpuThermalLimits::default()
        },
        ecc: GpuEccState::unavailable(availability, "nvml"),
        ..Default::default()
    }
}

/// Lets an idle NVIDIA GPU suspend. Every NVML query restarts the idle timer
/// of the driver, so continuous sampling would keep a GPU awake for as long
/// as the application runs.
#[derive(Debug, Default)]
struct IdlePause {
    idle_since: Option<Instant>,
    paused_since: Option<Instant>,
    /// Last pause that did not lead to a suspended GPU: something else, such
    /// as a display, keeps it awake and pausing would only hide readings.
    failed_at: Option<Instant>,
}

impl IdlePause {
    const IDLE_BEFORE_PAUSE: Duration = Duration::from_secs(10);
    /// Longer than the time the driver needs to suspend an idle GPU.
    const PAUSE: Duration = Duration::from_secs(45);
    const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(15 * 60);

    /// Whether an awake GPU may be queried now.
    fn may_query(&mut self, now: Instant) -> bool {
        let Some(paused) = self.paused_since else {
            return true;
        };
        if now.duration_since(paused) < Self::PAUSE {
            return false;
        }
        *self = Self {
            failed_at: Some(now),
            ..Self::default()
        };
        true
    }

    /// Record a reading. Returns whether a pause starts now.
    fn observe(&mut self, busy: bool, now: Instant) -> bool {
        if busy {
            *self = Self::default();
            return false;
        }
        let idle_since = *self.idle_since.get_or_insert(now);
        let retry = self
            .failed_at
            .is_none_or(|failed| now.duration_since(failed) >= Self::RETRY_AFTER_FAILURE);
        if retry && now.duration_since(idle_since) >= Self::IDLE_BEFORE_PAUSE {
            self.paused_since = Some(now);
            return true;
        }
        false
    }

    /// The GPU is suspended: query it again as soon as something wakes it.
    fn suspended(&mut self) {
        *self = Self::default();
    }
}

fn is_busy(sample: &GpuSample) -> bool {
    [
        sample.utilization_percent,
        sample.engine_utilization.encoder_percent,
        sample.engine_utilization.decoder_percent,
    ]
    .into_iter()
    .flatten()
    .any(|percent| percent > 0.0)
}

fn sample_nvidia(nvml: &Nvml, card: &DrmCard) -> GpuSample {
    let mut sample = GpuSample {
        id: format!("pci:{}", card.pci_address),
        source: "nvml".to_string(),
        ..Default::default()
    };
    let Ok(count) = nvml.device_count() else {
        return sample;
    };
    for index in 0..count {
        let Ok(device) = nvml.device_by_index(index) else {
            continue;
        };
        let Ok(pci) = device.pci_info() else { continue };
        if parse_pci_address(&card.pci_address) != Some((pci.domain, pci.bus, pci.device)) {
            continue;
        }
        if let Ok(utilization) = device.utilization_rates() {
            sample.utilization_percent = Some(utilization.gpu as f64);
            sample.memory_utilization_percent = Some(utilization.memory as f64);
        }
        sample.engine_utilization = GpuEngineUtilization::from_values(
            device
                .encoder_utilization()
                .ok()
                .map(|info| info.utilization),
            device
                .decoder_utilization()
                .ok()
                .map(|info| info.utilization),
            "nvml",
        );
        sample.throttle = match (
            device.current_throttle_reasons(),
            device.supported_throttle_reasons(),
        ) {
            (Ok(current), Ok(supported)) => throttle_state(current, supported, "nvml"),
            (Ok(current), Err(_)) => throttle_state(current, current, "nvml"),
            (Err(_), _) => GpuThrottleState::unavailable(
                crate::model::Availability::TemporarilyUnavailable,
                "nvml",
            ),
        };
        sample.power_limits = power_limits(
            device.enforced_power_limit().ok(),
            device.power_management_limit().ok(),
            device.power_management_limit_default().ok(),
            device
                .power_management_limit_constraints()
                .ok()
                .map(|constraints| (constraints.min_limit, constraints.max_limit)),
            "nvml",
        );
        sample.thermal_limits = thermal_limits(
            device
                .temperature_threshold(TemperatureThreshold::Slowdown)
                .ok(),
            device
                .temperature_threshold(TemperatureThreshold::Shutdown)
                .ok(),
            device
                .temperature_threshold(TemperatureThreshold::GpuMax)
                .ok(),
            device
                .temperature_threshold(TemperatureThreshold::MemoryMax)
                .ok(),
            "nvml",
        );
        let ecc_mode = device.is_ecc_enabled().ok();
        sample.ecc = GpuEccState::from_reported(
            ecc_mode.as_ref().map(|mode| mode.currently_enabled),
            ecc_mode.as_ref().map(|mode| mode.pending_enabled),
            device
                .total_ecc_errors(MemoryError::Corrected, EccCounter::Volatile)
                .ok(),
            device
                .total_ecc_errors(MemoryError::Uncorrected, EccCounter::Volatile)
                .ok(),
            device
                .total_ecc_errors(MemoryError::Corrected, EccCounter::Aggregate)
                .ok(),
            device
                .total_ecc_errors(MemoryError::Uncorrected, EccCounter::Aggregate)
                .ok(),
            device.are_pages_pending_retired().ok(),
            "nvml",
        );
        if let Ok(memory) = device.memory_info() {
            sample.vram_used_bytes = Some(memory.used);
            sample.vram_total_bytes = Some(memory.total);
        }
        sample.temperature_c = device
            .temperature(TemperatureSensor::Gpu)
            .ok()
            .map(|value| value as f64);
        sample.power_watts = device
            .power_usage()
            .ok()
            .map(|milliwatts| milliwatts as f64 / 1000.0);
        sample.graphics_clock_hz = device
            .clock_info(Clock::Graphics)
            .ok()
            .map(|mhz| mhz as f64 * 1_000_000.0);
        sample.memory_clock_hz = device
            .clock_info(Clock::Memory)
            .ok()
            .map(|mhz| mhz as f64 * 1_000_000.0);
        sample.fan_percent = device.fan_speed(0).ok().map(|percent| percent as f64);
        sample.fan_rpm = device.fan_speed_rpm(0).ok().map(|rpm| rpm as f64);
        sample.performance_state = device
            .performance_state()
            .ok()
            .map(|state| pstate_label(&format!("{state:?}")));
        let generation = device.current_pcie_link_gen().ok();
        let width = device.current_pcie_link_width().ok();
        sample.pcie_link = match (generation, width) {
            (Some(generation), Some(width)) => Some(format!("Gen{generation} x{width}")),
            _ => None,
        };
        break;
    }
    sample
}

/// Stateful GPU collector that initializes NVML lazily.
pub struct GpuCollector {
    policy: GpuPollingPolicy,
    cards: Vec<DrmCard>,
    nvml: Option<Nvml>,
    nvml_attempted: bool,
    /// Idle pauses by PCI address.
    pauses: HashMap<String, IdlePause>,
    samples_since_discovery: u32,
}

impl GpuCollector {
    pub fn new(policy: GpuPollingPolicy) -> Self {
        Self {
            policy,
            cards: list_drm_cards(),
            nvml: None,
            nvml_attempted: false,
            pauses: HashMap::new(),
            samples_since_discovery: 0,
        }
    }

    pub fn set_policy(&mut self, policy: GpuPollingPolicy) {
        self.policy = policy;
    }

    /// Why NVML telemetry is unavailable, if it is.
    pub fn nvml_status(&self) -> &'static str {
        match (&self.nvml, self.nvml_attempted) {
            (Some(_), _) => "available",
            (None, true) => "unavailable (library not loaded)",
            (None, false) => "not queried yet",
        }
    }

    fn ensure_nvml(&mut self) -> Option<&Nvml> {
        if self.nvml.is_none() && !self.nvml_attempted {
            self.nvml_attempted = true;
            self.nvml = Nvml::init().ok();
        }
        self.nvml.as_ref()
    }

    fn sample_nvidia_card(&mut self, card: &DrmCard, now: Instant) -> GpuSample {
        let conservative = self.policy == GpuPollingPolicy::Conservative;
        if conservative {
            let status = runtime_status(&card.pci_address);
            let pause = self.pauses.entry(card.pci_address.clone()).or_default();
            if status.as_deref() != Some("active") {
                pause.suspended();
                let status = status.as_deref().unwrap_or("unknown");
                return skipped_nvidia(card, &format!("GPU runtime status {status}"));
            }
            if !pause.may_query(now) {
                return skipped_nvidia(card, "letting the idle GPU suspend");
            }
        }
        let Some(nvml) = self.ensure_nvml() else {
            return skipped_nvidia(card, "NVML is not available");
        };
        let sample = sample_nvidia(nvml, card);
        if conservative
            && let Some(pause) = self.pauses.get_mut(&card.pci_address)
            && pause.observe(is_busy(&sample), now)
        {
            // An open NVML session also counts as a user of the GPU.
            self.nvml = None;
            self.nvml_attempted = false;
        }
        sample
    }

    pub fn sample(&mut self, timestamp_ms: u64) -> Vec<GpuSample> {
        // External graphics adapters can appear or disappear at runtime.
        self.samples_since_discovery += 1;
        if self.samples_since_discovery >= 30 {
            self.samples_since_discovery = 0;
            self.cards = list_drm_cards();
        }
        let mut samples = Vec::new();
        let cards = self.cards.clone();
        for card in &cards {
            let vendor = vendor_from_id(card.vendor_id);
            match vendor {
                GpuVendor::Nvidia => {
                    samples.push(self.sample_nvidia_card(card, Instant::now()));
                }
                _ => samples.push(sample_drm_card(card, timestamp_ms)),
            }
        }
        samples
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Availability, Unit};

    #[test]
    fn an_idle_gpu_gets_time_to_suspend() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut pause = IdlePause::default();
        assert!(!pause.observe(false, at(0)));
        assert!(!pause.observe(false, at(9)));
        assert!(pause.observe(false, at(10)), "idle long enough");
        assert!(!pause.may_query(at(11)));
        assert!(!pause.may_query(at(54)));
        // It suspended and was woken again: readings resume immediately.
        pause.suspended();
        assert!(pause.may_query(at(55)));
        assert!(!pause.observe(false, at(55)));
    }

    #[test]
    fn a_busy_gpu_is_never_paused() {
        let start = Instant::now();
        let mut pause = IdlePause::default();
        for second in 0..60 {
            let now = start + Duration::from_secs(second);
            assert!(pause.may_query(now));
            // Activity every five seconds restarts the idle time.
            assert!(!pause.observe(second % 5 == 0, now));
        }
    }

    #[test]
    fn a_gpu_kept_awake_by_others_is_read_again() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut pause = IdlePause::default();
        pause.observe(false, at(0));
        assert!(pause.observe(false, at(10)));
        assert!(pause.may_query(at(55)), "the pause did not help");
        assert!(!pause.observe(false, at(55)));
        assert!(!pause.observe(false, at(300)), "no gaps for a while");
        assert!(pause.observe(false, at(55 + 15 * 60)));
    }

    #[test]
    fn vendor_ids() {
        assert_eq!(vendor_from_id(0x10de), GpuVendor::Nvidia);
        assert_eq!(vendor_from_id(0x1002), GpuVendor::Amd);
        assert_eq!(vendor_from_id(0x8086), GpuVendor::Intel);
        assert_eq!(vendor_from_id(0x1234), GpuVendor::Other);
    }

    #[test]
    fn pci_addresses_match_regardless_of_the_domain_width() {
        let address = parse_pci_address("0000:6a:00.0");
        assert_eq!(address, Some((0, 0x6a, 0)));
        assert_eq!(parse_pci_address("00000000:6A:00.0"), address);
        assert_eq!(parse_pci_address("0001:01:1f.0"), Some((1, 1, 0x1f)));
        for invalid in ["", "card0", "0000:01", "0000:01:00", "0:0:0:0.0"] {
            assert_eq!(parse_pci_address(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn names_do_not_invent_marketing_models() {
        let name = display_name(GpuVendor::Amd, 0x73bf);
        assert!(name.starts_with("AMD GPU"));
        assert!(!name.contains("Radeon RX"));
    }

    #[test]
    fn pcie_formatting() {
        assert_eq!(
            format_pcie(Some("16.0 GT/s PCIe"), Some(8)).as_deref(),
            Some("16.0 GT/s PCIe x8")
        );
        assert_eq!(
            format_pcie(Some("8.0 GT/s PCIe"), None).as_deref(),
            Some("8.0 GT/s PCIe")
        );
        assert_eq!(format_pcie(None, Some(16)), None);
    }

    #[test]
    fn hwmon_labels_map_to_gpu_fields() {
        let mut sample = GpuSample::default();
        let reading = |label: &str, category, value: f64| SensorReading {
            id: label.to_string(),
            chip: "amdgpu".to_string(),
            device: None,
            label: label.to_string(),
            category,
            unit: Unit::Celsius,
            availability: Availability::Available,
            value: Some(value),
            source: "test".to_string(),
            timestamp_ms: 1,
        };
        apply_hwmon_sensors(
            &[
                reading("edge", SensorCategory::Temperature, 55.0),
                reading("junction", SensorCategory::Temperature, 70.0),
                reading("mem", SensorCategory::Temperature, 60.0),
                reading("PPT", SensorCategory::Power, 120.0),
                reading("fan1", SensorCategory::Fan, 1500.0),
            ],
            &mut sample,
        );
        assert_eq!(sample.temperature_c, Some(55.0));
        assert_eq!(sample.hotspot_c, Some(70.0));
        assert_eq!(sample.memory_temperature_c, Some(60.0));
        assert_eq!(sample.power_watts, Some(120.0));
        assert_eq!(sample.fan_rpm, Some(1500.0));

        // Unavailable readings are ignored, not treated as zero.
        let unavailable = SensorReading {
            availability: Availability::PermissionRestricted,
            value: None,
            ..reading("edge", SensorCategory::Temperature, 0.0)
        };
        let mut empty = GpuSample::default();
        apply_hwmon_sensors(&[unavailable], &mut empty);
        assert_eq!(empty.temperature_c, None);
    }

    #[test]
    fn engine_utilization_has_explicit_available_and_unsupported_states() {
        let available = GpuEngineUtilization::from_values(Some(12), Some(4), "nvml");
        assert_eq!(
            available.availability,
            crate::model::Availability::Available
        );
        assert_eq!(available.encoder_percent, Some(12.0));
        assert_eq!(available.decoder_percent, Some(4.0));

        let invalid = GpuEngineUtilization::from_values(Some(101), None, "nvml");
        assert_eq!(
            invalid.availability,
            crate::model::Availability::Unsupported
        );
        assert_eq!(invalid.encoder_percent, None);

        let unsupported = GpuEngineUtilization::unsupported("drm/hwmon");
        assert_eq!(
            unsupported.availability,
            crate::model::Availability::Unsupported
        );
        assert_eq!(unsupported.encoder_percent, None);
        assert_eq!(unsupported.decoder_percent, None);
    }

    #[test]
    fn throttle_reasons_are_mapped_from_reported_bits() {
        let current =
            ThrottleReasons::SW_THERMAL_SLOWDOWN | ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN;
        let supported = current | ThrottleReasons::GPU_IDLE;
        let state = throttle_state(current, supported, "fixture");
        assert!(state.throttled);
        assert!(state.thermal_reason());
        assert!(state.reasons.contains(&GpuThrottleReason::SoftwareThermal));
        assert!(
            state
                .reasons
                .contains(&GpuThrottleReason::HardwarePowerBrake)
        );

        let idle = throttle_state(
            ThrottleReasons::GPU_IDLE,
            ThrottleReasons::GPU_IDLE,
            "fixture",
        );
        assert!(!idle.throttled);
        assert_eq!(idle.reasons, vec![GpuThrottleReason::Idle]);

        let unknown = throttle_state(
            ThrottleReasons::from_bits_retain(1 << 63),
            ThrottleReasons::NONE,
            "fixture",
        );
        assert!(unknown.unknown_bits != 0);
        assert!(unknown.reasons.contains(&GpuThrottleReason::Unknown));
    }

    #[test]
    fn power_and_thermal_limits_are_bounded_and_distinct() {
        let power = power_limits(
            Some(200_000),
            Some(180_000),
            Some(250_000),
            Some((100_000, 300_000)),
            "fixture",
        );
        assert_eq!(power.enforced_watts, Some(200.0));
        assert_eq!(power.configured_watts, Some(180.0));
        assert_eq!(power.default_watts, Some(250.0));
        assert_eq!(power.minimum_watts, Some(100.0));
        assert_eq!(power.maximum_watts, Some(300.0));
        assert_eq!(power.availability, crate::model::Availability::Available);

        let invalid_power = power_limits(Some(0), None, None, Some((0, 2_000_000)), "fixture");
        assert_eq!(
            invalid_power.availability,
            crate::model::Availability::Unsupported
        );
        assert_eq!(invalid_power.enforced_watts, None);

        let thermal = thermal_limits(Some(90), Some(100), Some(95), Some(105), "fixture");
        assert_eq!(thermal.slowdown_c, Some(90.0));
        assert_eq!(thermal.shutdown_c, Some(100.0));
        assert_eq!(thermal.gpu_max_c, Some(95.0));
        assert_eq!(thermal.memory_max_c, Some(105.0));
        assert_eq!(thermal.availability, crate::model::Availability::Available);

        let invalid_thermal = thermal_limits(Some(500), None, None, None, "fixture");
        assert_eq!(
            invalid_thermal.availability,
            crate::model::Availability::Unsupported
        );
    }

    #[test]
    fn ecc_state_is_explicit_and_keeps_volatile_separate_from_aggregate() {
        let ecc = GpuEccState::from_reported(
            Some(true),
            Some(false),
            Some(1),
            Some(0),
            Some(5),
            Some(2),
            Some(true),
            "fixture",
        );
        assert_eq!(ecc.availability, crate::model::Availability::Available);
        assert_eq!(ecc.corrected_volatile, Some(1));
        assert_eq!(ecc.corrected_aggregate, Some(5));
        assert_eq!(ecc.uncorrected_aggregate, Some(2));
        assert!(ecc.has_uncorrected());
        assert_eq!(ecc.pending_retired_pages, Some(true));

        let unsupported =
            GpuEccState::from_reported(None, None, None, None, None, None, None, "fixture");
        assert_eq!(
            unsupported.availability,
            crate::model::Availability::Unsupported
        );
        assert!(!unsupported.has_uncorrected());
    }

    #[test]
    fn pstate_labels() {
        assert_eq!(pstate_label("Zero"), "P0");
        assert_eq!(pstate_label("Eight"), "P8");
        assert_eq!(pstate_label("Unknown"), "Unknown");
    }
}
