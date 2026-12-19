//! PCI and USB device inventory models.
//!
//! No serial numbers, marketing names or raw configuration space are stored.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::Availability;

/// PCIe Advanced Error Reporting counters for one function.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PciAerCounters {
    pub correctable: BTreeMap<String, u64>,
    pub nonfatal: BTreeMap<String, u64>,
    pub fatal: BTreeMap<String, u64>,
    pub availability: Availability,
}

impl PciAerCounters {
    fn total(values: &BTreeMap<String, u64>) -> u64 {
        values.values().copied().sum()
    }

    pub fn correctable_total(&self) -> u64 {
        Self::total(&self.correctable)
    }

    pub fn nonfatal_total(&self) -> u64 {
        Self::total(&self.nonfatal)
    }

    pub fn fatal_total(&self) -> u64 {
        Self::total(&self.fatal)
    }

    pub fn has_errors(&self) -> bool {
        self.correctable_total() > 0 || self.nonfatal_total() > 0 || self.fatal_total() > 0
    }
}

/// One PCI function discovered in sysfs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PciDevice {
    /// PCI address, e.g. `0000:01:00.0`.
    pub address: String,
    pub vendor_id: u16,
    pub device_id: u16,
    pub subsystem_vendor_id: Option<u16>,
    pub subsystem_device_id: Option<u16>,
    /// 24-bit class/subclass/programming interface.
    pub class_id: u32,
    pub class_name: String,
    pub driver: Option<String>,
    /// Upstream PCI bridge address, when the sysfs hierarchy exposes one.
    pub parent: Option<String>,
    pub numa_node: Option<i32>,
    pub iommu_group: Option<u32>,
    pub current_link_speed: Option<String>,
    pub max_link_speed: Option<String>,
    pub current_link_width: Option<u32>,
    pub max_link_width: Option<u32>,
    #[serde(default)]
    pub aer: PciAerCounters,
}

/// One USB device (interfaces are not listed separately).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsbDevice {
    /// Topology name such as `3-1.2` or `usb3` for a root hub.
    pub topology: String,
    pub bus: Option<u32>,
    pub device_number: Option<u32>,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub class_id: u8,
    pub class_name: String,
    pub usb_version: Option<String>,
    /// Negotiated speed in Mbit/s as reported by the kernel.
    pub speed_mbps: Option<f64>,
    pub driver: Option<String>,
    /// Maximum power declared by the device, in milliamperes.
    pub max_power_ma: Option<u32>,
    /// Parent topology name, if this is not a root hub.
    pub parent: Option<String>,
    pub is_hub: bool,
}

/// One vendor SMART attribute. Only attributes with established semantics
/// are mapped to named health fields; the rest are displayed verbatim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartAttribute {
    pub id: u16,
    pub name: String,
    pub value: Option<u64>,
    pub worst: Option<u64>,
    pub threshold: Option<u64>,
    pub raw: Option<String>,
    pub failing: bool,
}

/// Read-only storage-health information from smartctl or nvme-cli.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartData {
    pub device: String,
    pub queried_at_ms: u64,
    pub availability: Availability,
    /// Exact command interface used, for provenance.
    pub source: String,
    pub transport: Option<String>,
    /// Overall SMART health assessment, when the tool provides one.
    pub health_passed: Option<bool>,
    pub temperature_c: Option<f64>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub error_log_entries: Option<u64>,
    pub critical_warning: Option<u64>,
    pub available_spare_percent: Option<f64>,
    pub available_spare_threshold_percent: Option<f64>,
    pub percentage_used: Option<f64>,
    /// NVMe host read/written bytes (data units converted, not NAND writes).
    pub host_read_bytes: Option<u64>,
    pub host_written_bytes: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub pending_sectors: Option<u64>,
    pub uncorrectable_sectors: Option<u64>,
    pub interface_crc_errors: Option<u64>,
    pub attributes: Vec<SmartAttribute>,
    pub notes: Vec<String>,
    pub error: Option<String>,
}

impl Default for SmartData {
    fn default() -> Self {
        Self {
            device: String::new(),
            queried_at_ms: 0,
            availability: Availability::NotSampled,
            source: String::new(),
            transport: None,
            health_passed: None,
            temperature_c: None,
            power_on_hours: None,
            power_cycles: None,
            unsafe_shutdowns: None,
            media_errors: None,
            error_log_entries: None,
            critical_warning: None,
            available_spare_percent: None,
            available_spare_threshold_percent: None,
            percentage_used: None,
            host_read_bytes: None,
            host_written_bytes: None,
            reallocated_sectors: None,
            pending_sectors: None,
            uncorrectable_sectors: None,
            interface_crc_errors: None,
            attributes: Vec::new(),
            notes: Vec::new(),
            error: None,
        }
    }
}

/// Read-only storage-controller / firmware metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StorageController {
    /// `nvme`, `scsi_host` or `ata_link`.
    pub kind: String,
    /// Sysfs entry name (not a unique device identifier).
    pub name: String,
    pub driver: Option<String>,
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub state: Option<String>,
    /// Negotiated link speed, when the kernel reports it.
    pub speed: Option<String>,
    pub availability: Availability,
}

/// One SMBIOS memory module. Unique identifiers are intentionally absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryDevice {
    pub slot: Option<String>,
    #[serde(default)]
    pub bank_locator: Option<String>,
    #[serde(default)]
    pub part_number: Option<String>,
    pub size_bytes: Option<u64>,
    pub form_factor: Option<String>,
    pub memory_type: Option<String>,
    pub speed_mt_s: Option<u32>,
    pub configured_speed_mt_s: Option<u32>,
    pub manufacturer: Option<String>,
    pub availability: Availability,
}

/// Memory-device inventory plus the overall access state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DmiMemoryInventory {
    pub devices: Vec<MemoryDevice>,
    pub availability: Availability,
}
