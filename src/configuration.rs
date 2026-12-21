//! Persistent hardware configuration snapshots and observed change detection.
//!
//! A snapshot is a bounded, versioned view of the component identities and
//! attributes that read-only collectors actually observed. It deliberately
//! separates:
//!
//! * stable component identity (kernel/PCI/DMI-derived keys) from
//!   enumeration-local identity (recorded explicitly when no stable key is
//!   available),
//! * an observed value from an unavailable, unsupported or permission-restricted
//!   one ([`Availability`]),
//! * an observed removal from a component that merely could not be enumerated
//!   in the current snapshot ([`ChangeCertainty::Uncertain`]).
//!
//! The model never invents a motherboard layout, an electrical connection or a
//! numerical zero for a missing measurement. Snapshots are persisted through
//! [`crate::storage`] and compared with [`diff`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::evidence::CapabilityState;
use crate::model::availability::Availability;
use crate::model::snapshot::{Inventory, Snapshot};
use crate::topology::HardwareCapability;

/// Version of the persisted snapshot document.
pub const FORMAT_VERSION: u32 = 1;
/// Maximum components in one snapshot.
pub const MAX_COMPONENTS: usize = 4096;
/// Maximum attributes per component.
pub const MAX_ATTRIBUTES: usize = 32;
/// Maximum length of one attribute value.
pub const MAX_VALUE_CHARS: usize = 512;
/// Maximum limitations recorded per snapshot.
pub const MAX_LIMITATIONS: usize = 64;

/// Hardware/software component classes tracked across snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    System,
    CpuPackage,
    CpuCore,
    LogicalProcessor,
    CpuCache,
    Gpu,
    MemoryModule,
    StorageDevice,
    NetworkInterface,
    Battery,
    SensorChip,
    ThermalZone,
    CoolingDevice,
    PciDevice,
    UsbDevice,
}

impl ComponentKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::CpuPackage => "cpu_package",
            Self::CpuCore => "cpu_core",
            Self::LogicalProcessor => "logical_processor",
            Self::CpuCache => "cpu_cache",
            Self::Gpu => "gpu",
            Self::MemoryModule => "memory_module",
            Self::StorageDevice => "storage_device",
            Self::NetworkInterface => "network_interface",
            Self::Battery => "battery",
            Self::SensorChip => "sensor_chip",
            Self::ThermalZone => "thermal_zone",
            Self::CoolingDevice => "cooling_device",
            Self::PciDevice => "pci_device",
            Self::UsbDevice => "usb_device",
        }
    }

    /// Collector family this component depends on, used to distinguish a real
    /// removal from an enumeration failure.
    pub fn subsystem(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::CpuPackage | Self::CpuCore | Self::LogicalProcessor | Self::CpuCache => "cpu",
            Self::Gpu => "gpu",
            Self::MemoryModule => "memory",
            Self::StorageDevice => "disk",
            Self::NetworkInterface => "network",
            Self::Battery => "battery",
            Self::SensorChip | Self::ThermalZone | Self::CoolingDevice => "sensors",
            Self::PciDevice => "pci",
            Self::UsbDevice => "usb",
        }
    }
}

/// One observed attribute. `value` is `None` exactly when the attribute could
/// not be observed; `availability` then explains why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribute {
    pub value: Option<String>,
    pub availability: Availability,
    pub source: String,
}

impl Attribute {
    pub fn observed(value: impl Into<String>, source: impl Into<String>) -> Self {
        let value: String = value.into();
        Self {
            value: Some(bounded(&value)),
            availability: Availability::Available,
            source: source.into(),
        }
    }

    pub fn missing(availability: Availability, source: impl Into<String>) -> Self {
        Self {
            value: None,
            availability,
            source: source.into(),
        }
    }

    pub fn is_observed(&self) -> bool {
        self.value.is_some() && self.availability == Availability::Available
    }
}

fn observed_number(value: Option<impl ToString>, source: &str) -> Attribute {
    match value {
        Some(value) => Attribute::observed(value.to_string(), source),
        None => Attribute::missing(Availability::NotSampled, source),
    }
}

fn observed_text(value: Option<&str>, source: &str) -> Attribute {
    match value {
        Some(value) if !value.trim().is_empty() => Attribute::observed(value, source),
        _ => Attribute::missing(Availability::NotSampled, source),
    }
}

/// Identity scope of a component key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityScope {
    /// Derived from a kernel/DMI/PCI key that survives re-enumeration.
    Stable,
    /// No stable key was exposed; the identity is only valid within one
    /// enumeration and must not be used to claim a device persisted.
    SessionLocal,
}

/// One component with bounded attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub id: String,
    pub kind: ComponentKind,
    pub label: String,
    pub parent: Option<String>,
    pub identity_scope: IdentityScope,
    /// Where the identity and attributes came from (not a trust claim).
    pub provenance: String,
    pub attributes: BTreeMap<String, Attribute>,
}

impl Component {
    fn new(
        id: impl Into<String>,
        kind: ComponentKind,
        label: impl Into<String>,
        parent: Option<&str>,
        identity_scope: IdentityScope,
        provenance: &str,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            label: bounded(&label.into()),
            parent: parent.map(str::to_string),
            identity_scope,
            provenance: provenance.to_string(),
            attributes: BTreeMap::new(),
        }
    }

    fn with(mut self, key: &str, attribute: Attribute) -> Self {
        if self.attributes.len() < MAX_ATTRIBUTES {
            self.attributes.insert(key.to_string(), attribute);
        }
        self
    }
}

/// Maximum topology edges kept in one configuration snapshot.
pub const MAX_EDGES: usize = 4096;

/// One observed relationship with its provenance, persisted with the
/// configuration snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeEvidence {
    pub from: String,
    pub to: String,
    pub relation: String,
    pub certainty: String,
    pub provenance: String,
    pub observed_at_ms: u64,
}

/// One persisted configuration view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationSnapshot {
    pub format_version: u32,
    pub observed_at_ms: u64,
    pub app_version: String,
    pub environment: BTreeMap<String, Attribute>,
    pub components: Vec<Component>,
    /// Observed relationships with provenance. Older documents omit it.
    #[serde(default)]
    pub edges: Vec<EdgeEvidence>,
    pub capabilities: Vec<HardwareCapability>,
    /// Subsystems that could not be enumerated in this snapshot.
    pub unavailable_subsystems: BTreeSet<String>,
    pub limitations: Vec<String>,
}

impl ConfigurationSnapshot {
    /// Build from the static inventory and the latest coherent snapshot.
    ///
    /// Only data those collectors actually expose is used. The topology
    /// builder supplies capability states and limitations so this model does
    /// not duplicate capability semantics.
    pub fn from_inventory(inventory: &Inventory, snapshot: &Snapshot) -> Self {
        let topology = crate::topology::build(inventory, snapshot);
        let mut components = Vec::new();
        add_system(&mut components, inventory);
        add_cpu(&mut components, inventory);
        add_memory(&mut components, inventory);
        add_gpus(&mut components, inventory);
        add_storage(&mut components, inventory);
        add_network(&mut components, inventory);
        add_batteries(&mut components, snapshot);
        add_sensors(&mut components, inventory);
        add_pci(&mut components, inventory);
        add_usb(&mut components, inventory);
        components.sort_by(|left, right| left.id.cmp(&right.id));
        components.dedup_by(|left, right| left.id == right.id);
        components.truncate(MAX_COMPONENTS);

        let mut limitations: Vec<String> = topology.limitations.clone();
        if components.len() >= MAX_COMPONENTS {
            limitations.push("Component limit reached; further devices were omitted".to_string());
        }
        limitations.truncate(MAX_LIMITATIONS);

        let unavailable_subsystems = unavailable_subsystems(inventory, snapshot);

        let mut environment = BTreeMap::new();
        environment.insert(
            "os".to_string(),
            observed_text(inventory.os.name.as_deref(), "inventory.os"),
        );
        environment.insert(
            "os_version".to_string(),
            observed_text(inventory.os.version.as_deref(), "inventory.os"),
        );
        environment.insert(
            "kernel".to_string(),
            observed_text(inventory.os.kernel.as_deref(), "inventory.os"),
        );
        environment.insert(
            "architecture".to_string(),
            observed_text(Some(&inventory.os.architecture), "inventory.os"),
        );
        environment.insert(
            "virtualization".to_string(),
            observed_text(inventory.os.virtualization.as_deref(), "inventory.os"),
        );
        environment.insert(
            "container".to_string(),
            observed_text(inventory.os.container.as_deref(), "inventory.os"),
        );

        let edges: Vec<EdgeEvidence> = topology
            .edges
            .iter()
            .take(MAX_EDGES)
            .map(|edge| EdgeEvidence {
                from: edge.from.clone(),
                to: edge.to.clone(),
                relation: edge.relation.slug().to_string(),
                certainty: edge.certainty.slug().to_string(),
                provenance: edge.provenance.clone(),
                observed_at_ms: edge.observed_at_ms,
            })
            .collect();
        if topology.edges.len() > MAX_EDGES {
            limitations.push(
                "Topology edge limit reached; further relationships were omitted".to_string(),
            );
            limitations.truncate(MAX_LIMITATIONS);
        }

        Self {
            format_version: FORMAT_VERSION,
            observed_at_ms: inventory.collected_at_ms.max(snapshot.sampled_at_ms),
            app_version: crate::VERSION.to_string(),
            environment,
            components,
            edges,
            capabilities: topology.capabilities,
            unavailable_subsystems,
            limitations,
        }
    }

    /// Deterministic serialization used for persistence and digesting.
    pub fn canonical_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// SHA-256 of the canonical document, used for deduplication.
    pub fn digest(&self) -> Result<String, serde_json::Error> {
        let canonical = self.canonical_json()?;
        let mut hasher = Sha256::new();
        hasher.update(canonical.as_bytes());
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let snapshot: Self = serde_json::from_str(json)?;
        if snapshot.format_version > FORMAT_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported configuration snapshot version {}",
                snapshot.format_version
            )));
        }
        Ok(snapshot)
    }

    pub fn component(&self, id: &str) -> Option<&Component> {
        self.components.iter().find(|component| component.id == id)
    }

    /// State of a subsystem in this snapshot, if a capability reported it.
    pub fn capability_state(&self, subsystem: &str) -> Option<CapabilityState> {
        self.capabilities
            .iter()
            .find(|capability| capability.subsystem.eq_ignore_ascii_case(subsystem))
            .map(|capability| capability.state)
    }
}

fn unavailable_subsystems(inventory: &Inventory, snapshot: &Snapshot) -> BTreeSet<String> {
    let mut unavailable = BTreeSet::new();
    for error in inventory.errors.iter().chain(snapshot.errors.iter()) {
        let collector = error.collector.to_ascii_lowercase();
        for subsystem in [
            "cpu", "memory", "gpu", "disk", "network", "battery", "sensors", "pci", "usb",
            "thermal", "system",
        ] {
            if collector.contains(subsystem) {
                unavailable.insert(subsystem.to_string());
            }
        }
    }
    if inventory.memory_devices.availability != Availability::Available {
        unavailable.insert("memory".to_string());
    }
    unavailable
}

fn add_system(components: &mut Vec<Component>, inventory: &Inventory) {
    let label = inventory
        .dmi
        .system_model
        .as_deref()
        .or(inventory.os.name.as_deref())
        .unwrap_or("Linux system");
    let mut component = Component::new(
        "system",
        ComponentKind::System,
        label,
        None,
        IdentityScope::Stable,
        "dmi + os-release",
    )
    .with(
        "system_vendor",
        observed_text(inventory.dmi.system_vendor.as_deref(), "dmi"),
    )
    .with(
        "system_model",
        observed_text(inventory.dmi.system_model.as_deref(), "dmi"),
    )
    .with(
        "board_vendor",
        observed_text(inventory.dmi.board_vendor.as_deref(), "dmi"),
    )
    .with(
        "board_name",
        observed_text(inventory.dmi.board_name.as_deref(), "dmi"),
    )
    .with(
        "bios_vendor",
        observed_text(inventory.dmi.bios_vendor.as_deref(), "dmi"),
    )
    .with(
        "bios_version",
        observed_text(inventory.dmi.bios_version.as_deref(), "dmi"),
    )
    .with(
        "bios_date",
        observed_text(inventory.dmi.bios_date.as_deref(), "dmi"),
    )
    .with(
        "boot_mode",
        observed_text(inventory.dmi.boot_mode.as_deref(), "dmi"),
    )
    .with(
        "total_memory_bytes",
        observed_number(Some(inventory.total_memory_bytes), "meminfo"),
    );
    component
        .attributes
        .retain(|_, attribute| attribute.is_observed());
    components.push(component);
}

fn add_cpu(components: &mut Vec<Component>, inventory: &Inventory) {
    let cpu = &inventory.cpu;
    let packages = &cpu.topology.packages;
    if packages.is_empty() {
        let mut component = Component::new(
            "cpu:package:0",
            ComponentKind::CpuPackage,
            "CPU",
            Some("system"),
            IdentityScope::SessionLocal,
            "cpuinfo (topology unavailable)",
        )
        .with("vendor", observed_text(cpu.vendor.as_deref(), "cpuinfo"))
        .with("model", observed_text(cpu.model_name.as_deref(), "cpuinfo"))
        .with(
            "physical_cores",
            observed_number(Some(cpu.physical_cores), "cpuinfo"),
        )
        .with(
            "logical_processors",
            observed_number(Some(cpu.logical_processors), "cpuinfo"),
        );
        component.attributes.insert(
            "identity_note".to_string(),
            Attribute::observed("package topology unavailable", "sysfs"),
        );
        components.push(component);
    }
    for package in packages {
        let package_id = format!("cpu:package:{}", package.id);
        components.push(
            Component::new(
                &package_id,
                ComponentKind::CpuPackage,
                format!("CPU package {}", package.id),
                Some("system"),
                IdentityScope::Stable,
                "sysfs cpu topology",
            )
            .with("vendor", observed_text(cpu.vendor.as_deref(), "cpuinfo"))
            .with("model", observed_text(cpu.model_name.as_deref(), "cpuinfo"))
            .with(
                "microcode",
                observed_text(cpu.microcode.as_deref(), "cpuinfo"),
            )
            .with(
                "frequency_driver",
                observed_text(cpu.frequency_driver.as_deref(), "cpufreq"),
            )
            .with(
                "governor",
                observed_text(cpu.governor.as_deref(), "cpufreq"),
            ),
        );
        for core in &package.cores {
            let core_id = format!("cpu:core:{}:{}", package.id, core.id);
            components.push(
                Component::new(
                    &core_id,
                    ComponentKind::CpuCore,
                    format!("Core {}", core.id),
                    Some(&package_id),
                    IdentityScope::Stable,
                    "sysfs cpu topology",
                )
                .with("numa_node", observed_number(core.numa_node, "sysfs"))
                .with(
                    "core_class",
                    observed_text(core.core_class.as_deref(), "sysfs"),
                ),
            );
            for sibling in &core.siblings {
                let offline = cpu.topology.offline_cpus.contains(sibling);
                components.push(
                    Component::new(
                        format!("cpu:logical:{sibling}"),
                        ComponentKind::LogicalProcessor,
                        format!("Logical processor {sibling}"),
                        Some(&core_id),
                        IdentityScope::Stable,
                        "sysfs cpu topology",
                    )
                    .with(
                        "state",
                        Attribute::observed(if offline { "offline" } else { "online" }, "sysfs"),
                    ),
                );
            }
        }
    }
    for (index, cache) in cpu.caches.iter().enumerate() {
        let shared = cache.shared_cpu_list.as_deref().unwrap_or("unknown");
        let id = format!("cpu:cache:{}:{}:{}", cache.level, cache.kind, shared);
        components.push(
            Component::new(
                id,
                ComponentKind::CpuCache,
                format!("L{} {}", cache.level, cache.kind),
                Some("cpu:package:0"),
                if cache.shared_cpu_list.is_some() {
                    IdentityScope::Stable
                } else {
                    IdentityScope::SessionLocal
                },
                "sysfs cache index",
            )
            .with("level", observed_number(Some(cache.level), "sysfs"))
            .with("type", observed_text(Some(&cache.kind), "sysfs"))
            .with("size_bytes", observed_number(cache.size_bytes, "sysfs"))
            .with(
                "shared_cpu_list",
                observed_text(cache.shared_cpu_list.as_deref(), "sysfs"),
            )
            .with("index", observed_number(Some(index), "sysfs")),
        );
    }
}

fn add_memory(components: &mut Vec<Component>, inventory: &Inventory) {
    let devices = &inventory.memory_devices;
    for (index, device) in devices.devices.iter().enumerate() {
        let (id, scope) = match device.slot.as_deref() {
            Some(slot) if !slot.trim().is_empty() => {
                (format!("memory:module:{slot}"), IdentityScope::Stable)
            }
            _ => (
                format!("memory:module:index:{index}"),
                IdentityScope::SessionLocal,
            ),
        };
        components.push(
            Component::new(
                id,
                ComponentKind::MemoryModule,
                device
                    .slot
                    .clone()
                    .unwrap_or_else(|| format!("Memory module {}", index)),
                Some("system"),
                scope,
                "dmi type 17",
            )
            .with("size_bytes", observed_number(device.size_bytes, "dmi"))
            .with(
                "memory_type",
                observed_text(device.memory_type.as_deref(), "dmi"),
            )
            .with("speed_mt_s", observed_number(device.speed_mt_s, "dmi"))
            .with(
                "configured_speed_mt_s",
                observed_number(device.configured_speed_mt_s, "dmi"),
            )
            .with(
                "manufacturer",
                observed_text(device.manufacturer.as_deref(), "dmi"),
            )
            .with(
                "form_factor",
                observed_text(device.form_factor.as_deref(), "dmi"),
            ),
        );
    }
    if devices.devices.is_empty() {
        components.push(
            Component::new(
                "memory:inventory",
                ComponentKind::MemoryModule,
                "Memory inventory",
                Some("system"),
                IdentityScope::SessionLocal,
                "dmi type 17",
            )
            .with(
                "availability",
                Attribute::observed(devices.availability.as_str(), "dmi"),
            ),
        );
    }
}

fn add_gpus(components: &mut Vec<Component>, inventory: &Inventory) {
    for gpu in &inventory.gpus {
        components.push(
            Component::new(
                format!("gpu:{}", gpu.id),
                ComponentKind::Gpu,
                gpu.name.clone(),
                Some("system"),
                IdentityScope::Stable,
                "drm/pci + nvml",
            )
            .with("vendor", Attribute::observed(gpu.vendor.as_str(), "drm"))
            .with("driver", observed_text(gpu.driver.as_deref(), "sysfs"))
            .with(
                "driver_version",
                observed_text(gpu.driver_version.as_deref(), "driver"),
            )
            .with("pci_id", observed_text(gpu.pci_id.as_deref(), "sysfs"))
            .with(
                "dedicated_memory_bytes",
                observed_number(gpu.dedicated_memory_bytes, "driver"),
            )
            .with(
                "pcie_link",
                observed_text(gpu.pcie_link.as_deref(), "sysfs"),
            ),
        );
    }
}

fn add_storage(components: &mut Vec<Component>, inventory: &Inventory) {
    for disk in &inventory.disks {
        components.push(
            Component::new(
                format!("storage:{}", disk.name),
                ComponentKind::StorageDevice,
                disk.model.clone().unwrap_or_else(|| disk.name.clone()),
                Some("system"),
                IdentityScope::Stable,
                "sysfs block + udev",
            )
            .with("model", observed_text(disk.model.as_deref(), "sysfs"))
            .with("vendor", observed_text(disk.vendor.as_deref(), "sysfs"))
            .with("firmware", observed_text(disk.firmware.as_deref(), "sysfs"))
            .with("size_bytes", observed_number(disk.size_bytes, "sysfs"))
            .with(
                "transport",
                observed_text(disk.transport.as_deref(), "sysfs"),
            )
            .with("rotational", observed_number(disk.rotational, "sysfs"))
            .with("removable", observed_number(disk.removable, "sysfs"))
            .with(
                "mounts",
                if disk.mount_points.is_empty() {
                    Attribute::missing(Availability::NotSampled, "mountinfo")
                } else {
                    Attribute::observed(disk.mount_points.join(","), "mountinfo")
                },
            ),
        );
    }
}

fn add_network(components: &mut Vec<Component>, inventory: &Inventory) {
    for interface in &inventory.network {
        components.push(
            Component::new(
                format!("network:{}", interface.name),
                ComponentKind::NetworkInterface,
                interface.name.clone(),
                Some("system"),
                IdentityScope::Stable,
                "sysfs net",
            )
            .with("kind", observed_text(Some(&interface.kind), "sysfs"))
            .with(
                "virtual",
                Attribute::observed(interface.virtual_interface.to_string(), "sysfs"),
            )
            .with(
                "operational_state",
                observed_text(interface.operational_state.as_deref(), "sysfs"),
            )
            .with("speed_mbps", observed_number(interface.speed_mbps, "sysfs"))
            .with("mtu", observed_number(interface.mtu, "sysfs")),
        );
    }
}

fn add_batteries(components: &mut Vec<Component>, snapshot: &Snapshot) {
    for battery in &snapshot.batteries {
        components.push(
            Component::new(
                format!("battery:{}", battery.name),
                ComponentKind::Battery,
                battery.name.clone(),
                Some("system"),
                IdentityScope::Stable,
                "power_supply",
            )
            .with(
                "chemistry",
                observed_text(battery.chemistry.as_deref(), "power_supply"),
            )
            .with(
                "design_wh",
                observed_number(battery.design_wh, "power_supply"),
            )
            .with(
                "cycle_count",
                observed_number(battery.cycle_count, "power_supply"),
            )
            .with(
                "ac_online",
                observed_number(battery.ac_online, "power_supply"),
            ),
        );
    }
}

fn add_sensors(components: &mut Vec<Component>, inventory: &Inventory) {
    for chip in &inventory.sensor_chips {
        components.push(
            Component::new(
                format!("sensor:{chip}"),
                ComponentKind::SensorChip,
                chip.clone(),
                Some("system"),
                IdentityScope::Stable,
                "hwmon/thermal",
            )
            .with("availability", Attribute::observed("available", "hwmon")),
        );
    }
    for limit in &inventory.thermal_limits {
        components.push(
            Component::new(
                format!("thermal:{}", limit.zone),
                ComponentKind::ThermalZone,
                limit.zone.clone(),
                Some("system"),
                IdentityScope::Stable,
                "thermal sysfs",
            )
            .with("kind", observed_text(Some(&limit.kind), "sysfs"))
            .with("limit_celsius", observed_number(limit.celsius, "sysfs")),
        );
    }
}

fn add_pci(components: &mut Vec<Component>, inventory: &Inventory) {
    for device in &inventory.pci_devices {
        components.push(
            Component::new(
                format!("pci:{}", device.address),
                ComponentKind::PciDevice,
                format!("{} {}", device.class_name, device.address),
                Some("system"),
                IdentityScope::Stable,
                "sysfs pci",
            )
            .with(
                "vendor_id",
                Attribute::observed(format!("{:04x}", device.vendor_id), "sysfs"),
            )
            .with(
                "device_id",
                Attribute::observed(format!("{:04x}", device.device_id), "sysfs"),
            )
            .with("class", observed_text(Some(&device.class_name), "sysfs"))
            .with("driver", observed_text(device.driver.as_deref(), "sysfs"))
            .with("numa_node", observed_number(device.numa_node, "sysfs"))
            .with(
                "current_link_speed",
                observed_text(device.current_link_speed.as_deref(), "sysfs"),
            )
            .with(
                "current_link_width",
                observed_number(device.current_link_width, "sysfs"),
            ),
        );
    }
}

fn add_usb(components: &mut Vec<Component>, inventory: &Inventory) {
    for device in &inventory.usb_devices {
        components.push(
            Component::new(
                format!("usb:{}", device.topology),
                ComponentKind::UsbDevice,
                device
                    .product
                    .clone()
                    .unwrap_or_else(|| device.topology.clone()),
                Some("system"),
                IdentityScope::Stable,
                "sysfs usb",
            )
            .with(
                "manufacturer",
                observed_text(device.manufacturer.as_deref(), "sysfs"),
            )
            .with("class", observed_text(Some(&device.class_name), "sysfs"))
            .with("speed_mbps", observed_number(device.speed_mbps, "sysfs"))
            .with("driver", observed_text(device.driver.as_deref(), "sysfs")),
        );
    }
}

/// Kind of observed change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    ComponentAdded,
    ComponentRemoved,
    AttributeChanged,
    AvailabilityChanged,
}

/// Change category shown to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeCategory {
    ComponentAddition,
    ComponentDisappearance,
    DriverChange,
    FirmwareChange,
    MemoryConfiguration,
    StorageConfiguration,
    SensorAvailability,
    OperatingSystemEnvironment,
    AttributeChange,
}

impl ChangeCategory {
    pub fn slug(self) -> &'static str {
        match self {
            Self::ComponentAddition => "component_addition",
            Self::ComponentDisappearance => "component_disappearance",
            Self::DriverChange => "driver_change",
            Self::FirmwareChange => "firmware_change",
            Self::MemoryConfiguration => "memory_configuration",
            Self::StorageConfiguration => "storage_configuration",
            Self::SensorAvailability => "sensor_availability",
            Self::OperatingSystemEnvironment => "operating_system_environment",
            Self::AttributeChange => "attribute_change",
        }
    }
}

/// How firmly a change is established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeCertainty {
    /// Both snapshots enumerated the subsystem successfully.
    Observed,
    /// The subsystem was unavailable in one snapshot; this may be an
    /// enumeration failure rather than a real removal.
    Uncertain,
}

/// One difference between two snapshots, with before/after evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationChange {
    pub component_id: String,
    pub component_kind: ComponentKind,
    pub change: ChangeKind,
    pub category: ChangeCategory,
    pub attribute: Option<String>,
    pub before: Option<Attribute>,
    pub after: Option<Attribute>,
    pub certainty: ChangeCertainty,
    pub explanation: String,
}

/// Deterministic diff result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationDiff {
    pub from_observed_at_ms: u64,
    pub to_observed_at_ms: u64,
    pub changes: Vec<ConfigurationChange>,
    pub notes: Vec<String>,
}

impl ConfigurationDiff {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    pub fn count(&self, category: ChangeCategory) -> usize {
        self.changes
            .iter()
            .filter(|change| change.category == category)
            .count()
    }
}

fn category_for(kind: ComponentKind, attribute: &str) -> ChangeCategory {
    let attribute = attribute.to_ascii_lowercase();
    if attribute.contains("driver") {
        return ChangeCategory::DriverChange;
    }
    if attribute.contains("firmware") || attribute == "bios_version" || attribute == "bios_date" {
        return ChangeCategory::FirmwareChange;
    }
    if attribute.contains("kernel")
        || attribute.contains("os")
        || attribute.contains("boot_mode")
        || attribute.contains("architecture")
    {
        return ChangeCategory::OperatingSystemEnvironment;
    }
    match kind {
        ComponentKind::MemoryModule => ChangeCategory::MemoryConfiguration,
        ComponentKind::StorageDevice => ChangeCategory::StorageConfiguration,
        ComponentKind::SensorChip | ComponentKind::ThermalZone | ComponentKind::CoolingDevice => {
            ChangeCategory::SensorAvailability
        }
        _ => ChangeCategory::AttributeChange,
    }
}

fn is_unavailable(snapshot: &ConfigurationSnapshot, kind: ComponentKind) -> bool {
    snapshot.unavailable_subsystems.contains(kind.subsystem())
}

/// Compare two snapshots deterministically.
///
/// A component present only in the older snapshot is reported as a removal
/// only when the newer snapshot could enumerate that subsystem; otherwise it is
/// an uncertain disappearance. Additions and attribute changes keep their
/// before/after values.
pub fn diff(
    previous: &ConfigurationSnapshot,
    current: &ConfigurationSnapshot,
) -> ConfigurationDiff {
    let mut changes = Vec::new();
    let mut notes = Vec::new();
    if previous.format_version != current.format_version {
        notes.push(format!(
            "Snapshot formats differ ({} vs {}); comparison is field-by-field",
            previous.format_version, current.format_version
        ));
    }
    let previous_components: BTreeMap<&str, &Component> = previous
        .components
        .iter()
        .map(|component| (component.id.as_str(), component))
        .collect();
    let current_components: BTreeMap<&str, &Component> = current
        .components
        .iter()
        .map(|component| (component.id.as_str(), component))
        .collect();

    for (id, component) in &current_components {
        if !previous_components.contains_key(id) {
            changes.push(ConfigurationChange {
                component_id: (*id).to_string(),
                component_kind: component.kind,
                change: ChangeKind::ComponentAdded,
                category: ChangeCategory::ComponentAddition,
                attribute: None,
                before: None,
                after: None,
                certainty: if is_unavailable(previous, component.kind) {
                    ChangeCertainty::Uncertain
                } else {
                    ChangeCertainty::Observed
                },
                explanation: format!("{} appeared ({})", component.label, component.kind.slug()),
            });
        }
    }
    for (id, component) in &previous_components {
        if current_components.contains_key(id) {
            continue;
        }
        let uncertain = is_unavailable(current, component.kind);
        changes.push(ConfigurationChange {
            component_id: (*id).to_string(),
            component_kind: component.kind,
            change: ChangeKind::ComponentRemoved,
            category: ChangeCategory::ComponentDisappearance,
            attribute: None,
            before: None,
            after: None,
            certainty: if uncertain {
                ChangeCertainty::Uncertain
            } else {
                ChangeCertainty::Observed
            },
            explanation: if uncertain {
                format!(
                    "{} was not enumerated, but the {} subsystem reported unavailable data",
                    component.label,
                    component.kind.subsystem()
                )
            } else {
                format!(
                    "{} disappeared ({})",
                    component.label,
                    component.kind.slug()
                )
            },
        });
    }
    for (id, before) in &previous_components {
        let Some(after) = current_components.get(id) else {
            continue;
        };
        let keys: BTreeSet<&String> = before
            .attributes
            .keys()
            .chain(after.attributes.keys())
            .collect();
        for key in keys {
            let old = before.attributes.get(key);
            let new = after.attributes.get(key);
            if old == new {
                continue;
            }
            let change = match (old, new) {
                (Some(old), Some(new))
                    if old.availability == Availability::Available
                        && new.availability == Availability::Available =>
                {
                    ChangeKind::AttributeChanged
                }
                _ => ChangeKind::AvailabilityChanged,
            };
            let category = if change == ChangeKind::AvailabilityChanged
                && matches!(
                    before.kind,
                    ComponentKind::SensorChip
                        | ComponentKind::ThermalZone
                        | ComponentKind::CoolingDevice
                ) {
                ChangeCategory::SensorAvailability
            } else {
                category_for(before.kind, key)
            };
            changes.push(ConfigurationChange {
                component_id: (*id).to_string(),
                component_kind: before.kind,
                change,
                category,
                attribute: Some(key.clone()),
                before: old.cloned(),
                after: new.cloned(),
                certainty: if is_unavailable(current, before.kind) {
                    ChangeCertainty::Uncertain
                } else {
                    ChangeCertainty::Observed
                },
                explanation: format!("{} changed for {}", key, before.label),
            });
        }
    }

    // Environment attributes.
    let keys: BTreeSet<&String> = previous
        .environment
        .keys()
        .chain(current.environment.keys())
        .collect();
    for key in keys {
        let old = previous.environment.get(key);
        let new = current.environment.get(key);
        if old == new {
            continue;
        }
        changes.push(ConfigurationChange {
            component_id: "system".to_string(),
            component_kind: ComponentKind::System,
            change: ChangeKind::AttributeChanged,
            category: ChangeCategory::OperatingSystemEnvironment,
            attribute: Some(key.clone()),
            before: old.cloned(),
            after: new.cloned(),
            certainty: ChangeCertainty::Observed,
            explanation: format!("environment attribute {key} changed"),
        });
    }

    changes.sort_by(|left, right| {
        (
            left.component_kind,
            &left.component_id,
            left.category,
            left.change,
            &left.attribute,
        )
            .cmp(&(
                right.component_kind,
                &right.component_id,
                right.category,
                right.change,
                &right.attribute,
            ))
    });
    ConfigurationDiff {
        from_observed_at_ms: previous.observed_at_ms,
        to_observed_at_ms: current.observed_at_ms,
        changes,
        notes,
    }
}

fn bounded(text: &str) -> String {
    let single_line: String = text
        .chars()
        .filter(|character| !character.is_control() || *character == '\t')
        .map(|character| if character == '\t' { ' ' } else { character })
        .take(MAX_VALUE_CHARS)
        .collect();
    single_line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::devices::{DmiMemoryInventory, MemoryDevice};
    use crate::model::snapshot::{
        CpuCoreTopology, CpuPackageTopology, CpuTopology, DiskInfo, GpuInfo, GpuVendor, NetInfo,
    };

    fn inventory() -> Inventory {
        Inventory {
            collected_at_ms: 10_000,
            cpu: crate::model::snapshot::CpuInfo {
                vendor: Some("TestVendor".into()),
                model_name: Some("Test CPU".into()),
                architecture: "x86_64".into(),
                physical_packages: 1,
                physical_cores: 2,
                logical_processors: 4,
                threads_per_core: 2,
                topology: CpuTopology {
                    packages: vec![CpuPackageTopology {
                        id: 0,
                        cores: vec![
                            CpuCoreTopology {
                                id: 0,
                                numa_node: Some(0),
                                siblings: vec![0, 1],
                                core_class: None,
                            },
                            CpuCoreTopology {
                                id: 1,
                                numa_node: Some(0),
                                siblings: vec![2, 3],
                                core_class: None,
                            },
                        ],
                    }],
                    offline_cpus: vec![3],
                },
                ..Default::default()
            },
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            gpus: vec![GpuInfo {
                id: "0000:01:00.0".into(),
                name: "Test GPU".into(),
                vendor: GpuVendor::Amd,
                driver: Some("amdgpu".into()),
                driver_version: None,
                pci_id: Some("0000:01:00.0".into()),
                integrated: None,
                dedicated_memory_bytes: None,
                shared_memory_bytes: None,
                pcie_link: None,
            }],
            disks: vec![DiskInfo {
                name: "nvme0n1".into(),
                kind: crate::model::snapshot::DiskKind::Physical,
                model: Some("Test SSD".into()),
                vendor: None,
                firmware: Some("FW1".into()),
                size_bytes: Some(1_000_000),
                transport: Some("nvme".into()),
                logical_block_size: Some(512),
                physical_block_size: Some(512),
                rotational: Some(false),
                read_only: Some(false),
                removable: Some(false),
                mount_points: vec!["/".into()],
                filesystems: Vec::new(),
            }],
            network: vec![NetInfo {
                name: "eth0".into(),
                kind: "ethernet".into(),
                virtual_interface: false,
                operational_state: Some("up".into()),
                speed_mbps: Some(1000),
                mtu: Some(1500),
            }],
            memory_devices: DmiMemoryInventory {
                devices: vec![
                    MemoryDevice {
                        slot: Some("DIMM_A1".into()),
                        size_bytes: Some(8_000_000_000),
                        memory_type: Some("DDR5".into()),
                        availability: Availability::Available,
                        ..Default::default()
                    },
                    MemoryDevice {
                        slot: None,
                        size_bytes: Some(8_000_000_000),
                        availability: Availability::Available,
                        ..Default::default()
                    },
                ],
                availability: Availability::Available,
            },
            os: crate::model::snapshot::OsInfo {
                name: Some("TestOS".into()),
                kernel: Some("6.0.0".into()),
                architecture: "x86_64".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            sampled_at_ms: 11_000,
            memory: crate::model::snapshot::MemorySample {
                numa_nodes: vec![crate::model::snapshot::NumaMemory {
                    node: 0,
                    total_bytes: 1_000,
                    free_bytes: 500,
                    distance: vec![10],
                    cpulist: Some("0-3".into()),
                }],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn snapshot_is_deterministic_bounded_and_privacy_scoped() {
        let first = ConfigurationSnapshot::from_inventory(&inventory(), &snapshot());
        let second = ConfigurationSnapshot::from_inventory(&inventory(), &snapshot());
        assert_eq!(first, second);
        assert_eq!(first.digest().unwrap(), second.digest().unwrap());
        assert_eq!(first.format_version, FORMAT_VERSION);
        assert!(first.components.len() < MAX_COMPONENTS);
        assert!(first.components.iter().all(|component| {
            component.attributes.len() <= MAX_ATTRIBUTES
                && component.attributes.values().all(|attribute| {
                    attribute
                        .value
                        .as_deref()
                        .map(|value| value.chars().count() <= MAX_VALUE_CHARS)
                        .unwrap_or(true)
                })
        }));
        // Round trip through the persisted representation.
        let json = first.canonical_json().unwrap();
        assert_eq!(ConfigurationSnapshot::from_json(&json).unwrap(), first);
        // Kernel-reported relationships are persisted with provenance and time.
        assert!(!first.edges.is_empty());
        assert!(first.edges.iter().all(|edge| {
            !edge.provenance.is_empty()
                && edge.certainty == "observed"
                && edge.observed_at_ms == 11_000
        }));
        // Older documents without the edge section still parse.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("edges");
        assert!(
            ConfigurationSnapshot::from_json(&value.to_string())
                .unwrap()
                .edges
                .is_empty()
        );
        let future = json.replace(
            &format!("\"format_version\":{FORMAT_VERSION}"),
            "\"format_version\":99",
        );
        assert!(ConfigurationSnapshot::from_json(&future).is_err());
    }

    #[test]
    fn identities_distinguish_stable_from_enumeration_local() {
        let snapshot = ConfigurationSnapshot::from_inventory(&inventory(), &snapshot());
        let cpu = snapshot.component("cpu:package:0").unwrap();
        assert_eq!(cpu.identity_scope, IdentityScope::Stable);
        let memory = snapshot.component("memory:module:DIMM_A1").unwrap();
        assert_eq!(memory.identity_scope, IdentityScope::Stable);
        let local = snapshot.component("memory:module:index:1").unwrap();
        assert_eq!(local.identity_scope, IdentityScope::SessionLocal);
        // Offline logical processors stay explicit.
        let offline = snapshot.component("cpu:logical:3").unwrap();
        assert_eq!(
            offline.attributes["state"].value.as_deref(),
            Some("offline")
        );
    }

    #[test]
    fn diff_reports_additions_removals_and_attribute_changes() {
        let previous = ConfigurationSnapshot::from_inventory(&inventory(), &snapshot());
        let mut changed_inventory = inventory();
        changed_inventory.gpus[0].driver = Some("amdgpu-next".into());
        changed_inventory.disks.clear();
        changed_inventory.network.push(NetInfo {
            name: "wlan0".into(),
            kind: "wifi".into(),
            virtual_interface: false,
            operational_state: Some("down".into()),
            speed_mbps: None,
            mtu: Some(1500),
        });
        let mut changed_snapshot = snapshot();
        changed_snapshot.sampled_at_ms = 12_000;
        let current = ConfigurationSnapshot::from_inventory(&changed_inventory, &changed_snapshot);
        let report = diff(&previous, &current);
        assert!(report.changes.iter().any(|change| {
            change.component_kind == ComponentKind::Gpu
                && change.category == ChangeCategory::DriverChange
                && change.certainty == ChangeCertainty::Observed
        }));
        assert!(report.changes.iter().any(|change| {
            change.component_id == "network:wlan0"
                && change.category == ChangeCategory::ComponentAddition
        }));
        assert!(report.changes.iter().any(|change| {
            change.component_id == "storage:nvme0n1"
                && change.category == ChangeCategory::ComponentDisappearance
        }));
        // Deterministic ordering.
        assert_eq!(report, diff(&previous, &current));
    }

    #[test]
    fn unenumerable_subsystem_makes_removal_uncertain() {
        let previous = ConfigurationSnapshot::from_inventory(&inventory(), &snapshot());
        let mut failing = inventory();
        failing.disks.clear();
        failing.errors.push(crate::model::snapshot::CollectorError {
            collector: "disk".into(),
            message: "permission denied".into(),
        });
        let current = ConfigurationSnapshot::from_inventory(&failing, &snapshot());
        let diff = diff(&previous, &current);
        let removal = diff
            .changes
            .iter()
            .find(|change| change.component_id == "storage:nvme0n1")
            .unwrap();
        assert_eq!(removal.change, ChangeKind::ComponentRemoved);
        assert_eq!(removal.certainty, ChangeCertainty::Uncertain);
        assert!(removal.explanation.contains("unavailable"));
    }
}
