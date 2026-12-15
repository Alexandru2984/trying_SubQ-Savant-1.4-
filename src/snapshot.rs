//! Versioned hardware configuration snapshots and comparison.
//!
//! Snapshots contain stable hardware configuration only (no live telemetry,
//! serial numbers, GPU UUIDs, hostnames, users or addresses). Imported JSON is
//! untrusted: size, version, collection bounds, string bounds and numeric
//! ranges are validated before use.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::snapshot::{DiskKind, Inventory};

pub const SNAPSHOT_FORMAT: &str = "hardwarescope.hardware-snapshot";
pub const SNAPSHOT_VERSION: u32 = 1;
/// Maximum accepted import file size.
pub const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_COLLECTION: usize = 4096;
pub const MAX_STRING: usize = 512;
const MAX_MEMORY_BYTES: u64 = 1 << 60;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error("snapshot is larger than the {0} byte limit")]
    TooLarge(usize),
    #[error("snapshot is not valid UTF-8")]
    InvalidUtf8,
    #[error("snapshot JSON is malformed: {0}")]
    Malformed(String),
    #[error("unsupported snapshot format {0:?}")]
    UnsupportedFormat(String),
    #[error("unsupported snapshot version {found} (supported up to {supported})")]
    UnsupportedVersion { found: u32, supported: u32 },
    #[error("invalid snapshot field {field}: {reason}")]
    InvalidField { field: String, reason: String },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotGpu {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub driver: Option<String>,
    pub driver_version: Option<String>,
    pub memory_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotStorage {
    pub name: String,
    pub model: Option<String>,
    pub capacity_bytes: Option<u64>,
    pub transport: Option<String>,
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotPci {
    pub address: String,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_name: String,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotUsb {
    pub topology: String,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub class_name: String,
    pub product: Option<String>,
    pub speed_mbps: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapshotDriver {
    pub name: String,
    pub version: Option<String>,
}

/// Stable configuration captured at one point in time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    pub format: String,
    pub version: u32,
    pub created_at_ms: u64,
    pub name: String,
    pub description: String,
    pub cpu_model: Option<String>,
    pub cpu_architecture: String,
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    pub cpu_cache_bytes: Option<u64>,
    pub memory_total_bytes: u64,
    pub os: Option<String>,
    pub os_version: Option<String>,
    pub kernel: Option<String>,
    pub board: Option<String>,
    pub bios_vendor: Option<String>,
    pub bios_version: Option<String>,
    pub gpus: Vec<SnapshotGpu>,
    pub storage: Vec<SnapshotStorage>,
    pub pci: Vec<SnapshotPci>,
    pub usb: Vec<SnapshotUsb>,
    pub drivers: Vec<SnapshotDriver>,
}

impl Default for HardwareSnapshot {
    fn default() -> Self {
        Self {
            format: SNAPSHOT_FORMAT.to_string(),
            version: SNAPSHOT_VERSION,
            created_at_ms: 0,
            name: String::new(),
            description: String::new(),
            cpu_model: None,
            cpu_architecture: String::new(),
            cpu_cores: 0,
            cpu_threads: 0,
            cpu_cache_bytes: None,
            memory_total_bytes: 0,
            os: None,
            os_version: None,
            kernel: None,
            board: None,
            bios_vendor: None,
            bios_version: None,
            gpus: Vec::new(),
            storage: Vec::new(),
            pci: Vec::new(),
            usb: Vec::new(),
            drivers: Vec::new(),
        }
    }
}

fn sanitize(text: &str) -> String {
    crate::platform::linux::system::sanitize_text(text)
}

impl HardwareSnapshot {
    /// Capture stable configuration from an inventory. Live telemetry is not
    /// included.
    pub fn from_inventory(
        inventory: &Inventory,
        name: impl Into<String>,
        description: impl Into<String>,
        created_at_ms: u64,
    ) -> Self {
        let cpu = &inventory.cpu;
        Self {
            format: SNAPSHOT_FORMAT.to_string(),
            version: SNAPSHOT_VERSION,
            created_at_ms,
            name: sanitize(&name.into()),
            description: sanitize(&description.into()),
            cpu_model: cpu.model_name.clone(),
            cpu_architecture: cpu.architecture.clone(),
            cpu_cores: cpu.physical_cores,
            cpu_threads: cpu.logical_processors,
            cpu_cache_bytes: cpu.caches.iter().filter_map(|cache| cache.size_bytes).max(),
            memory_total_bytes: inventory.total_memory_bytes,
            os: inventory.os.name.clone(),
            os_version: inventory.os.version.clone(),
            kernel: inventory.os.kernel.clone(),
            board: inventory.dmi.board_name.clone(),
            bios_vendor: inventory.dmi.bios_vendor.clone(),
            bios_version: inventory.dmi.bios_version.clone(),
            gpus: inventory
                .gpus
                .iter()
                .map(|gpu| SnapshotGpu {
                    id: gpu.id.clone(),
                    name: gpu.name.clone(),
                    vendor: gpu.vendor.as_str().to_string(),
                    driver: gpu.driver.clone(),
                    driver_version: gpu.driver_version.clone(),
                    memory_bytes: gpu.dedicated_memory_bytes,
                })
                .collect(),
            storage: inventory
                .disks
                .iter()
                .filter(|disk| matches!(disk.kind, DiskKind::Physical))
                .map(|disk| SnapshotStorage {
                    name: disk.name.clone(),
                    model: disk.model.clone(),
                    capacity_bytes: disk.size_bytes,
                    transport: disk.transport.clone(),
                    kind: format!("{:?}", disk.kind),
                })
                .collect(),
            pci: inventory
                .pci_devices
                .iter()
                .map(|device| SnapshotPci {
                    address: device.address.clone(),
                    vendor_id: device.vendor_id,
                    device_id: device.device_id,
                    class_name: device.class_name.clone(),
                    driver: device.driver.clone(),
                })
                .collect(),
            usb: inventory
                .usb_devices
                .iter()
                .map(|device| SnapshotUsb {
                    topology: device.topology.clone(),
                    vendor_id: device.vendor_id,
                    product_id: device.product_id,
                    class_name: device.class_name.clone(),
                    product: device.product.clone(),
                    speed_mbps: device.speed_mbps,
                })
                .collect(),
            drivers: {
                let mut drivers: Vec<SnapshotDriver> = inventory
                    .gpus
                    .iter()
                    .filter_map(|gpu| {
                        gpu.driver.as_ref().map(|name| SnapshotDriver {
                            name: name.clone(),
                            version: gpu.driver_version.clone(),
                        })
                    })
                    .collect();
                drivers.sort_by(|a, b| a.name.cmp(&b.name));
                drivers.dedup_by(|a, b| a.name == b.name);
                drivers
            },
        }
    }

    fn check_string(field: &str, value: &str) -> Result<(), SnapshotError> {
        if value.chars().count() > MAX_STRING {
            return Err(SnapshotError::InvalidField {
                field: field.to_string(),
                reason: format!("longer than {MAX_STRING} characters"),
            });
        }
        if value.chars().any(char::is_control) {
            return Err(SnapshotError::InvalidField {
                field: field.to_string(),
                reason: "contains control characters".to_string(),
            });
        }
        Ok(())
    }

    fn check_optional(field: &str, value: &Option<String>) -> Result<(), SnapshotError> {
        match value {
            Some(value) => Self::check_string(field, value),
            None => Ok(()),
        }
    }

    /// Validate untrusted snapshot data before it is displayed or stored.
    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.format != SNAPSHOT_FORMAT {
            return Err(SnapshotError::UnsupportedFormat(self.format.clone()));
        }
        if self.version == 0 || self.version > SNAPSHOT_VERSION {
            return Err(SnapshotError::UnsupportedVersion {
                found: self.version,
                supported: SNAPSHOT_VERSION,
            });
        }
        for (field, value) in [
            ("name", &self.name),
            ("description", &self.description),
            ("cpu_architecture", &self.cpu_architecture),
        ] {
            Self::check_string(field, value)?;
        }
        for (field, value) in [
            ("cpu_model", &self.cpu_model),
            ("os", &self.os),
            ("os_version", &self.os_version),
            ("kernel", &self.kernel),
            ("board", &self.board),
            ("bios_vendor", &self.bios_vendor),
            ("bios_version", &self.bios_version),
        ] {
            Self::check_optional(field, value)?;
        }
        if self.memory_total_bytes > MAX_MEMORY_BYTES {
            return Err(SnapshotError::InvalidField {
                field: "memory_total_bytes".to_string(),
                reason: "outside the supported range".to_string(),
            });
        }
        if self.cpu_cores > 4096 || self.cpu_threads > 4096 {
            return Err(SnapshotError::InvalidField {
                field: "cpu topology".to_string(),
                reason: "unrealistic processor count".to_string(),
            });
        }
        for (field, length) in [
            ("gpus", self.gpus.len()),
            ("storage", self.storage.len()),
            ("pci", self.pci.len()),
            ("usb", self.usb.len()),
            ("drivers", self.drivers.len()),
        ] {
            if length > MAX_COLLECTION {
                return Err(SnapshotError::InvalidField {
                    field: field.to_string(),
                    reason: format!("more than {MAX_COLLECTION} entries"),
                });
            }
        }
        for gpu in &self.gpus {
            for (field, value) in [
                ("gpu.id", &gpu.id),
                ("gpu.name", &gpu.name),
                ("gpu.vendor", &gpu.vendor),
            ] {
                Self::check_string(field, value)?;
            }
            Self::check_optional("gpu.driver", &gpu.driver)?;
            Self::check_optional("gpu.driver_version", &gpu.driver_version)?;
        }
        for disk in &self.storage {
            Self::check_string("storage.name", &disk.name)?;
            Self::check_string("storage.kind", &disk.kind)?;
            Self::check_optional("storage.model", &disk.model)?;
            Self::check_optional("storage.transport", &disk.transport)?;
        }
        for device in &self.pci {
            Self::check_string("pci.address", &device.address)?;
            Self::check_string("pci.class_name", &device.class_name)?;
            Self::check_optional("pci.driver", &device.driver)?;
        }
        for device in &self.usb {
            Self::check_string("usb.topology", &device.topology)?;
            Self::check_string("usb.class_name", &device.class_name)?;
            Self::check_optional("usb.product", &device.product)?;
            if let Some(speed) = device.speed_mbps
                && (!speed.is_finite() || !(0.0..=1_000_000.0).contains(&speed))
            {
                return Err(SnapshotError::InvalidField {
                    field: "usb.speed_mbps".to_string(),
                    reason: "outside the supported range".to_string(),
                });
            }
        }
        for driver in &self.drivers {
            Self::check_string("driver.name", &driver.name)?;
            Self::check_optional("driver.version", &driver.version)?;
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, SnapshotError> {
        self.validate()?;
        serde_json::to_string_pretty(self)
            .map_err(|error| SnapshotError::Malformed(error.to_string()))
    }

    /// Parse and validate untrusted JSON.
    pub fn from_json(bytes: &[u8]) -> Result<Self, SnapshotError> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::TooLarge(bytes.len()));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| SnapshotError::InvalidUtf8)?;
        let snapshot: Self = serde_json::from_str(text)
            .map_err(|error| SnapshotError::Malformed(error.to_string()))?;
        snapshot.validate()?;
        Ok(snapshot)
    }
}

/// Severity or nature of one difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeSignificance {
    Firmware,
    Driver,
    Capacity,
    Kernel,
    Configuration,
    Availability,
}

impl ChangeSignificance {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Firmware => "snapshot.firmware",
            Self::Driver => "snapshot.driver",
            Self::Capacity => "snapshot.capacity",
            Self::Kernel => "snapshot.kernel",
            Self::Configuration => "snapshot.configuration",
            Self::Availability => "snapshot.availability",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotChange {
    pub category: String,
    pub identity: String,
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub significance: ChangeSignificance,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotComparison {
    pub added: Vec<SnapshotChange>,
    pub removed: Vec<SnapshotChange>,
    pub changed: Vec<SnapshotChange>,
    pub unchanged: usize,
}

fn significance_for(field: &str) -> ChangeSignificance {
    match field {
        "bios_version" | "bios_vendor" | "firmware" => ChangeSignificance::Firmware,
        "driver" | "driver_version" => ChangeSignificance::Driver,
        "capacity_bytes" | "memory_bytes" | "memory_total_bytes" | "cpu_cache_bytes" => {
            ChangeSignificance::Capacity
        }
        "kernel" => ChangeSignificance::Kernel,
        "product" | "class_name" | "speed_mbps" | "model" | "transport" => {
            ChangeSignificance::Configuration
        }
        _ => ChangeSignificance::Configuration,
    }
}

fn diff_collection(
    category: &str,
    before: &BTreeMap<String, Vec<(String, Option<String>)>>,
    after: &BTreeMap<String, Vec<(String, Option<String>)>>,
    comparison: &mut SnapshotComparison,
) {
    for (identity, fields) in before {
        match after.get(identity) {
            None => comparison.removed.push(SnapshotChange {
                category: category.to_string(),
                identity: identity.clone(),
                field: "presence".to_string(),
                before: Some("present".to_string()),
                after: None,
                // A missing inventory entry is not proof of physical removal;
                // it requires confirmation.
                significance: ChangeSignificance::Availability,
            }),
            Some(other) => {
                let mut changed = false;
                for (field, value) in fields {
                    let other_value = other
                        .iter()
                        .find(|(other_field, _)| other_field == field)
                        .and_then(|(_, value)| value.clone());
                    if *value != other_value {
                        changed = true;
                        comparison.changed.push(SnapshotChange {
                            category: category.to_string(),
                            identity: identity.clone(),
                            field: field.clone(),
                            before: value.clone(),
                            after: other_value,
                            significance: significance_for(field),
                        });
                    }
                }
                if !changed {
                    comparison.unchanged += 1;
                }
            }
        }
    }
    for identity in after
        .keys()
        .filter(|identity| !before.contains_key(*identity))
    {
        comparison.added.push(SnapshotChange {
            category: category.to_string(),
            identity: identity.clone(),
            field: "presence".to_string(),
            before: None,
            after: Some("present".to_string()),
            significance: ChangeSignificance::Configuration,
        });
    }
}

/// Compare stable configuration between two validated snapshots.
pub fn compare_snapshots(
    before: &HardwareSnapshot,
    after: &HardwareSnapshot,
) -> SnapshotComparison {
    let mut comparison = SnapshotComparison::default();
    let scalars = [
        (
            "cpu_model",
            before.cpu_model.clone(),
            after.cpu_model.clone(),
        ),
        (
            "cpu_cores",
            Some(before.cpu_cores.to_string()),
            Some(after.cpu_cores.to_string()),
        ),
        (
            "cpu_threads",
            Some(before.cpu_threads.to_string()),
            Some(after.cpu_threads.to_string()),
        ),
        (
            "cpu_cache_bytes",
            before.cpu_cache_bytes.map(|v| v.to_string()),
            after.cpu_cache_bytes.map(|v| v.to_string()),
        ),
        (
            "memory_total_bytes",
            Some(before.memory_total_bytes.to_string()),
            Some(after.memory_total_bytes.to_string()),
        ),
        ("os", before.os.clone(), after.os.clone()),
        (
            "os_version",
            before.os_version.clone(),
            after.os_version.clone(),
        ),
        ("kernel", before.kernel.clone(), after.kernel.clone()),
        ("board", before.board.clone(), after.board.clone()),
        (
            "bios_vendor",
            before.bios_vendor.clone(),
            after.bios_vendor.clone(),
        ),
        (
            "bios_version",
            before.bios_version.clone(),
            after.bios_version.clone(),
        ),
    ];
    for (field, before_value, after_value) in scalars {
        if before_value == after_value {
            comparison.unchanged += 1;
        } else {
            comparison.changed.push(SnapshotChange {
                category: "system".to_string(),
                identity: "HardwareScope host".to_string(),
                field: field.to_string(),
                before: before_value,
                after: after_value,
                significance: significance_for(field),
            });
        }
    }

    let gpu_map = |snapshot: &HardwareSnapshot| {
        snapshot
            .gpus
            .iter()
            .map(|gpu| {
                (
                    gpu.id.clone(),
                    vec![
                        ("name".to_string(), Some(gpu.name.clone())),
                        ("driver".to_string(), gpu.driver.clone()),
                        ("driver_version".to_string(), gpu.driver_version.clone()),
                        (
                            "memory_bytes".to_string(),
                            gpu.memory_bytes.map(|value| value.to_string()),
                        ),
                    ],
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let storage_map = |snapshot: &HardwareSnapshot| {
        snapshot
            .storage
            .iter()
            .map(|disk| {
                (
                    disk.name.clone(),
                    vec![
                        ("model".to_string(), disk.model.clone()),
                        (
                            "capacity_bytes".to_string(),
                            disk.capacity_bytes.map(|value| value.to_string()),
                        ),
                        ("transport".to_string(), disk.transport.clone()),
                        ("kind".to_string(), Some(disk.kind.clone())),
                    ],
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let pci_map = |snapshot: &HardwareSnapshot| {
        snapshot
            .pci
            .iter()
            .map(|device| {
                (
                    device.address.clone(),
                    vec![
                        ("class_name".to_string(), Some(device.class_name.clone())),
                        ("driver".to_string(), device.driver.clone()),
                        (
                            "vendor_device".to_string(),
                            Some(format!("{:04x}:{:04x}", device.vendor_id, device.device_id)),
                        ),
                    ],
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let usb_map = |snapshot: &HardwareSnapshot| {
        snapshot
            .usb
            .iter()
            .map(|device| {
                (
                    device.topology.clone(),
                    vec![
                        ("class_name".to_string(), Some(device.class_name.clone())),
                        ("product".to_string(), device.product.clone()),
                        (
                            "speed_mbps".to_string(),
                            device.speed_mbps.map(|value| format!("{value:.0}")),
                        ),
                        (
                            "ids".to_string(),
                            Some(format!(
                                "{:04x}:{:04x}",
                                device.vendor_id.unwrap_or(0),
                                device.product_id.unwrap_or(0)
                            )),
                        ),
                    ],
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let driver_map = |snapshot: &HardwareSnapshot| {
        snapshot
            .drivers
            .iter()
            .map(|driver| {
                (
                    driver.name.clone(),
                    vec![("version".to_string(), driver.version.clone())],
                )
            })
            .collect::<BTreeMap<_, _>>()
    };

    diff_collection(
        "graphics",
        &gpu_map(before),
        &gpu_map(after),
        &mut comparison,
    );
    diff_collection(
        "storage",
        &storage_map(before),
        &storage_map(after),
        &mut comparison,
    );
    diff_collection("pci", &pci_map(before), &pci_map(after), &mut comparison);
    diff_collection("usb", &usb_map(before), &usb_map(after), &mut comparison);
    diff_collection(
        "driver",
        &driver_map(before),
        &driver_map(after),
        &mut comparison,
    );

    comparison.added.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then(a.identity.cmp(&b.identity))
    });
    comparison.removed.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then(a.identity.cmp(&b.identity))
    });
    comparison.changed.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then(a.identity.cmp(&b.identity))
            .then(a.field.cmp(&b.field))
    });
    comparison
}

impl SnapshotComparison {
    pub fn total_changes(&self) -> usize {
        self.added.len() + self.removed.len() + self.changed.len()
    }

    /// Sanitized plain-text report.
    pub fn to_text(&self, before_name: &str, after_name: &str) -> String {
        let mut output = format!(
            "HardwareScope hardware snapshot comparison\n{}\n{}\n",
            sanitize(before_name),
            sanitize(after_name)
        );
        for (label, changes) in [
            ("Added", &self.added),
            ("Removed (requires confirmation)", &self.removed),
            ("Changed", &self.changed),
        ] {
            output.push_str(&format!("\n== {label} ==\n"));
            if changes.is_empty() {
                output.push_str("  none\n");
            }
            for change in changes {
                output.push_str(&format!(
                    "  [{}] {} {}: {} -> {}\n",
                    change.category,
                    change.identity,
                    change.field,
                    change.before.clone().unwrap_or_else(|| "-".to_string()),
                    change.after.clone().unwrap_or_else(|| "-".to_string())
                ));
            }
        }
        output.push_str(&format!("\nUnchanged entities: {}\n", self.unchanged));
        output
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Self-contained HTML with no scripts, external styles or fonts.
    pub fn to_html(&self, before_name: &str, after_name: &str) -> String {
        use crate::report::html_escape;
        let mut rows = String::new();
        for (kind, changes) in [
            ("added", &self.added),
            ("removed", &self.removed),
            ("changed", &self.changed),
        ] {
            for change in changes {
                rows.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                    html_escape(kind),
                    html_escape(&change.category),
                    html_escape(&change.identity),
                    html_escape(&change.field),
                    html_escape(change.before.as_deref().unwrap_or("-")),
                    html_escape(change.after.as_deref().unwrap_or("-")),
                ));
            }
        }
        format!(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>HardwareScope snapshot comparison</title>\
             <style>body{{font-family:system-ui,sans-serif;background:#0f1216;color:#e6e8ec;padding:2rem}}\
             table{{border-collapse:collapse;width:100%;font-size:.85rem}}th,td{{text-align:left;padding:.35rem .5rem;border-bottom:1px solid #232a33}}\
             th{{color:#9da7b3}}</style></head><body><h1>HardwareScope snapshot comparison</h1>\
             <p>{}</p><p>{}</p><table><tr><th>Change</th><th>Category</th><th>Identity</th><th>Field</th><th>Before</th><th>After</th></tr>{}</table>\
             <p>Unchanged entities: {}</p></body></html>\n",
            html_escape(before_name),
            html_escape(after_name),
            rows,
            self.unchanged
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> HardwareSnapshot {
        HardwareSnapshot {
            name: "baseline".to_string(),
            cpu_model: Some("Example CPU".to_string()),
            cpu_architecture: "x86_64".to_string(),
            cpu_cores: 8,
            cpu_threads: 16,
            memory_total_bytes: 32 * 1024 * 1024 * 1024,
            kernel: Some("7.0.0".to_string()),
            bios_version: Some("1.0".to_string()),
            gpus: vec![SnapshotGpu {
                id: "pci:0000:01:00.0".to_string(),
                name: "GPU".to_string(),
                vendor: "NVIDIA".to_string(),
                driver: Some("nvidia".to_string()),
                driver_version: Some("550".to_string()),
                memory_bytes: Some(8 << 30),
            }],
            storage: vec![SnapshotStorage {
                name: "nvme0n1".to_string(),
                capacity_bytes: Some(1 << 40),
                ..SnapshotStorage::default()
            }],
            ..HardwareSnapshot::default()
        }
    }

    #[test]
    fn json_round_trip_and_validation() {
        let original = snapshot();
        let json = original.to_json().unwrap();
        let parsed = HardwareSnapshot::from_json(json.as_bytes()).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn import_rejects_untrusted_input() {
        assert!(matches!(
            HardwareSnapshot::from_json(&vec![b'x'; MAX_SNAPSHOT_BYTES + 1]),
            Err(SnapshotError::TooLarge(_))
        ));
        assert!(matches!(
            HardwareSnapshot::from_json(&[0xff, 0xfe]),
            Err(SnapshotError::InvalidUtf8)
        ));
        assert!(matches!(
            HardwareSnapshot::from_json(b"not json"),
            Err(SnapshotError::Malformed(_))
        ));

        let mut future = snapshot();
        future.version = SNAPSHOT_VERSION + 1;
        let json = serde_json::to_vec(&future).unwrap();
        assert!(matches!(
            HardwareSnapshot::from_json(&json),
            Err(SnapshotError::UnsupportedVersion { .. })
        ));

        let mut wrong_format = snapshot();
        wrong_format.format = "other".to_string();
        let json = serde_json::to_vec(&wrong_format).unwrap();
        assert!(matches!(
            HardwareSnapshot::from_json(&json),
            Err(SnapshotError::UnsupportedFormat(_))
        ));

        let mut huge = snapshot();
        huge.memory_total_bytes = u64::MAX;
        assert!(huge.validate().is_err());

        let mut too_many = snapshot();
        too_many.usb = vec![SnapshotUsb::default(); MAX_COLLECTION + 1];
        assert!(too_many.validate().is_err());

        let mut control = snapshot();
        control.name = "evil\u{0}name".to_string();
        assert!(control.validate().is_err());

        let mut long = snapshot();
        long.description = "x".repeat(MAX_STRING + 1);
        assert!(long.validate().is_err());
    }

    #[test]
    fn comparison_detects_configuration_differences() {
        let before = snapshot();
        let mut after = before.clone();
        after.kernel = Some("7.0.1".to_string());
        after.bios_version = Some("2.0".to_string());
        after.memory_total_bytes += 8 * 1024 * 1024 * 1024;
        after.gpus[0].driver_version = Some("560".to_string());
        after.storage[0].capacity_bytes = Some(2 << 40);
        after.storage.push(SnapshotStorage {
            name: "sda".to_string(),
            ..SnapshotStorage::default()
        });
        after.usb.push(SnapshotUsb {
            topology: "3-1".to_string(),
            class_name: "Hub".to_string(),
            ..SnapshotUsb::default()
        });

        let comparison = compare_snapshots(&before, &after);
        let fields: Vec<&str> = comparison
            .changed
            .iter()
            .map(|change| change.field.as_str())
            .collect();
        assert!(fields.contains(&"kernel"));
        assert!(fields.contains(&"bios_version"));
        assert!(fields.contains(&"memory_total_bytes"));
        assert!(fields.contains(&"driver_version"));
        assert!(fields.contains(&"capacity_bytes"));
        assert_eq!(comparison.added.len(), 2, "{:?}", comparison.added);
        assert!(comparison.removed.is_empty());
        assert!(
            comparison
                .changed
                .iter()
                .any(|change| change.significance == ChangeSignificance::Firmware)
        );
        assert!(
            comparison
                .changed
                .iter()
                .any(|change| change.significance == ChangeSignificance::Kernel)
        );
    }

    #[test]
    fn unavailable_gpu_telemetry_is_not_a_removal() {
        let before = snapshot();
        let mut after = before.clone();
        // Live telemetry is gone, but the adapter inventory entry remains.
        after.gpus[0].driver_version = None;
        after.gpus[0].memory_bytes = None;
        let comparison = compare_snapshots(&before, &after);
        assert!(comparison.removed.is_empty());
        assert_eq!(comparison.changed.len(), 2);

        // A genuinely missing inventory entry is reported as availability,
        // not as a confirmed physical removal.
        let mut removed = before.clone();
        removed.gpus.clear();
        let comparison = compare_snapshots(&before, &removed);
        assert_eq!(comparison.removed.len(), 1);
        assert_eq!(
            comparison.removed[0].significance,
            ChangeSignificance::Availability
        );
    }

    #[test]
    fn exports_are_escaped_and_contain_changes() {
        let before = snapshot();
        let mut after = before.clone();
        after.board = Some("<script>alert(1)</script>".to_string());
        let comparison = compare_snapshots(&before, &after);
        let html = comparison.to_html("before & co", "after <b>");
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("before &amp; co"));
        let text = comparison.to_text("a", "b");
        assert!(text.contains("board"));
        let json: serde_json::Value = serde_json::from_str(&comparison.to_json()).unwrap();
        assert!(
            json["changed"]
                .as_array()
                .unwrap()
                .iter()
                .any(|change| change["field"] == "board")
        );
    }
}
